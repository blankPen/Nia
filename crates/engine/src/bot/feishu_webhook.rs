//! Feishu event intake through `lark-cli event consume`.
//!
//! Platform parsing stays in `feishu.rs`; this module only turns the
//! normalized events into bot inbound events.

use tokio::io::AsyncBufReadExt;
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
        Some(event) => match feishu::forward_to_bot(deps, &event).await {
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
