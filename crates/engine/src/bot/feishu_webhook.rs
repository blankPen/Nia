//! Small loopback Feishu webhook transport.
//!
//! Deployment can place a reverse proxy in front of this listener. The
//! transport deliberately keeps platform parsing in `feishu.rs` and only
//! handles HTTP framing and acknowledgement.

use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::{BotDeps, feishu};

async fn process_event(
    deps: &BotDeps,
    payload: &serde_json::Value,
    forced_binding_id: &str,
) -> Result<(), super::channel_host::ChannelError> {
    let binding_id = if forced_binding_id.is_empty() {
        feishu::resolve_binding_id(&deps.bot.store(), payload)?
    } else {
        forced_binding_id.to_owned()
    };
    match feishu::ingest_message(&deps.bot.store(), &binding_id, payload)? {
        Some(event) => match feishu::forward_to_bot(deps, &event) {
            Ok(()) => {
                let _ = deps.bot.store().finish_inbound_event(&event.event_id, "processed", None);
                Ok(())
            }
            Err(error) => {
                let _ = deps.bot.store().finish_inbound_event(&event.event_id, "failed", Some(&error.to_string()));
                Err(error)
            }
        },
        None => Ok(()),
    }
}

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
                            match process_event(&deps, &payload, &binding_id).await {
                                Ok(()) => http_response(200, "{\"ok\":true}"),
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

/// Consume the same normalized events as router-agent through lark-cli. The
/// CLI owns app credentials, authorization and the event bus, so Nia does not
/// need a tenant key or a public Feishu webhook listener.
pub fn spawn_from_lark_cli(deps: BotDeps, cancel: CancellationToken) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut backoff = std::time::Duration::from_secs(5);
        loop {
            if cancel.is_cancelled() { break; }
            let Some(binary) = super::feishu::lark_cli_installed() else {
                // Installed on demand when Feishu credentials are saved or
                // tested; until then do not download anything at boot.
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                continue;
            };
            let Ok(mut command) = super::feishu::lark_cli_command(&binary) else {
                tracing::warn!(target: "nia::bot", "lark-cli state directory unavailable, Feishu event consumer will retry");
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(std::time::Duration::from_secs(60));
                continue;
            };
            let child = command
                .args(["event", "consume", "im.message.receive_v1", "--as", "bot", "--quiet"])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .stdin(std::process::Stdio::piped())
                .spawn();
            let Ok(mut child) = child else {
                tracing::warn!(target: "nia::bot", "built-in lark-cli could not start, Feishu event consumer will retry");
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(std::time::Duration::from_secs(60));
                continue;
            };
            backoff = std::time::Duration::from_secs(5);
            let Some(stdout) = child.stdout.take() else { break; };
            let mut lines = tokio::io::BufReader::new(stdout).lines();
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        let _ = child.kill().await;
                        return;
                    }
                    line = lines.next_line() => match line {
                        Ok(Some(line)) if !line.trim().is_empty() => {
                            match serde_json::from_str::<serde_json::Value>(&line) {
                                Ok(payload) => {
                                    if let Err(error) = process_event(&deps, &payload, "").await {
                                        tracing::debug!(target: "nia::bot", %error, "Feishu event was not admitted");
                                    }
                                }
                                Err(error) => tracing::warn!(target: "nia::bot", %error, "invalid lark-cli event JSON"),
                            }
                        }
                        Ok(Some(_)) => {}
                        Ok(None) | Err(_) => break,
                    }
                }
            }
            let _ = child.wait().await;
            if !cancel.is_cancelled() {
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(std::time::Duration::from_secs(60));
            }
        }
    })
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
