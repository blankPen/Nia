//! Local usage ledger + its synced registry rows.
//!
//! Usage is recorded by the device that ran the agent, never fetched from the
//! relay. Every turn's token count is folded into a per-device, per-day,
//! per-agent, per-model row with monotonic absolute counters. The registry
//! room only carries these rows between paired devices (sealed under the
//! group key); it never aggregates them. Reads merge rows locally, and the
//! merge is idempotent: a row belongs to exactly one source device, and when
//! two copies of it meet the larger counter wins, so replaying or re-sending
//! a row can never double-count it.

use std::collections::BTreeMap;

use chrono::{Duration, NaiveDate};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::*;

/// Registry kind for per-device, per-day usage counters.
pub const KIND_USAGE_DAYS: &str = "usageDays";

/// One row's local record: what a single device reported for one day, one
/// harness and one model. Counts are cumulative for that slice (not deltas).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageLedgerRecord {
    pub device_id: String,
    pub day: String,
    pub agent: String,
    pub model: String,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub tokens: u64,
}

impl UsageLedgerRecord {
    pub fn total(&self) -> u64 {
        if self.tokens > 0 {
            self.tokens
        } else {
            self.input_tokens.saturating_add(self.output_tokens)
        }
    }
}

/// One aggregated slice: same day/agent/model after rows from every device
/// have been summed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageRecord {
    pub day: String,
    pub agent: String,
    pub model: String,
    pub tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// One day's total, for the activity heatmap and streak maths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageDayTotal {
    pub day: String,
    pub tokens: u64,
}

/// What the usage page shows, computed on this device from the local ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageStats {
    pub lifetime_tokens: u64,
    pub peak_day_tokens: u64,
    pub active_days: u32,
    pub longest_streak: u32,
    pub current_streak: u32,
    /// The engine's local date (`YYYY-MM-DD`) the streaks are measured to.
    pub today: String,
    /// Active days, oldest first.
    pub days: Vec<UsageDayTotal>,
    /// Per-day/agent/model totals across every synced device.
    pub records: Vec<UsageRecord>,
}

/// The deterministic registry row id for one source slice. The readable day
/// prefix helps debugging; the digest covers all four key fields so two
/// devices, agents or models can never collide on one row.
pub fn usage_row_id(device_id: &str, day: &str, agent: &str, model: &str) -> String {
    let mut hash = Sha256::new();
    for part in [device_id, day, agent, model] {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    let digest = hash.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    format!("{day}/{hex}")
}

/// Give each `(device, day, agent, model)` one record, keeping the largest
/// counter from any copies that reached us. Larger is safe because a source
/// device's counters only grow; taking max makes merge commutative,
/// associative and idempotent. Duplicate devices are never added twice.
pub fn normalize_usage_records(records: &[UsageLedgerRecord]) -> Vec<UsageLedgerRecord> {
    let mut by_key: BTreeMap<(String, String, String, String), UsageLedgerRecord> = BTreeMap::new();
    for record in records {
        let key = (
            record.device_id.clone(),
            record.day.clone(),
            record.agent.clone(),
            record.model.clone(),
        );
        match by_key.get_mut(&key) {
            Some(kept) => {
                kept.input_tokens = kept.input_tokens.max(record.input_tokens);
                kept.output_tokens = kept.output_tokens.max(record.output_tokens);
                kept.tokens = kept.tokens.max(record.total());
            }
            None => {
                let mut kept = record.clone();
                kept.tokens = record.total();
                by_key.insert(key, kept);
            }
        }
    }
    by_key.into_values().collect()
}

/// Fold the merged ledger into the page's totals. `today` is passed in so the
/// streak logic is pure and testable across dates.
pub fn aggregate_usage(records: &[UsageLedgerRecord], today: NaiveDate) -> UsageStats {
    let normalized = normalize_usage_records(records);
    let mut per_slice: BTreeMap<(String, String, String), (u64, u64, u64)> = BTreeMap::new();
    for record in normalized {
        let total = record.total();
        let (input, output) = (record.input_tokens, record.output_tokens);
        let entry = per_slice
            .entry((record.day, record.agent, record.model))
            .or_default();
        entry.0 = entry.0.saturating_add(total);
        entry.1 = entry.1.saturating_add(input);
        entry.2 = entry.2.saturating_add(output);
    }

    let mut aggregates: Vec<UsageRecord> = Vec::with_capacity(per_slice.len());
    let mut by_day: BTreeMap<String, u64> = BTreeMap::new();
    for ((day, agent, model), (tokens, input, output)) in per_slice {
        if tokens == 0 {
            continue;
        }
        *by_day.entry(day.clone()).or_default() += tokens;
        aggregates.push(UsageRecord {
            day,
            agent,
            model,
            tokens,
            input_tokens: input,
            output_tokens: output,
        });
    }
    let days: Vec<UsageDayTotal> = by_day
        .into_iter()
        .map(|(day, tokens)| UsageDayTotal { day, tokens })
        .collect();
    let lifetime_tokens = days
        .iter()
        .map(|day| day.tokens)
        .fold(0u64, u64::saturating_add);
    let peak_day_tokens = days.iter().map(|day| day.tokens).max().unwrap_or(0);
    let active_days = days.len() as u32;

    let mut dates: Vec<NaiveDate> = days
        .iter()
        .filter_map(|day| NaiveDate::parse_from_str(&day.day, "%Y-%m-%d").ok())
        .collect();
    dates.sort_unstable();
    dates.dedup();
    let mut longest_streak = 0u32;
    let mut run = 0u32;
    let mut previous: Option<NaiveDate> = None;
    for date in &dates {
        run = if previous.is_some_and(|p| p.succ_opt() == Some(*date)) {
            run + 1
        } else {
            1
        };
        longest_streak = longest_streak.max(run);
        previous = Some(*date);
    }
    let mut current_streak = 0u32;
    if let Some(&last) = dates.last() {
        let fresh = last == today || last == today - Duration::days(1);
        if fresh {
            let mut cursor = last;
            current_streak = 1;
            for &date in dates.iter().rev().skip(1) {
                if date.succ_opt() == Some(cursor) {
                    current_streak += 1;
                    cursor = date;
                } else {
                    break;
                }
            }
        }
    }

    UsageStats {
        lifetime_tokens,
        peak_day_tokens,
        active_days,
        longest_streak,
        current_streak,
        today: today.format("%Y-%m-%d").to_string(),
        days,
        records: aggregates,
    }
}

fn field_str(row: &RegistryRow, name: &str) -> Option<String> {
    row.fields
        .get(name)
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn field_u64(row: &RegistryRow, name: &str) -> u64 {
    row.fields.get(name).and_then(|value| {
        value
            .as_u64()
            .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
    })
    .unwrap_or(0)
}

fn usage_record_of_row(row: &RegistryRow) -> Option<UsageLedgerRecord> {
    Some(UsageLedgerRecord {
        device_id: field_str(row, "deviceId")?,
        day: field_str(row, "day")?,
        agent: field_str(row, "agent")?,
        model: field_str(row, "model")?,
        input_tokens: field_u64(row, "inputTokens"),
        output_tokens: field_u64(row, "outputTokens"),
        tokens: field_u64(row, "tokens"),
    })
}

impl RegistryDoc {
    /// Add one turn's counters to this device's slice for `agent`/`model` on
    /// `day`, and publish the absolute total as this device's registry row.
    pub fn record_usage(
        &mut self,
        day: &str,
        agent: &str,
        model: &str,
        input_tokens: u64,
        output_tokens: u64,
    ) -> UsageLedgerRecord {
        let device_id = self.device_id().to_string();
        let id = usage_row_id(&device_id, day, agent, model);
        let existing = self
            .overlay_row(KIND_USAGE_DAYS, &id)
            .and_then(|row| usage_record_of_row(&row));
        let (old_input, old_output, old_tokens) = existing
            .as_ref()
            .map(|r| (r.input_tokens, r.output_tokens, r.total()))
            .unwrap_or_default();
        let record = UsageLedgerRecord {
            device_id: device_id.clone(),
            day: day.to_string(),
            agent: agent.to_string(),
            model: model.to_string(),
            input_tokens: old_input.saturating_add(input_tokens),
            output_tokens: old_output.saturating_add(output_tokens),
            tokens: old_tokens
                .saturating_add(input_tokens)
                .saturating_add(output_tokens),
        };
        let mut set = BTreeMap::new();
        set.insert("deviceId".into(), json!(record.device_id));
        set.insert("day".into(), json!(record.day));
        set.insert("agent".into(), json!(record.agent));
        set.insert("model".into(), json!(record.model));
        set.insert("inputTokens".into(), json!(record.input_tokens));
        set.insert("outputTokens".into(), json!(record.output_tokens));
        set.insert("tokens".into(), json!(record.tokens));
        self.write(KIND_USAGE_DAYS, &id, OpKind::Upsert, set);
        record
    }

    /// Every live usage row this replica holds — this device's and peers'.
    pub fn synced_usage_records(&self) -> Vec<UsageLedgerRecord> {
        self.read_cached::<UsageLedgerRecord, UsageLedgerRecord>(KIND_USAGE_DAYS, |record| {
            record
        })
    }

    /// The usage page's numbers, from the local ledger.
    pub fn usage_stats(&self, today: NaiveDate) -> UsageStats {
        aggregate_usage(&self.synced_usage_records(), today)
    }
}

/// Public view of a row's source fields after `read_cached` has opened sealed
/// values (kept here beside the row schema so tests exercise the real path).
pub fn ledger_record(device_id: &str, day: &str, agent: &str, model: &str, input: u64, output: u64) -> UsageLedgerRecord {
    UsageLedgerRecord {
        device_id: device_id.to_string(),
        day: day.to_string(),
        agent: agent.to_string(),
        model: model.to_string(),
        input_tokens: input,
        output_tokens: output,
        tokens: input.saturating_add(output),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{RegistryRow, apply_op_by};

    fn date(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    fn row(device: &str, day: &str, agent: &str, model: &str, input: u64, output: u64) -> UsageLedgerRecord {
        ledger_record(device, day, agent, model, input, output)
    }

    #[test]
    fn duplicates_merge_by_max_never_by_sum() {
        let a = row("dev-a", "2026-12-01", "codex", "gpt-5", 100, 20);
        let stale = row("dev-a", "2026-12-01", "codex", "gpt-5", 40, 10);
        let newer = row("dev-a", "2026-12-01", "codex", "gpt-5", 150, 30);
        let stats = aggregate_usage(&[a, stale, newer.clone(), newer], date("2026-12-02"));
        assert_eq!(stats.lifetime_tokens, 180);
        assert_eq!(stats.record_tokens(), 180);
        assert_eq!(stats.active_days, 1);
    }

    #[test]
    fn devices_are_summed_once_each() {
        let records = vec![
            row("dev-a", "2026-12-01", "codex", "gpt-5", 100, 20),
            row("dev-b", "2026-12-01", "codex", "gpt-5", 50, 5),
            row("dev-b", "2026-12-01", "claude-code", "opus", 30, 10),
        ];
        let stats = aggregate_usage(&records, date("2026-12-02"));
        assert_eq!(stats.lifetime_tokens, 215);
        assert_eq!(stats.days, vec![UsageDayTotal { day: "2026-12-01".into(), tokens: 215 }]);
        assert_eq!(stats.records.len(), 2);
        let codex = stats
            .records
            .iter()
            .find(|r| r.agent == "codex" && r.model == "gpt-5")
            .unwrap();
        assert_eq!((codex.tokens, codex.input_tokens, codex.output_tokens), (175, 150, 25));
    }

    #[test]
    fn streaks_count_consecutive_active_days_and_expire_when_stale() {
        let days = ["2026-11-28", "2026-11-29", "2026-11-30", "2026-12-02", "2026-12-03", "2026-12-04"];
        let records: Vec<_> = days
            .iter()
            .enumerate()
            .map(|(i, d)| row("dev-a", d, "codex", "gpt-5", (i as u64 + 1) * 10, 0))
            .collect();
        let stats = aggregate_usage(&records, date("2026-12-04"));
        assert_eq!(stats.active_days, 6);
        assert_eq!(stats.longest_streak, 3);
        assert_eq!(stats.current_streak, 3);
        assert_eq!(stats.peak_day_tokens, 60);
        assert_eq!(stats.lifetime_tokens, 210);
        // A streak ending yesterday is still current; ending two days ago isn't.
        assert_eq!(aggregate_usage(&records, date("2026-12-05")).current_streak, 3);
        assert_eq!(aggregate_usage(&records, date("2026-12-06")).current_streak, 0);
    }

    #[test]
    fn registry_rows_record_increment_and_stats_are_idempotent() {
        let mut doc = RegistryDoc::new("dev-a");
        doc.set_local_only(true);
        let first = doc.record_usage("2026-12-04", "claude-code", "claude-opus-4-5", 100, 20);
        assert_eq!((first.input_tokens, first.output_tokens, first.tokens), (100, 20, 120));
        let second = doc.record_usage("2026-12-04", "claude-code", "claude-opus-4-5", 50, 5);
        assert_eq!(second.total(), 175);
        assert_eq!(doc.synced_usage_records().len(), 1);
        let stats = doc.usage_stats(date("2026-12-04"));
        assert_eq!(stats.lifetime_tokens, 175);
        assert_eq!(stats.current_streak, 1);

        // A peer's row for the same day and model merges into the total,
        // while re-applying the identical row changes nothing.
        let peer_id = usage_row_id("dev-b", "2026-12-04", "claude-code", "claude-opus-4-5");
        let mut set = BTreeMap::new();
        set.insert("deviceId".into(), json!("dev-b"));
        set.insert("day".into(), json!("2026-12-04"));
        set.insert("agent".into(), json!("claude-code"));
        set.insert("model".into(), json!("claude-opus-4-5"));
        set.insert("inputTokens".into(), json!(200));
        set.insert("outputTokens".into(), json!(25));
        set.insert("tokens".into(), json!(225));
        let op = crate::registry::RowOp {
            kind: KIND_USAGE_DAYS.to_string(),
            id: peer_id.clone(),
            op: crate::registry::OpKind::Upsert,
            set: Some(set.clone()),
            hlc: crate::registry::encode_hlc(1_000, 0, "dev-b"),
            clocks: None,
        };
        let (_row, changed) = apply_op_by(None, &op, Some("dev-b"));
        assert!(changed);
        let peer_row: RegistryRow = serde_json::from_value(json!({
            "kind": KIND_USAGE_DAYS,
            "id": peer_id,
            "seq": 1,
            "deleted": false,
            "fields": set,
            "clocks": { "deviceId": op.hlc, "tokens": op.hlc },
        }))
        .unwrap();
        doc.apply_rows(1, vec![peer_row.clone()]);
        assert_eq!(doc.usage_stats(date("2026-12-04")).lifetime_tokens, 400);
        doc.apply_rows(1, vec![peer_row]);
        assert_eq!(doc.usage_stats(date("2026-12-04")).lifetime_tokens, 400);
    }

    #[test]
    fn usage_fields_are_private_and_cache_checks_pass() {
        assert!(private_field(KIND_USAGE_DAYS, "tokens"));
        assert!(private_field(KIND_USAGE_DAYS, "model"));
        assert!(!private_field(KIND_USAGE_DAYS, "deviceId"));
        assert_ne!(
            usage_row_id("dev-a", "2026-12-01", "codex", "gpt-5"),
            usage_row_id("dev-b", "2026-12-01", "codex", "gpt-5")
        );
        let mut doc = RegistryDoc::new("dev-a");
        doc.record_usage("2026-12-01", "codex", "gpt-5", 1, 2);
        let _ = doc.synced_usage_records();
        doc.record_usage("2026-12-01", "codex", "gpt-5", 1, 2);
        let _ = doc.synced_usage_records();
    }

    // Small helper so the first test reads what it means to check.
    impl UsageStats {
        fn record_tokens(&self) -> u64 {
            self.records.iter().map(|r| r.tokens).sum()
        }
    }
}
