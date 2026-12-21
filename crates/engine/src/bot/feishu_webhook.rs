//! Small loopback Feishu webhook transport.
//!
//! Deployment can place a reverse proxy in front of this listener. The
//! transport deliberately keeps platform parsing in `feishu.rs` and only
//! handles HTTP framing and acknowledgement.

use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::{BotDeps, feishu};

pub async fn serve(
    listener: TcpListener,
    deps: BotDeps,
    binding_id: String,
    token: String,
    cancel: CancellationToken,
) {
    let deps = Arc::new(deps);
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            accepted = listener.accept() => {
                let Ok((mut stream, _)) = accepted else { break };
                let deps = deps.clone();
                let binding_id = binding_id.clone();
                let token = token.clone();
                tokio::spawn(async move {
                    let mut buffer = Vec::with_capacity(4096);
                    let mut chunk = [0u8; 8192];
                    let (headers, body_start, content_length) = loop {
                        if buffer.len() > 1024 * 1024 { return; }
                        let read = match stream.read(&mut chunk).await { Ok(read) => read, Err(_) => return };
                        if read == 0 { return; }
                        buffer.extend_from_slice(&chunk[..read]);
                        let Some(separator) = buffer.windows(4).position(|window| window == b"\r\n\r\n") else { continue };
                        let headers = String::from_utf8_lossy(&buffer[..separator]).to_string();
                        let request_line = headers.lines().next().unwrap_or_default();
                        if !request_line.starts_with("POST ") { return; }
                        let content_length = headers.lines().find_map(|line| {
                            line.split_once(':').and_then(|(name, value)|
                                name.eq_ignore_ascii_case("content-length").then(|| value.trim().parse::<usize>().ok()).flatten())
                        }).unwrap_or(0);
                        break (headers, separator + 4, content_length);
                    };
                    let content_length = headers.lines().find_map(|line| {
                        line.split_once(':').and_then(|(name, value)|
                            name.eq_ignore_ascii_case("content-length").then(|| value.trim().parse::<usize>().ok()).flatten())
                    }).unwrap_or(content_length);
                    while buffer.len().saturating_sub(body_start) < content_length {
                        let read = match stream.read(&mut chunk).await { Ok(read) => read, Err(_) => return };
                        if read == 0 { return; }
                        buffer.extend_from_slice(&chunk[..read]);
                    }
                    let body = &buffer[body_start..body_start + content_length];
                    let payload: serde_json::Value = match serde_json::from_slice(body) { Ok(payload) => payload, Err(_) => return };
                    let response = match feishu::webhook_challenge(&payload, &token) {
                        Ok(Some(challenge)) => http_response(200, &challenge.to_string()),
                        Ok(None) => {
                            let selected_binding = if binding_id.is_empty() {
                                feishu::resolve_binding_id(&deps.bot.store(), &payload)
                            } else {
                                Ok(binding_id.clone())
                            };
                            match selected_binding.and_then(|binding| feishu::ingest_message(&deps.bot.store(), &binding, &payload)) {
                            Ok(Some(event)) => match feishu::forward_to_bot(&deps, &event) {
                                Ok(()) => {
                                    let _ = deps.bot.store().finish_inbound_event(&event.event_id, "processed", None);
                                    http_response(200, "{\"ok\":true}")
                                }
                                Err(error) => {
                                    let _ = deps.bot.store().finish_inbound_event(&event.event_id, "failed", Some(&error.to_string()));
                                    http_response(500, "{\"ok\":false}")
                                }
                            },
                            Ok(None) => http_response(200, "{\"ok\":true}"),
                            Err(_) => http_response(400, "{\"ok\":false}"),
                            }
                        }
                        Err(_) => http_response(401, "{\"ok\":false}"),
                    };
                    let _ = stream.write_all(response.as_bytes()).await;
                });
            }
        }
    }
}

/// Start the optional loopback listener when deployment explicitly provides
/// its address, binding and verification token.  No listener is opened in a
/// normal desktop install, so adding Feishu credentials alone never exposes a
/// port.  The listener ends when `cancel` is cancelled, alongside the Bot
/// supervisor that shares it.
pub fn spawn_from_env(deps: BotDeps, cancel: CancellationToken) -> Option<tokio::task::JoinHandle<()>> {
    let (Some(address), Some(token)) = (
        std::env::var("NIA_FEISHU_WEBHOOK_ADDR").ok(),
        std::env::var("NIA_FEISHU_VERIFICATION_TOKEN").ok(),
    ) else { return None; };
    let binding_id = std::env::var("NIA_FEISHU_WEBHOOK_BINDING_ID").unwrap_or_default();
    Some(tokio::spawn(async move {
        match TcpListener::bind(&address).await {
            Ok(listener) => serve(listener, deps, binding_id, token, cancel).await,
            Err(error) => tracing::warn!(target: "nia::bot", %address, %error, "feishu webhook listener failed"),
        }
    }))
}

fn http_response(status: u16, body: &str) -> String {
    format!("HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}
