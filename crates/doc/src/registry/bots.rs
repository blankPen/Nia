//! Bots mirrored into the synced registry so every device's Bots module can
//! show the Bots made on any device, side by side.
//!
//! The ledger (`bots.sqlite3`) stays local to the device that owns the Bot:
//! tickets, dispatches and memory files are that device's. What travels is
//! the Bot's own row (name, folder, harness, policy, projects, avatar,
//! home chat id) plus the one-line soul summary the Bots list shows. The row
//! is per-field LWW like every registry row — the owning device writes it,
//! other devices read it and show it read-only.

use super::*;

use nia_proto::bot::Bot;

/// Registry kind for synced Bot rows.
pub const KIND_BOTS: &str = "bots";

/// A Bot as read back from the synced registry: the wire row plus its
/// summary line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncedBot {
    pub bot: Bot,
    pub soul_summary: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSyncedBot {
    #[serde(flatten)]
    bot: Bot,
    #[serde(default)]
    soul_summary: String,
}

impl RegistryDoc {
    /// Publish this device's Bot row (and its soul summary) into the synced
    /// registry. Called by the owning device whenever a Bot is created,
    /// updated or removed.
    pub fn sync_bot(&mut self, bot: &Bot, soul_summary: &str) {
        let mut bot = bot.clone();
        bot.device_id = Some(self.device_id().to_string());
        let Ok(Value::Object(map)) = serde_json::to_value(&bot) else {
            return;
        };
        let mut set: BTreeMap<String, Value> = map.into_iter().collect();
        set.insert("soulSummary".to_string(), json!(soul_summary));
        // Optional fields that are cleared (the avatar reset to the default,
        // a model unset) must travel as an explicit null: `Bot` skips `None`
        // when serialized, and a missing key is no write at all, so a peer
        // would keep showing the old value forever.
        for (key, value) in [
            ("model", json!(&bot.model)),
            ("homeChatId", json!(&bot.home_chat_id)),
            ("avatar", json!(&bot.avatar)),
        ] {
            set.insert(key.to_string(), value);
        }
        self.write(KIND_BOTS, &bot.id, OpKind::Upsert, set);
    }

    /// Tombstone a Bot row this device removed.
    pub fn remove_bot(&mut self, bot_id: &str) {
        self.delete_row_ops(&[(KIND_BOTS, bot_id)]);
    }

    /// Every live Bot row in the registry (this device's own and peers').
    pub fn synced_bots(&self) -> Vec<SyncedBot> {
        self.read_cached::<RawSyncedBot, SyncedBot>(KIND_BOTS, |raw| SyncedBot {
            bot: raw.bot,
            soul_summary: raw.soul_summary,
        })
    }
}

impl RegistryDoc {
    /// The synced Bot with this id, when present.
    pub fn synced_bot(&self, bot_id: &str) -> Option<SyncedBot> {
        let row = self.overlay_row(KIND_BOTS, bot_id)?;
        let raw: RawSyncedBot = serde_json::from_value(self.row_value(KIND_BOTS, &row)).ok()?;
        Some(SyncedBot {
            bot: raw.bot,
            soul_summary: raw.soul_summary,
        })
    }
}
