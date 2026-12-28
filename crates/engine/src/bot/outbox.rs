//! Reliable delivery of persisted Channel messages.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use uuid::Uuid;

use super::channel_host::ChannelHost;

const MAX_ATTEMPTS: u32 = 5;
/// Kind and text prefix that mark a local Channel delivery-failure notice.
/// Such a notice must never be sent through a Channel or it would trigger a
/// new failure notice for every failed delivery.
pub(crate) const DELIVERY_FAILURE_KIND: &str = "delivery-failure";
pub(crate) const DELIVERY_FAILURE_PREFIX: &str = "[Channel 投递失败]";
/// At most one failure warning per binding inside this window.
const WARNING_WINDOW: Duration = Duration::from_secs(300);

pub(crate) fn is_delivery_failure_notice(kind: &str, text: &str) -> bool {
    kind == DELIVERY_FAILURE_KIND || text.trim_start().starts_with(DELIVERY_FAILURE_PREFIX)
}

fn warning_emits() -> &'static Mutex<HashMap<String, Instant>> {
    static RECENT: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    RECENT.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Returns whether a warning for `key` may be emitted at `now`. Split from
/// the clock so tests can advance time without sleeping.
fn warning_gate_at(state: &mut HashMap<String, Instant>, now: Instant, key: &str, window: Duration) -> bool {
    if let Some(last) = state.get(key)
        && now.saturating_duration_since(*last) < window
    {
        return false;
    }
    if state.len() > 256 {
        state.retain(|_, at| now.saturating_duration_since(*at) < window);
    }
    state.insert(key.to_owned(), now);
    true
}

fn warning_gate(key: &str) -> bool {
    let mut guard = warning_emits()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    warning_gate_at(&mut guard, Instant::now(), key, WARNING_WINDOW)
}

pub async fn flush(store: &nia_bot::BotStore, channels: &ChannelHost, doc_host: &crate::DocHost) {
    let items = match store.due_outbox(Utc::now(), 32) {
        Ok(items) => items,
        Err(error) => {
            tracing::warn!(target: "nia::bot", %error, "outbox: cannot read due items");
            return;
        }
    };
    for item in items {
        let claim = format!("outbox-{}", Uuid::new_v4());
        let claimed_until = Utc::now() + chrono::Duration::minutes(2);
        match store.claim_outbox(item.id, &claim, claimed_until) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                tracing::warn!(target: "nia::bot", item = item.id, %error, "outbox: cannot claim item");
                continue;
            }
        }
        let binding_id = item.message.binding_id.clone();
        let message_kind = item.message.kind.clone();
        let failure_notice = is_delivery_failure_notice(&message_kind, &item.message.text);
        let mut message = item.message;
        // Older queued notifications for a direct binding were persisted with
        // an empty target before the binding learned its DM conversation.
        // Fill it from the binding at delivery time so they can still arrive.
        if message.target.conversation_id.trim().is_empty()
            && message.target.thread_id.is_none()
            && let Ok(Some(binding)) = store.channel_binding(&binding_id)
            && let Ok(Some(target)) = store.channel_delivery_target(&binding)
        {
            message.target.conversation_id = target;
        }
        match channels.deliver(message).await {
            Ok(()) => {
                let _ = store.mark_outbox_delivered(item.id, Utc::now());
            }
            Err(error) => {
                let attempts = item.attempts.saturating_add(1);
                if attempts >= MAX_ATTEMPTS {
                    tracing::error!(target: "nia::bot", item = item.id, %error, "outbox: delivery exhausted");
                    let _ = store.mark_outbox_failed(item.id, attempts, Utc::now() + Duration::from_secs(3600), &error.to_string(), true);
                    // A failure warning only goes to the local Bot main chat.
                    // Never warn about a failure notice itself (that would be
                    // an endless notice loop), and collapse repeated failures
                    // of the same binding into one warning per window.
                    if !failure_notice
                        && let Ok(Some(binding)) = store.channel_binding(&binding_id)
                        && let Ok(Some(bot)) = store.bot(&binding.bot_id)
                        && let Some(home) = bot.home_chat_id
                        && warning_gate(&binding.id)
                    {
                        let warning = format!("{DELIVERY_FAILURE_PREFIX} {} 已重试 {} 次仍未送达。错误：{}。请检查 Channel 配置、凭据或网络。", message_kind, attempts, error);
                        let _ = doc_host.queue_bot_notice(&home, &warning);
                    }
                } else {
                    let delay = 30_u64.saturating_mul(2_u64.saturating_pow(attempts.min(5)));
                    let _ = store.mark_outbox_failed(item.id, attempts, Utc::now() + Duration::from_secs(delay), &error.to_string(), false);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_failure_notices_are_recognized_by_kind_or_text() {
        assert!(is_delivery_failure_notice(DELIVERY_FAILURE_KIND, "anything"));
        assert!(is_delivery_failure_notice("ticket-progress", "  [Channel 投递失败] x"));
        assert!(!is_delivery_failure_notice("ticket-progress", "[Issue 进展] NIA-1"));
        assert!(!is_delivery_failure_notice("inbound-ack", "消息已送达 Bot 主会话。"));
    }

    #[test]
    fn warning_gate_emits_once_per_binding_window() {
        let mut state = HashMap::new();
        let start = Instant::now();
        let window = Duration::from_secs(300);
        assert!(warning_gate_at(&mut state, start, "feishu-direct", window));
        assert!(!warning_gate_at(&mut state, start + Duration::from_secs(30), "feishu-direct", window));
        // Another binding is independent.
        assert!(warning_gate_at(&mut state, start + Duration::from_secs(30), "feishu-group", window));
        assert!(warning_gate_at(&mut state, start + window, "feishu-direct", window));
    }
}
