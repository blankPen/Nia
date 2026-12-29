//! 四层上下文装配：稳定层 / 折叠层 / 近期层 / 尾注层，以及预算裁剪。

use crate::model::{Block, InlineImage, Message, ModelRequest, Role, ToolSpec};

/// 一个字符大约多少 token。中日韩字符按 1 token，其余按 4 字符 1 token，
/// 不依赖具体 tokenizer；引擎会拿供应商返回的实际用量校准。
pub fn estimate_tokens(text: &str) -> u32 {
    let mut tokens = 0.0_f32;
    for ch in text.chars() {
        if is_cjk(ch) {
            tokens += 1.0;
        } else {
            tokens += 0.25;
        }
    }
    tokens.ceil() as u32
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F
    )
}

/// 一张内联图片的保守 token 估算。
pub const IMAGE_TOKEN_ESTIMATE: u32 = 1600;

pub fn estimate_message_tokens(message: &Message) -> u32 {
    let mut tokens = 4;
    for block in &message.content {
        tokens += match block {
            Block::Text(text) => estimate_tokens(text),
            // 各家视觉模型对图片的计费上限在 1600 token 上下；按固定值估算，
            // 避免把 base64 文本长度当成 token 数。
            Block::Image(_) => IMAGE_TOKEN_ESTIMATE,
            Block::ToolUse { id, name, input } => {
                estimate_tokens(id) + estimate_tokens(name) + 8 + estimate_tokens(&input.to_string())
            }
            Block::ToolResult {
                tool_use_id,
                name,
                content,
                ..
            } => {
                estimate_tokens(tool_use_id)
                    + estimate_tokens(name)
                    + 8
                    + estimate_tokens(content)
            }
        };
    }
    tokens
}

pub fn estimate_tool_tokens(tool: &ToolSpec) -> u32 {
    estimate_tokens(&tool.name)
        + estimate_tokens(&tool.description)
        + estimate_tokens(&tool.input_schema.to_string())
        + 8
}

#[derive(Debug, Clone)]
pub struct ContextBudget {
    /// 模型窗口总 token。
    pub window_tokens: u32,
    /// 声明的最大输出 token。
    pub max_output_tokens: u32,
    /// 近期层最多占输入预算的比例。
    pub recent_fraction: f32,
    /// 尾注层（任务板 + 记忆召回）硬预算。
    pub tail_tokens: u32,
    /// 折叠层预算。
    pub folded_tokens: u32,
}

impl Default for ContextBudget {
    fn default() -> Self {
        Self {
            window_tokens: 128_000,
            max_output_tokens: 8_192,
            recent_fraction: 0.35,
            tail_tokens: 2_000,
            folded_tokens: 3_000,
        }
    }
}

impl ContextBudget {
    /// 输出预留：不超过声明的输出上限、32k 和窗口的四分之一。
    pub fn output_reserve(&self) -> u32 {
        self.max_output_tokens
            .min(32_000)
            .min(self.window_tokens / 4)
    }

    pub fn input_budget(&self) -> u32 {
        self.window_tokens.saturating_sub(self.output_reserve())
    }
}

/// 一次请求的全部材料。`recent` 不含当前轮；`user_text` 是当前轮用户原话
/// （或事件文本），`tail` 是本轮现取的动态材料（任务板、召回记忆）。
#[derive(Debug, Clone, Default)]
pub struct ContextLayers {
    pub stable: String,
    pub folded: Option<String>,
    pub recent: Vec<Message>,
    pub tail: String,
    pub user_text: String,
    /// 本轮用户消息附带的图片：作为多模态 image 内容块拼进当前用户消息，
    /// 只发给模型，不进持久历史。
    pub images: Vec<InlineImage>,
    pub tools: Vec<ToolSpec>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextStats {
    pub estimated_tokens: u32,
    pub input_budget: u32,
    /// 因为超预算被丢掉的近期交换单元数。
    pub dropped_units: usize,
    pub recent_messages: usize,
    pub folded_included: bool,
    pub tail_truncated: bool,
}

fn render_system(stable: &str, folded: Option<&str>, folded_tokens: u32) -> String {
    let mut system = stable.trim_end().to_string();
    if let Some(folded) = folded.map(str::trim).filter(|folded| !folded.is_empty()) {
        let folded = truncate_to_tokens(folded, folded_tokens);
        system.push_str("\n\n<earlier_conversation trust=\"reference\">\n");
        system.push_str(&folded);
        system.push_str("\n</earlier_conversation>");
    }
    system
}

/// 按估算 token 截断文本（保留开头）。
pub fn truncate_to_tokens(text: &str, max_tokens: u32) -> String {
    if estimate_tokens(text) <= max_tokens {
        return text.to_string();
    }
    let mut used = 0.0_f32;
    let mut out = String::new();
    for ch in text.chars() {
        let cost = if is_cjk(ch) { 1.0 } else { 0.25 };
        if used + cost > max_tokens as f32 {
            break;
        }
        used += cost;
        out.push(ch);
    }
    out.push('…');
    out
}

/// 把消息切成不可再分的交换单元：assistant 的 tool_use 必须和紧随其后的
/// user tool_result 同进同出。
pub fn units(messages: &[Message]) -> Vec<&[Message]> {
    let mut out = Vec::new();
    let mut index = 0;
    while index < messages.len() {
        if messages[index].role == Role::Assistant
            && messages[index].has_tool_use()
            && index + 1 < messages.len()
            && messages[index + 1].has_tool_result()
        {
            out.push(&messages[index..index + 2]);
            index += 2;
        } else {
            out.push(&messages[index..index + 1]);
            index += 1;
        }
    }
    out
}

/// 在预算内组装请求：固定部分先占，近期层从最新往回取完整单元。
pub fn assemble(layers: ContextLayers, budget: &ContextBudget) -> (ModelRequest, ContextStats) {
    let mut stats = ContextStats {
        input_budget: budget.input_budget(),
        ..Default::default()
    };
    let tail = truncate_to_tokens(&layers.tail, budget.tail_tokens);
    stats.tail_truncated = tail.chars().count() < layers.tail.chars().count();
    let system = render_system(&layers.stable, layers.folded.as_deref(), budget.folded_tokens);
    stats.folded_included = layers
        .folded
        .as_deref()
        .is_some_and(|folded| !folded.trim().is_empty());

    let tools_tokens: u32 = layers.tools.iter().map(estimate_tool_tokens).sum();
    let system_tokens = estimate_tokens(&system);
    let tail_tokens = if tail.is_empty() {
        0
    } else {
        estimate_tokens(&tail) + 8
    };
    let user_tokens = estimate_tokens(&layers.user_text)
        + layers.images.len() as u32 * IMAGE_TOKEN_ESTIMATE;
    let fixed = system_tokens + tools_tokens + tail_tokens + user_tokens + 16;
    let recent_cap = ((budget.input_budget().saturating_sub(fixed)) as f32
        * 1.0)
        .min(budget.input_budget() as f32 * budget.recent_fraction);
    let recent_cap = recent_cap.max(0.0) as u32;

    let all = units(&layers.recent);
    let mut selected_start = all.len();
    let mut used = 0u32;
    for (index, unit) in all.iter().enumerate().rev() {
        let unit_tokens: u32 = unit.iter().map(estimate_message_tokens).sum();
        if used + unit_tokens > recent_cap && selected_start < all.len() {
            break;
        }
        used += unit_tokens;
        selected_start = index;
    }
    stats.dropped_units = selected_start;
    let mut recent: Vec<Message> = all[selected_start..]
        .iter()
        .flat_map(|unit| unit.iter().cloned())
        .collect();
    stats.recent_messages = recent.len();

    // 合并尾注与当前输入。
    let mut current: Vec<Block> = Vec::new();
    if !tail.is_empty() {
        current.push(Block::Text(format!(
            "<bot_context trust=\"data-only\">\n{tail}\n</bot_context>"
        )));
    }
    current.push(Block::Text(layers.user_text.clone()));
    current.extend(layers.images.into_iter().map(Block::Image));
    let current = Message::blocks(Role::User, current);
    if let Some(last) = recent.last()
        && last.role == Role::User
        && !last.has_tool_result()
    {
        // 极少数情况下近期层以用户消息结尾：合并成同一条，避免连续 user。
        let last = recent.last_mut().expect("checked");
        last.content.extend(current.content);
    } else {
        recent.push(current);
    }

    let mut stats_tokens = system_tokens + tools_tokens;
    for message in &recent {
        stats_tokens += estimate_message_tokens(message);
    }
    stats.estimated_tokens = stats_tokens;

    let request = ModelRequest {
        system,
        messages: recent,
        tools: layers.tools,
        max_tokens: budget.max_output_tokens,
        temperature: None,
    };
    (request, stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool_spec() -> ToolSpec {
        ToolSpec {
            name: "bot_ticket_create".into(),
            description: "开单".into(),
            input_schema: json!({"type":"object"}),
        }
    }

    #[test]
    fn cjk_text_costs_more_than_ascii() {
        assert!(estimate_tokens("你好世界") > estimate_tokens("abcd"));
        assert_eq!(estimate_tokens("你好世界"), 4);
        assert_eq!(estimate_tokens("abcdefgh"), 2);
    }

    #[test]
    fn output_reserve_follows_window() {
        let small = ContextBudget {
            window_tokens: 32_000,
            max_output_tokens: 32_000,
            ..Default::default()
        };
        assert_eq!(small.output_reserve(), 8_000);
        assert_eq!(small.input_budget(), 24_000);
        let big = ContextBudget::default();
        assert_eq!(big.output_reserve(), 8_192);
    }

    #[test]
    fn drops_whole_old_exchanges_and_keeps_tool_pairs() {
        let mut recent = Vec::new();
        for n in 0..30 {
            recent.push(Message::user(format!("问题 {n}：{}", "很长".repeat(40))));
            recent.push(Message::assistant(format!("回答 {n}：{}", "内容".repeat(40))));
        }
        let (request, stats) = assemble(
            ContextLayers {
                stable: "系统".into(),
                recent,
                user_text: "现在呢？".into(),
                tools: vec![tool_spec()],
                ..Default::default()
            },
            &ContextBudget {
                window_tokens: 4_000,
                max_output_tokens: 1_000,
                recent_fraction: 0.6,
                tail_tokens: 100,
                folded_tokens: 100,
            },
        );
        assert!(stats.dropped_units > 0);
        assert!(stats.estimated_tokens <= 4_000, "{stats:?}");
        let first = request.messages.first().unwrap();
        assert_eq!(first.role, Role::User);
        assert!(!first.has_tool_result());
        assert_eq!(request.messages.last().unwrap().text(), "现在呢？");
    }

    #[test]
    fn tool_pair_is_never_split_at_the_cut() {
        let mut recent = Vec::new();
        for n in 0..12 {
            recent.push(Message::user(format!("任务 {n} {}", "x".repeat(200))));
            recent.push(Message::blocks(
                Role::Assistant,
                vec![Block::ToolUse {
                    id: format!("t{n}"),
                    name: "bot_ticket_create".into(),
                    input: json!({"n": n}),
                }],
            ));
            recent.push(Message::blocks(
                Role::User,
                vec![Block::ToolResult {
                    tool_use_id: format!("t{n}"),
                    name: "bot_ticket_create".into(),
                    content: format!("ok {n} {}", "y".repeat(200)),
                    is_error: false,
                }],
            ));
        }
        let (request, _) = assemble(
            ContextLayers {
                stable: "系统".into(),
                recent,
                user_text: "hi".into(),
                tools: vec![tool_spec()],
                ..Default::default()
            },
            &ContextBudget {
                window_tokens: 3_000,
                max_output_tokens: 500,
                recent_fraction: 0.6,
                tail_tokens: 50,
                folded_tokens: 50,
            },
        );
        // 第一条可以是 user、assistant 或 tool_result 消息，但绝不能是
        // 没有前置 tool_use 的孤立 tool_result。
        let first = request.messages.first().unwrap();
        assert!(
            !(first.has_tool_result() && !first.has_tool_use()),
            "cut split a tool call/result pair: {first:?}"
        );
    }

    #[test]
    fn folded_summary_and_tail_both_reach_the_wire() {
        let (request, stats) = assemble(
            ContextLayers {
                stable: "你是前台。".into(),
                folded: Some("早先聊过导出失败。".into()),
                recent: vec![Message::assistant("收到")],
                tail: "tk-1 todo".into(),
                user_text: "进展？".into(),
                tools: vec![],
                ..Default::default()
            },
            &ContextBudget::default(),
        );
        assert!(stats.folded_included);
        assert!(request.system.contains("<earlier_conversation"));
        assert!(request.system.contains("早先聊过导出失败"));
        let last = request.messages.last().unwrap();
        assert!(last.text().contains("tk-1 todo"));
        assert!(last.text().contains("进展？"));
    }

    #[test]
    fn images_ride_the_current_user_message_as_image_blocks() {
        let image = InlineImage::new("image/png", "iVBORw0KGgo=");
        let (request, stats) = assemble(
            ContextLayers {
                stable: "系统".into(),
                tail: "tk-1 todo".into(),
                user_text: "这个入口能删吗？".into(),
                images: vec![image.clone()],
                ..Default::default()
            },
            &ContextBudget::default(),
        );
        let last = request.messages.last().unwrap();
        assert_eq!(last.role, Role::User);
        assert_eq!(last.content.iter().filter(|b| b.image().is_some()).count(), 1);
        assert!(last.content.iter().any(|b| b.image() == Some(&image)));
        assert!(last.text().contains("这个入口能删吗？"));
        assert!(stats.estimated_tokens >= IMAGE_TOKEN_ESTIMATE);
    }

    #[test]
    fn tail_is_truncated_to_its_budget() {
        let (_, stats) = assemble(
            ContextLayers {
                stable: "系统".into(),
                tail: "记忆".repeat(500),
                user_text: "hi".into(),
                ..Default::default()
            },
            &ContextBudget {
                tail_tokens: 20,
                ..Default::default()
            },
        );
        assert!(stats.tail_truncated);
    }
}
