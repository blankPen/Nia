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

fn verified_notice_id(key: &str) -> Option<i64> {
    key.strip_prefix("verified-delivery:")?.split(':').next()?.parse().ok()
}

fn channel_failure_state(error: &str) -> &'static str {
    let text = error.to_lowercase();
    if ["timeout", "timed out", "unknown result", "uncertain"].iter().any(|part| text.contains(part)) {
        "outcome-unknown"
    } else if [
        "credential", "app id", "app secret", "token", "authorization", "unauthorized",
        "forbidden", "not configured", "not registered", "not available", "权限", "凭据",
    ].iter().any(|part| text.contains(part)) {
        "configuration"
    } else {
        "transient"
    }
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
        let notice_id = verified_notice_id(&message.idempotency_key);
        if let Some(id) = notice_id {
            let current = store.current_verified_notice(id).ok().flatten();
            if current.as_ref().is_none_or(|notice| notice.channel_message != message.text) {
                let _ = store.retire_outbox(item.id, "verified-notice-stale");
                continue;
            }
        }
        let preview = crate::activity::truncate_chars(&message.text.split_whitespace().collect::<Vec<_>>().join(" "), 120);
        let channel_bot = store.channel_binding(&binding_id).ok().flatten().map(|binding| binding.bot_id);
        let outbox_trace = item.activity_trace.unwrap_or_else(|| match (message_kind.as_str(), message.target.message_id.as_deref()) {
            ("channel-reply" | "bot-reply", Some(message_id)) => {
                crate::activity::channel_trace(&binding_id, message_id)
            }
            _ => format!("outbox-{}", item.id),
        });
        let attach = |mut event: crate::activity::Event| {
            event = event.trace(&outbox_trace);
            if let Some(bot) = channel_bot.as_deref() {
                event = event.bot(bot);
            }
            if let Some(ticket) = item.activity_ticket.as_deref() {
                event = event.ticket(ticket);
            }
            event
        };
        let started = std::time::Instant::now();
        attach(crate::activity::info("bot", "outbox.sending", "开始向渠道投递消息"))
            .data(serde_json::json!({
                "outboxId": item.id,
                "bindingId": binding_id,
                "kind": message_kind,
                "attempt": item.attempts.saturating_add(1),
            }))
            .emit();
        match channels.deliver(message).await {
            Ok(()) => {
                let _ = store.mark_outbox_delivered(item.id, Utc::now());
                let _ = store.clear_channel_delivery_health(&binding_id);
                attach(crate::activity::info(
                    "bot",
                    "outbox.delivered",
                    format!("消息已送达 {}：{}", binding_id, preview),
                ))
                .duration(started.elapsed())
                .ok(true)
                .data(serde_json::json!({
                    "outboxId": item.id,
                    "bindingId": binding_id,
                    "kind": message_kind,
                    "attempts": item.attempts,
                }))
                .emit();
            }
            Err(error) => {
                let attempts = item.attempts.saturating_add(1);
                let state = channel_failure_state(&error.to_string());
                let binding = store.channel_binding(&binding_id).ok().flatten();
                if state == "configuration" && let Some(binding) = binding.as_ref() {
                    // Stop pointless retries. Updating the binding bumps its
                    // version, which makes this health row stale and due again.
                    let _ = store.park_channel_delivery(item.id, &claim, binding, state, attempts);
                    attach(outbox_failure_log(item.id, &binding_id, &message_kind, "outbox.parked", format!("消息投递被暂停（{}）：{}", state, error), &error.to_string(), attempts, true)).duration(started.elapsed()).emit();
                } else if state == "outcome-unknown" && let Some(binding) = binding.as_ref() {
                    // The provider may have accepted it. Do not resend.
                    let _ = store.park_channel_delivery(item.id, &claim, binding, state, attempts);
                    attach(outbox_failure_log(item.id, &binding_id, &message_kind, "outbox.parked", format!("消息投递结果未知，已停止重发：{}", error), &error.to_string(), attempts, true)).duration(started.elapsed()).emit();
                } else if attempts >= MAX_ATTEMPTS {
                    tracing::error!(target: "nia::bot", item = item.id, %error, "outbox: delivery exhausted");
                    let _ = store.mark_outbox_failed(item.id, attempts, Utc::now() + Duration::from_secs(3600), &error.to_string(), true);
                    attach(outbox_failure_log(item.id, &binding_id, &message_kind, "outbox.failed", format!("消息投递失败（已重试 {} 次）：{}", attempts, error), &error.to_string(), attempts, false)).duration(started.elapsed()).emit();
                    // A failure warning only goes to the local Bot main chat.
                    // Never warn about a failure notice itself (that would be
                    // an endless notice loop), and collapse repeated failures
                    // of the same binding into one warning per window.
                    if !failure_notice
                        && let Some(binding) = binding.as_ref()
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
                    attach(outbox_failure_log(item.id, &binding_id, &message_kind, "outbox.retry", format!("消息投递失败，{} 秒后重试（第 {} 次）：{}", delay, attempts, error), &error.to_string(), attempts, true)).duration(started.elapsed()).emit();
                }
            }
        }
    }
}

/// One activity-log line per failed/queued outbox delivery attempt.
#[allow(clippy::too_many_arguments)]
fn outbox_failure_log(
    id: i64,
    binding_id: &str,
    kind: &str,
    action: &str,
    summary: String,
    error: &str,
    attempts: u32,
    warn_level: bool,
) -> crate::activity::Event {
    let event = if warn_level {
        crate::activity::warn("bot", action, summary)
    } else {
        crate::activity::error("bot", action, summary)
    };
    event
        .ok(false)
        .error(error)
        .data(serde_json::json!({
            "outboxId": id,
            "bindingId": binding_id,
            "kind": kind,
            "attempts": attempts,
        }))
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

    #[test]
    fn verified_notice_ids_only_parse_the_verified_delivery_namespace() {
        assert_eq!(verified_notice_id("verified-delivery:42:abc"), Some(42));
        assert_eq!(verified_notice_id("verified-delivery:oops:abc"), None);
        assert_eq!(verified_notice_id("ticket-waiting:42:abc"), None);
    }

    #[test]
    fn channel_failures_distinguish_configuration_and_unknown_outcome() {
        assert_eq!(channel_failure_state("missing app secret"), "configuration");
        assert_eq!(channel_failure_state("lark-cli send: timed out"), "outcome-unknown");
        assert_eq!(channel_failure_state("temporary 502"), "transient");
    }
}
