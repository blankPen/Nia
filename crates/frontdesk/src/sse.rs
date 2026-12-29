//! 简单的 SSE 分帧器：喂任意切分的文本块，吐出完整事件。
//!
//! Anthropic 和 OpenAI 都用 `text/event-stream`：行结束为 `\n`，空行结束
//! 一个事件，`data:` 可以出现多行。网络 chunk 可能在任意字节处切开，所以
//! 状态要跨 chunk 保留。

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

#[derive(Debug, Default)]
pub struct SseDecoder {
    pending_bytes: Vec<u8>,
    line_buf: String,
    pending_cr: bool,
    event: Option<String>,
    data: Vec<String>,
}

impl SseDecoder {
    /// 喂原始字节流：网络 chunk 可能在任意字节处切开（包括多字节 UTF-8
    /// 字符中间），这里攒到完整字符再分帧。
    pub fn push_bytes(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        self.pending_bytes.extend_from_slice(chunk);
        let mut out = Vec::new();
        loop {
            match std::str::from_utf8(&self.pending_bytes) {
                Ok(text) => {
                    let text = text.to_string();
                    self.pending_bytes.clear();
                    out.extend(self.push(&text));
                    break;
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    if valid > 0 {
                        let text = std::str::from_utf8(&self.pending_bytes[..valid])
                            .expect("validated prefix")
                            .to_string();
                        self.pending_bytes.drain(..valid);
                        out.extend(self.push(&text));
                    }
                    match error.error_len() {
                        Some(len) => {
                            let invalid: Vec<u8> = self.pending_bytes.drain(..len).collect();
                            out.extend(self.push(&String::from_utf8_lossy(&invalid)));
                        }
                        None => break,
                    }
                }
            }
        }
        out
    }

    pub fn push(&mut self, chunk: &str) -> Vec<SseEvent> {
        let mut out = Vec::new();
        let mut rest = chunk;
        // 上一块以 \r 结尾时，这一块开头的 \n 属于同一个换行。
        if self.pending_cr {
            if let Some(stripped) = rest.strip_prefix('\n') {
                rest = stripped;
            }
            self.pending_cr = false;
        }
        for ch in rest.chars() {
            match ch {
                '\r' => {
                    self.pending_cr = true;
                    self.finish_line(&mut out);
                }
                '\n' => {
                    if self.pending_cr {
                        // 已经处理过这个换行了。
                        self.pending_cr = false;
                    } else {
                        self.finish_line(&mut out);
                    }
                }
                c => {
                    if self.pending_cr {
                        self.pending_cr = false;
                        self.finish_line(&mut out);
                    }
                    self.line_buf.push(c);
                }
            }
        }
        out
    }

    fn finish_line(&mut self, out: &mut Vec<SseEvent>) {
        let line = std::mem::take(&mut self.line_buf);
        if line.is_empty() {
            if let Some(event) = self.take_event() {
                out.push(event);
            }
            return;
        }
        if line.starts_with(':') {
            return;
        }
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line.as_str(), ""),
        };
        match field {
            "event" => self.event = Some(value.to_string()),
            "data" => self.data.push(value.to_string()),
            _ => {}
        }
    }

    fn take_event(&mut self) -> Option<SseEvent> {
        let event = self.event.take();
        if self.data.is_empty() {
            return None;
        }
        let data = std::mem::take(&mut self.data).join("\n");
        Some(SseEvent { event, data })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_events_across_arbitrary_chunks() {
        let full = "event: message_start\ndata: {\"a\":1}\n\n: keepalive\n\ndata: 汉字\n\n";
        for split in [1usize, 2, 3, 5, 7, 13, full.len()] {
            let mut decoder = SseDecoder::default();
            let mut events = Vec::new();
            for chunk in full.as_bytes().chunks(split) {
                events.extend(decoder.push_bytes(chunk));
            }
            assert_eq!(
                events,
                vec![
                    SseEvent {
                        event: Some("message_start".into()),
                        data: "{\"a\":1}".into()
                    },
                    SseEvent {
                        event: None,
                        data: "汉字".into()
                    },
                ],
                "split={split}"
            );
        }
    }

    #[test]
    fn handles_crlf_line_endings() {
        let mut decoder = SseDecoder::default();
        let events = decoder.push("event: x\r\ndata: hi\r\n\r\n");
        assert_eq!(
            events,
            vec![SseEvent {
                event: Some("x".into()),
                data: "hi".into()
            }]
        );
    }
}
