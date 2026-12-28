//! 每轮埋点与延迟分位数：首 token、首字、派单回执、总耗时。
//!
//! 这些数字既写入结构化日志（`bot.turn_received` / `bot.first_token` /
//! `bot.first_text` / `bot.tool_round` / `bot.ticket_receipt` / `bot.cache`），
//! 也用于和 slim Claude 前台做同口径的 P50/P95 对比。

use serde::{Deserialize, Serialize};

/// 一轮前台对话的观测数据（不含凭据与原文）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnMetrics {
    pub turn_id: String,
    pub source: String,
    /// 模型第一次产出任何事件（文本增量或工具调用）距收到输入。
    pub first_token_ms: Option<u64>,
    /// 第一段可见正文距收到输入。
    pub first_text_ms: Option<u64>,
    /// 第一个 Issue/工具回执距收到输入。
    pub first_receipt_ms: Option<u64>,
    pub total_ms: u64,
    pub rounds: u8,
    pub tool_calls: usize,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub corrected: bool,
    pub recalled_memories: usize,
}

/// 一组样本的 P50 / P95（毫秒，nearest-rank）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LatencyPercentiles {
    pub samples: usize,
    pub p50_ms: u64,
    pub p95_ms: u64,
}

/// 空样本返回 `None`。
pub fn percentiles(samples: &[u64]) -> Option<LatencyPercentiles> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    Some(LatencyPercentiles {
        samples: sorted.len(),
        p50_ms: nearest_rank(&sorted, 50),
        p95_ms: nearest_rank(&sorted, 95),
    })
}

/// 把 `Option` 样本（没发生的观测）收拢成分位数。
pub fn summarize(samples: &[Option<u64>]) -> Option<LatencyPercentiles> {
    let values: Vec<u64> = samples.iter().filter_map(|value| *value).collect();
    percentiles(&values)
}

/// 一组轮次的延迟分位汇总：首 token / 首字 / 派单回执 / 总耗时。
/// 与 slim Claude 的 `first_word` 日志同口径，可直接做 P50/P95 对比。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LatencySummary {
    pub turns: usize,
    pub first_token_ms: Option<LatencyPercentiles>,
    pub first_text_ms: Option<LatencyPercentiles>,
    pub first_receipt_ms: Option<LatencyPercentiles>,
    pub total_ms: Option<LatencyPercentiles>,
}

/// 把多轮 [`TurnMetrics`] 收拢成各观测点的 P50 / P95；缺失的观测不占样本。
pub fn summarize_turns(samples: &[TurnMetrics]) -> LatencySummary {
    let first_token: Vec<Option<u64>> = samples.iter().map(|m| m.first_token_ms).collect();
    let first_text: Vec<Option<u64>> = samples.iter().map(|m| m.first_text_ms).collect();
    let first_receipt: Vec<Option<u64>> = samples.iter().map(|m| m.first_receipt_ms).collect();
    let totals: Vec<u64> = samples.iter().map(|m| m.total_ms).collect();
    LatencySummary {
        turns: samples.len(),
        first_token_ms: summarize(&first_token),
        first_text_ms: summarize(&first_text),
        first_receipt_ms: summarize(&first_receipt),
        total_ms: percentiles(&totals),
    }
}

fn nearest_rank(sorted: &[u64], percent: usize) -> u64 {
    let rank = (percent * sorted.len()).div_ceil(100).clamp(1, sorted.len());
    sorted[rank - 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_use_nearest_rank() {
        let stats = percentiles(&[50, 10, 40, 20, 30]).expect("non-empty");
        assert_eq!(stats.samples, 5);
        assert_eq!(stats.p50_ms, 30);
        assert_eq!(stats.p95_ms, 50);

        let twenty: Vec<u64> = (1..=20).collect();
        let stats = percentiles(&twenty).expect("non-empty");
        assert_eq!(stats.p50_ms, 10);
        assert_eq!(stats.p95_ms, 19);
    }

    #[test]
    fn summarize_skips_missing_observations() {
        assert_eq!(summarize(&[None, None]), None);
        let stats = summarize(&[Some(120), None, Some(80)]).expect("some");
        assert_eq!(stats.samples, 2);
        // nearest-rank：P50 取 ceil(0.5*2)=1 个样本，P95 取第 2 个。
        assert_eq!(stats.p50_ms, 80);
        assert_eq!(stats.p95_ms, 120);
    }

    #[test]
    fn summarize_turns_reports_each_latency_point() {
        let turn = |id: &str, token: Option<u64>, text: Option<u64>, receipt: Option<u64>, total: u64| {
            TurnMetrics {
                turn_id: id.into(),
                source: "chat".into(),
                first_token_ms: token,
                first_text_ms: text,
                first_receipt_ms: receipt,
                total_ms: total,
                ..Default::default()
            }
        };
        let samples = vec![
            turn("a", Some(100), Some(120), None, 400),
            turn("b", Some(200), Some(240), Some(260), 800),
            turn("c", Some(300), Some(360), None, 1200),
        ];
        let summary = summarize_turns(&samples);
        assert_eq!(summary.turns, 3);
        let token = summary.first_token_ms.expect("tokens");
        assert_eq!((token.samples, token.p50_ms, token.p95_ms), (3, 200, 300));
        let text = summary.first_text_ms.expect("texts");
        assert_eq!((text.p50_ms, text.p95_ms), (240, 360));
        let receipt = summary.first_receipt_ms.expect("receipts");
        assert_eq!((receipt.samples, receipt.p50_ms, receipt.p95_ms), (1, 260, 260));
        let total = summary.total_ms.expect("totals");
        assert_eq!((total.p50_ms, total.p95_ms), (800, 1200));
    }

    #[test]
    fn metrics_round_trip_as_camel_case() {
        let metrics = TurnMetrics {
            turn_id: "t1".into(),
            source: "chat".into(),
            first_token_ms: Some(120),
            first_text_ms: Some(180),
            first_receipt_ms: Some(240),
            total_ms: 900,
            rounds: 2,
            tool_calls: 1,
            input_tokens: 1000,
            output_tokens: 120,
            cache_read_tokens: 800,
            cache_write_tokens: 100,
            corrected: false,
            recalled_memories: 3,
        };
        let value = serde_json::to_value(&metrics).unwrap();
        assert_eq!(value["firstTextMs"], 180);
        assert_eq!(value["cacheReadTokens"], 800);
        assert_eq!(value["recalledMemories"], 3);
        let back: TurnMetrics = serde_json::from_value(value).unwrap();
        assert_eq!(back, metrics);
    }
}
