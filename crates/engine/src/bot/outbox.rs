//! Reliable delivery of persisted Channel messages.

use std::time::Duration;

use chrono::Utc;
use uuid::Uuid;

use super::channel_host::ChannelHost;

const MAX_ATTEMPTS: u32 = 5;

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
        match channels.deliver(item.message).await {
            Ok(()) => {
                let _ = store.mark_outbox_delivered(item.id, Utc::now());
            }
            Err(error) => {
                let attempts = item.attempts.saturating_add(1);
                if attempts >= MAX_ATTEMPTS {
                    tracing::error!(target: "nia::bot", item = item.id, %error, "outbox: delivery exhausted");
                    let _ = store.mark_outbox_failed(item.id, attempts, Utc::now() + Duration::from_secs(3600), &error.to_string(), true);
                    if let Ok(Some(binding)) = store.channel_binding(&binding_id)
                        && let Ok(Some(bot)) = store.bot(&binding.bot_id)
                        && let Some(home) = bot.home_chat_id
                    {
                        let warning = format!("[Channel 投递失败] {} 已重试 {} 次仍未送达。错误：{}。请检查 Channel 凭据或网络。", message_kind, attempts, error);
                        let _ = doc_host.queue_message_with_behavior(&home, &warning, Vec::new(), false);
                    }
                } else {
                    let delay = 30_u64.saturating_mul(2_u64.saturating_pow(attempts.min(5)));
                    let _ = store.mark_outbox_failed(item.id, attempts, Utc::now() + Duration::from_secs(delay), &error.to_string(), false);
                }
            }
        }
    }
}
