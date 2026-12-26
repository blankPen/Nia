//! 本地估算的前台用量费用（USD）。
//!
//! 价目表只是常用模型的公开标价近似值，用于桌面端展示大致成本；未知模型
//! 返回 `None`，界面只显示 token，不猜价格。价目单位：USD / 百万 token。

use crate::model::Usage;

#[derive(Debug, Clone, Copy)]
struct Price {
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
}

impl Price {
    const fn new(input: f64, output: f64, cache_read: f64, cache_write: f64) -> Self {
        Self { input, output, cache_read, cache_write }
    }
}

/// 顺序敏感：更具体的前缀在前。
const PRICES: &[(&str, Price)] = &[
    // Anthropic
    ("claude-opus", Price::new(15.0, 75.0, 1.5, 18.75)),
    ("claude-sonnet", Price::new(3.0, 15.0, 0.3, 3.75)),
    ("claude-haiku", Price::new(1.0, 5.0, 0.1, 1.25)),
    // OpenAI
    ("gpt-5-mini", Price::new(0.25, 2.0, 0.025, 0.25)),
    ("gpt-5-nano", Price::new(0.05, 0.4, 0.005, 0.05)),
    ("gpt-5", Price::new(1.25, 10.0, 0.125, 0.0)),
    ("gpt-4o-mini", Price::new(0.15, 0.6, 0.075, 0.0)),
    ("gpt-4o", Price::new(2.5, 10.0, 1.25, 0.0)),
    ("gpt-4.1-mini", Price::new(0.4, 1.6, 0.1, 0.0)),
    ("gpt-4.1-nano", Price::new(0.1, 0.4, 0.025, 0.0)),
    ("gpt-4.1", Price::new(2.0, 8.0, 0.5, 0.0)),
    ("o4-mini", Price::new(1.1, 4.4, 0.275, 0.0)),
    ("o3-mini", Price::new(1.1, 4.4, 0.55, 0.0)),
    ("o3", Price::new(2.0, 8.0, 0.5, 0.0)),
    // 其他常见兼容网关模型
    ("deepseek-chat", Price::new(0.27, 1.1, 0.07, 0.0)),
    ("deepseek-reasoner", Price::new(0.55, 2.19, 0.14, 0.0)),
    ("gemini-2.5-pro", Price::new(1.25, 10.0, 0.31, 0.0)),
    ("gemini-2.5-flash", Price::new(0.3, 2.5, 0.075, 0.0)),
    ("kimi-k2", Price::new(0.6, 2.5, 0.15, 0.0)),
    ("minimax-m2", Price::new(0.3, 1.2, 0.03, 0.0)),
];

fn lookup(model: &str) -> Option<Price> {
    let lower = model.trim().to_lowercase();
    if lower.is_empty() {
        return None;
    }
    PRICES
        .iter()
        .find(|(prefix, _)| lower.contains(prefix))
        .map(|(_, price)| *price)
}

/// 估算一轮的费用（USD）。未知模型返回 `None`。
pub fn estimate_cost_usd(model: &str, usage: &Usage) -> Option<f64> {
    let price = lookup(model)?;
    let cost = usage.input_tokens as f64 * price.input
        + usage.output_tokens as f64 * price.output
        + usage.cache_read_tokens as f64 * price.cache_read
        + usage.cache_write_tokens as f64 * price.cache_write;
    Some(cost / 1_000_000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_known_models_and_skips_unknown() {
        let usage = Usage {
            input_tokens: 1_000_000,
            output_tokens: 100_000,
            cache_read_tokens: 500_000,
            cache_write_tokens: 0,
        };
        let sonnet = estimate_cost_usd("claude-sonnet-4-5", &usage).unwrap();
        // 3 + 1.5 + 0.15 = 4.65
        assert!((sonnet - 4.65).abs() < 1e-6, "{sonnet}");
        let gpt = estimate_cost_usd("openai/gpt-4o-mini", &usage).unwrap();
        // 0.15 + 0.06 + 0.0375
        assert!((gpt - 0.2475).abs() < 1e-6, "{gpt}");
        assert!(estimate_cost_usd("group/never-stuck[1m]", &usage).is_none());
        assert!(estimate_cost_usd("", &usage).is_none());
    }

    #[test]
    fn more_specific_prefix_wins() {
        let usage = Usage { input_tokens: 1_000_000, output_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0 };
        let mini = estimate_cost_usd("gpt-4o-mini", &usage).unwrap();
        let full = estimate_cost_usd("gpt-4o", &usage).unwrap();
        assert!(mini < full);
    }
}
