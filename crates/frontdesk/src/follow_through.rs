//! 空承诺检测：模型嘴上说「已开单 / 交给我了」却没有调用任何工具时，
//! 在循环内部补一次纠偏，而不是让用户误以为任务已经启动。

/// 纠偏提示。只在模型第一次空承诺时追加一次。
pub const CORRECTION_PROMPT: &str = "[系统纠偏] 你刚才的回复表示已经创建 Issue 或开始处理任务，但这一轮没有调用任何工具。\
如果用户确实要求执行，请现在调用 bot_ticket_create 新建 Issue（把理解到的需求写进 title/brief/doneMeans，request 可选）；\
如果只需要回答问题，请直接说明，不要编造 Issue 编号或进度。";

const PROMISE_PHRASES: &[&str] = &[
    "已开单",
    "已开 issue",
    "已经开 issue",
    "已经开单",
    "帮你开单",
    "给你开单",
    "我开了",
    "开了个 issue",
    "开了 issue",
    "创建了 issue",
    "已创建 issue",
    "已经创建 issue",
    "已排队",
    "已经排队",
    "已派给",
    "已经派给",
    "已安排",
    "已分配给",
    "马上开单",
    "这就开单",
    "我来开单",
    "我去开单",
    "我来派单",
    "已转给后台",
    "已交给后台",
    "交给 worker",
    "opened a ticket",
    "created a ticket",
    "filed a ticket",
    "opened an issue",
    "created an issue",
    "filed an issue",
    "i've queued",
    "i have queued",
    "已经交给",
    "开始处理了",
    "已开始处理",
];

/// 回复里是否承诺了「已经开单 / 开始执行」一类的动作。
pub fn promised_dispatch(text: &str) -> bool {
    let lower = text.to_lowercase();
    // 否定说法不算承诺。
    const NEGATIONS: &[&str] = &["没有开单", "没开单", "未开单", "没有创建", "未创建", "不能开单"];
    if NEGATIONS.iter().any(|neg| lower.contains(neg)) {
        return false;
    }
    PROMISE_PHRASES.iter().any(|phrase| lower.contains(phrase))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_promises_in_chinese_and_english() {
        assert!(promised_dispatch("tk-8 已排队，我会保留改动，不提交。"));
        assert!(promised_dispatch("已创建 Issue，worker 马上开始。"));
        assert!(promised_dispatch("I've opened a ticket for that."));
        assert!(promised_dispatch("已交给后台处理，稍后回报。"));
    }

    #[test]
    fn plain_answers_and_negations_are_not_promises() {
        assert!(!promised_dispatch("导出失败通常有三个原因：……"));
        assert!(!promised_dispatch("我还没有开单，需要确认使用哪个项目。"));
        assert!(!promised_dispatch("这个不需要开单。"));
        assert!(!promised_dispatch(""));
    }
}
