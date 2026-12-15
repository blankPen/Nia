//! What a Bot's main chat is told about itself.
//!
//! The persona is not stored on the chat: it is read from the Bot's folder
//! every time the instructions are built, so editing `SOUL.md` takes effect
//! on the next turn (a new digest, which the harness re-sends) without
//! rebuilding the session. Memory rides along as the index layer — the file's
//! first [`MEMORY_IN_PROMPT_LINES`] lines; details live in `memory/*.md` and
//! are fetched with the `memory_recall` tool.

use nia_bot::BotFiles;
use nia_proto::{Bot, Ticket};

/// How much of `MEMORY.md` reaches the prompt. The file stays the truth; this
/// is only the slice small enough to carry on every turn.
pub const MEMORY_IN_PROMPT_LINES: usize = 200;

/// The block appended to the chat's system instructions.
pub fn persona_block(bot: &Bot, files: &BotFiles) -> String {
    let soul = files.read_soul().unwrap_or_default();
    let soul = soul.trim();
    let memory = files.read_memory().unwrap_or_default();
    let lines = memory
        .iter()
        .take(MEMORY_IN_PROMPT_LINES)
        .map(|line| format!("- {}", line.text.trim()))
        .collect::<Vec<_>>();

    let mut out = String::new();
    out.push_str(&format!("<bot bot_id=\"{}\" folder=\"{}\">\n", bot.id, bot.folder));
    out.push_str(&format!(
        "你是「{}」的常驻主会话。下面这份人格与守则就是你自己 —— 它是 `SOUL.md` 的全文，\
         每次对话都会重新读一遍，所以你改了它，从下一轮开始生效。\n\n",
        bot.name
    ));
    if !soul.is_empty() {
        out.push_str(soul);
        out.push('\n');
    }
    if !lines.is_empty() {
        out.push_str("\n<bot_memory>\n");
        out.push_str("下面是你记下的事实（`MEMORY.md` 的索引层，最多 200 行）。细节在 `memory/<主题>.md` 里，\
                      用 `memory_recall` 取；新学到的东西用 `memory_remember` 记下来。\n");
        out.push_str(&lines.join("\n"));
        out.push('\n');
        out.push_str("</bot_memory>\n");
    }
    out.push_str(&format!(
        "\n<bot_tickets>\n你的文件夹在 `{}`；主会话的 cwd 是 `{}`，这是你唯一能写文件的地方。\
         人格与记忆的写入只走 `memory_*` 工具。有人对你说的话，凡是「要去做一件事」的，\
         都先用 `ticket_create` 开工单，再用 `ticket_list` / `ticket_get` 看进展，\
         不要在对话里直接动手做那些本该交给工单去做的事。\n</bot_tickets>",
        files.root().display(),
        files.home_dir().display()
    ));
    out.push_str("\n</bot>\n");
    out
}

/// A short line for logs and summaries: the soul's first non-heading line.
pub fn persona_summary(bot: &Bot, files: &BotFiles) -> String {
    let soul = files.read_soul().unwrap_or_default();
    soul.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.chars().take(120).collect())
        .unwrap_or_else(|| bot.name.clone())
}

/// The first turn's opening message — what a freshly made Bot is asked to do.
pub fn opening_message(bot: &Bot, files: &BotFiles) -> String {
    format!(
        "你是「{}」。我刚刚建好你，你的文件夹在 {}。\n\n\
         先说说你是谁、按什么守则做事，再说说你现在绑定了哪些项目、能接什么样的工单。\
         这一轮不用动任何文件。",
        bot.name,
        files.root().display()
    )
}

/// The worker's first message: everything needed to do this ticket and
/// nothing else. Workers do not read `SOUL.md` or `MEMORY.md` — a packet that
/// depended on the Bot's files would make two tickets for the same Bot behave
/// differently after one memory edit.
pub fn dispatch_packet(bot: &Bot, ticket: &Ticket, files: &BotFiles, cwd: &str) -> String {
    let mut out = String::new();
    out.push_str(&format!("[工单] {} · {}\n", ticket.id, ticket.title));
    out.push_str(&format!(
        "[项目] {} · 基分支 {} · 工作目录 `{}`\n",
        ticket.project.alias, ticket.project.base_branch, cwd
    ));
    if !ticket.brief.trim().is_empty() {
        out.push_str(&format!("[目标] {}\n", ticket.brief.trim()));
    }
    if !ticket.done_means.trim().is_empty() {
        out.push_str(&format!("[验收] {}\n", ticket.done_means.trim()));
    }
    if !ticket.project.instructions.trim().is_empty() {
        out.push_str(&format!("[项目说明] {}\n", ticket.project.instructions.trim()));
    }
    out.push_str(&format!(
        "[约束] 只改这个工作目录里的东西；不要动其它仓库、不要发布、不要改版本号。\
         拿不准的时候停下来问，不要猜。\n"
    ));
    out.push_str(&format!(
        "[回报] 结束时说清楚：做了什么、改了哪些文件、怎么验证的、还有什么没做完。\
         这一段会原样回传给「{}」的主会话。\n",
        bot.name
    ));
    out.push_str(&format!("\n[请求]\n{}\n", ticket.request.trim()));
    let _ = files;
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use nia_bot::MemoryLine;
    use nia_proto::{BotPolicy, HarnessId};

    fn bot_at(files: &BotFiles) -> Bot {
        let now = chrono::Utc::now();
        Bot {
            id: "bot_test".into(),
            name: "管家".into(),
            folder: "guan-jia".into(),
            harness: HarnessId::ClaudeCode,
            model: None,
            home_chat_id: Some("chat_1".into()),
            policy: BotPolicy::default(),
            projects: Vec::new(),
            paused: false,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn persona_carries_the_soul_and_the_memory_index() {
        let dir = tempfile::tempdir().expect("temp dir");
        let files = BotFiles::new(dir.path());
        files.create("管家").expect("create");
        files.write_soul("# 管家\n只做被要求的事。").expect("soul");
        files
            .remember(MemoryLine {
                at: "2026-12-09".into(),
                text: "用户的仓库在 ~/code/nia".into(),
                source: "owner".into(),
                topic: None,
            })
            .expect("remember");

        let block = persona_block(&bot_at(&files), &files);
        assert!(block.contains("只做被要求的事"), "{block}");
        assert!(block.contains("用户的仓库在 ~/code/nia"), "{block}");
        assert!(block.contains("bot_id=\"bot_test\""), "{block}");
        assert!(block.ends_with("</bot>\n"));
    }

    #[test]
    fn editing_the_soul_changes_the_block() {
        let dir = tempfile::tempdir().expect("temp dir");
        let files = BotFiles::new(dir.path());
        files.create("管家").expect("create");
        files.write_soul("第一版").expect("soul");
        let before = persona_block(&bot_at(&files), &files);
        files.write_soul("第二版").expect("soul");
        let after = persona_block(&bot_at(&files), &files);
        assert_ne!(before, after);
        assert!(after.contains("第二版"));
    }

    #[test]
    fn a_bot_without_a_soul_still_gets_a_block() {
        let dir = tempfile::tempdir().expect("temp dir");
        let files = BotFiles::new(dir.path());
        let block = persona_block(&bot_at(&files), &files);
        assert!(block.contains("你是「管家」"), "{block}");
        assert!(!block.contains("<bot_memory>"), "{block}");
    }
}
