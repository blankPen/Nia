//! Swapping a Bot's main chat for a fresh one ("换脑").
//!
//! A home chat is a bounded working window: once its history grows past the
//! auto-rotate budget (message count, transcript bytes / estimated tokens, or
//! the configured share of the model's context window) the engine rotates it
//! automatically after the current turn finishes. A person can still rotate
//! earlier via `RotateBotHomeChat`. The swap keeps the Bot's folder, ledger
//! and workers untouched: a new top-level chat becomes the home chat, the old
//! home chat is archived (still readable), and the new chat's first message is
//! a handover packet — SOUL.md, the first 200 lines of MEMORY.md, the open
//! tickets, a compressed digest of the old conversation, and why it rotated.
//!
//! Workers are never touched: they are their own top-level chats, not children
//! of the main chat, and they report through `bot.home_chat_id`, which now
//! points at the new chat. If someone later replies in the archived old chat,
//! it revives as an ordinary archived chat (`doc_host::unarchive_on_send`);
//! `home_chat_id` stays on the new chat, so the old one never becomes the
//! Bot's main chat again.

use nia_bot::BotFiles;
use nia_doc::{MessagePart, MessageRole, SessionMessageEntry};
use nia_proto::bot::{Bot, Ticket, TicketStatus};
use nia_proto::ContextUsage;

use crate::EngineError;
use crate::bot::BotDeps;

/// How many transcript entries may accumulate in a Bot's home chat before it
/// rotates. User + assistant + notice rows all count; 100 entries is roughly
/// 40–50 exchanges or a few dozen worker reports — a medium window that
/// keeps replies fast without rotating away a live conversation.
pub const AUTO_ROTATE_MAX_MESSAGES: usize = 100;

/// Transcript bytes allowed before rotation. Includes tool summaries stored
/// on the transcript, so it tracks real context pressure better than message
/// count alone. 96 KiB is roughly 32k tokens at the conservative 3 bytes per
/// token estimate below.
pub const AUTO_ROTATE_MAX_BYTES: usize = 96 * 1024;

/// Conservative fallback token estimate when a harness never reports
/// `ContextUsage`: Chinese text is ~1 token per character (3 UTF-8 bytes),
/// English ~4 characters (5 bytes) per token; 3 bytes/token leans safe.
pub const ESTIMATED_BYTES_PER_TOKEN: usize = 3;

/// Character budget for the compressed digest of the old conversation that
/// rides the handover packet.
pub const HANDOVER_DIGEST_CHARS: usize = 2400;

/// A bounded snapshot of a home chat's history.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HistoryStats {
    pub messages: usize,
    pub bytes: usize,
    pub estimated_tokens: usize,
    /// Last reported share of the model's context window, when available.
    pub context_percent: Option<u8>,
}

impl HistoryStats {
    pub fn from_entries(entries: &[SessionMessageEntry], usage: Option<ContextUsage>) -> Self {
        let bytes = entries
            .iter()
            .map(|entry| {
                entry
                    .parts
                    .iter()
                    .map(|part| part.byte_len())
                    .sum::<usize>()
            })
            .sum::<usize>();
        let estimated_tokens = bytes.div_ceil(ESTIMATED_BYTES_PER_TOKEN);
        let context_percent = usage
            .and_then(|usage| usage.fraction())
            .map(|fraction| (fraction * 100.0).round().clamp(0.0, 100.0) as u8);
        Self {
            messages: entries.len(),
            bytes,
            estimated_tokens,
            context_percent,
        }
    }
}

/// Decide whether a home chat has outgrown its configured bounds. Returns the
/// human-readable reason recorded in the handover packet.
pub fn rotation_reason(bot: &Bot, stats: &HistoryStats) -> Option<String> {
    let percent = bot.policy.context_rotate_percent.clamp(1, 100);
    if let Some(share) = stats.context_percent
        && share >= percent
    {
        return Some(format!(
            "上下文占用达到 {}%（阈值 {}%）",
            share, percent
        ));
    }
    if stats.messages >= AUTO_ROTATE_MAX_MESSAGES {
        return Some(format!(
            "历史消息 {} 条达到上限 {} 条",
            stats.messages, AUTO_ROTATE_MAX_MESSAGES
        ));
    }
    if stats.bytes >= AUTO_ROTATE_MAX_BYTES {
        return Some(format!(
            "历史约 {:.0} KB（估算 {} tokens）达到上限 {:.0} KB",
            stats.bytes as f64 / 1024.0,
            stats.estimated_tokens,
            AUTO_ROTATE_MAX_BYTES as f64 / 1024.0
        ));
    }
    None
}

/// Compress the old conversation into a bounded recent digest: newest turns
/// first into the budget, then restored to chronological order. Only text
/// parts count; tool traffic, reasoning and earlier handover packets are
/// omitted. Ticket ids mentioned along the way are listed so the new chat
/// knows what is still being discussed.
pub fn conversation_digest(entries: &[SessionMessageEntry], budget: usize) -> String {
    const PER_MESSAGE_CHARS: usize = 280;
    let mut picked: Vec<String> = Vec::new();
    let mut used = 0usize;
    let mut skipped = 0usize;
    for entry in entries.iter().rev() {
        let text: String = entry
            .parts
            .iter()
            .filter_map(|part| match part {
                MessagePart::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if flat.is_empty() {
            continue;
        }
        if flat.starts_with("[换脑]") {
            continue;
        }
        let label = if flat.starts_with("[工单回报]")
            || flat.starts_with("[工单等待]")
            || flat.starts_with("[工单失败]")
            || flat.starts_with("[Channel ")
        {
            "通知"
        } else {
            match entry.role {
                MessageRole::User => "用户",
                MessageRole::Assistant => "助手",
                MessageRole::System => "系统",
            }
        };
        let mut clipped: String = flat.chars().take(PER_MESSAGE_CHARS).collect();
        if flat.chars().count() > PER_MESSAGE_CHARS {
            clipped.push('…');
        }
        let line = format!("{label}：{clipped}");
        if used + line.chars().count() > budget {
            skipped += 1;
            continue;
        }
        used += line.chars().count() + 1;
        picked.push(line);
    }
    if picked.is_empty() {
        return String::new();
    }
    picked.reverse();
    let mut out = String::new();
    if skipped > 0 {
        out.push_str(&format!(
            "（更早的 {} 条消息已归档，可在旧主会话回看）\n",
            skipped
        ));
    }
    out.push_str(&picked.join("\n"));
    let tickets = ticket_ids_in(&out);
    if !tickets.is_empty() {
        out.push_str(&format!("\n涉及工单：{}", tickets.join("、")));
    }
    out
}

fn ticket_ids_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i + 3 < bytes.len() {
        let prefix = if bytes[i].eq_ignore_ascii_case(&b'n')
            && bytes[i + 1].eq_ignore_ascii_case(&b'i')
            && bytes[i + 2].eq_ignore_ascii_case(&b'a')
            && bytes[i + 3] == b'-'
            && bytes.get(i + 4).is_some_and(u8::is_ascii_digit)
        {
            Some((i + 4, "NIA-"))
        } else if bytes[i].eq_ignore_ascii_case(&b't')
            && bytes[i + 1].eq_ignore_ascii_case(&b'k')
            && bytes[i + 2] == b'-'
            && bytes[i + 3].is_ascii_digit()
        {
            Some((i + 3, "tk-"))
        } else {
            None
        };
        if let Some((digit_start, canonical)) = prefix {
            let mut j = digit_start;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let id = format!("{canonical}{}", &text[digit_start..j]);
            if !out.contains(&id) {
                out.push(id);
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

/// What `rotate_home_chat` did (or found already done).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rotated {
    /// The Bot's home chat after the call (the new one when rotated).
    pub chat_id: String,
    /// The home chat this call replaced (or tried to replace).
    pub previous_chat_id: String,
    /// Whether this call actually swapped the home chat.
    pub rotated: bool,
}

/// The first message of a fresh home chat.
///
/// `soul` is the whole `SOUL.md`; `memory` the raw first
/// `crate::bot::prompt::MEMORY_IN_PROMPT_LINES` lines of `MEMORY.md`; `tickets` the
/// Bot's unfinished tickets.
#[allow(clippy::too_many_arguments)]
pub fn handover_packet(
    bot: &Bot,
    files: &BotFiles,
    previous_chat_id: &str,
    soul: &str,
    memory: &str,
    open: &[Ticket],
    digest: &str,
    reason: Option<&str>,
) -> String {
    let mut out = String::new();
    out.push_str("[换脑] 主会话交接\n");
    out.push_str(&format!(
        "这是「{}」换脑后的新主会话。上一段主会话 `{}` 已归档（可以回看，不再接单）。\n",
        bot.name, previous_chat_id
    ));
    if let Some(reason) = reason {
        out.push_str(&format!("换脑原因：{reason}。\n"));
    }
    out.push_str(&format!(
        "下面是交接材料：SOUL.md 全文、MEMORY.md 前 {} 行、旧会话的压缩摘要、未结工单一句话清单。\n\n",
        crate::bot::prompt::MEMORY_IN_PROMPT_LINES
    ));
    out.push_str(&format!(
        "说明：你的文件夹仍是 `{}`，SOUL.md、MEMORY.md 与 memory/ 都没变；在跑的 worker 不受影响，\
         工单回报与新开的单都落在本会话；旧会话就算被回话复活，也不会再把主会话指回去。\n\n",
        files.root().display()
    ));

    out.push_str("## SOUL.md\n");
    let soul = soul.trim();
    if soul.is_empty() {
        out.push_str("（空）\n");
    } else {
        out.push_str(soul);
        out.push('\n');
    }

    out.push_str("\n## MEMORY.md（前 200 行）\n");
    if memory.trim().is_empty() {
        out.push_str("（空）\n");
    } else {
        out.push_str(memory.trim_end());
        out.push('\n');
    }

    out.push_str("\n## 近期脉络（旧会话压缩摘要）\n");
    if digest.trim().is_empty() {
        out.push_str("（旧会话没有可压缩的对话；完整记录可在旧主会话回看）\n");
    } else {
        out.push_str(digest.trim_end());
        out.push('\n');
    }

    out.push_str("\n## 未结工单\n");
    if open.is_empty() {
        out.push_str("（没有未结工单）\n");
    } else {
        for ticket in open {
            out.push_str(&format!("- {}\n", ticket_line(ticket)));
        }
    }
    out
}

/// One open ticket as one line: id, title, status, what a person has to do.
pub fn ticket_line(ticket: &Ticket) -> String {
    let mut line = format!(
        "{} · {} · {}",
        ticket.id,
        ticket.title.trim().replace('\n', " "),
        status_label(ticket.status)
    );
    if let Some(need) = &ticket.need {
        let kind = match need.kind {
            nia_proto::bot::NeedKind::Input => "需要人回答",
            nia_proto::bot::NeedKind::Approval => "需要人批准",
            nia_proto::bot::NeedKind::Review => "需要人检查",
            nia_proto::bot::NeedKind::Unblock => "需要人处理",
            nia_proto::bot::NeedKind::External => "等待外部系统",
        };
        let what = need
            .question
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .unwrap_or_else(|| need.note.trim());
        line.push_str(&format!(" · {kind}：{}", what.replace('\n', " ")));
    } else {
        match ticket.status {
            TicketStatus::Waiting => line.push_str(" · 需要人处理"),
            TicketStatus::Todo => line.push_str(" · 等待调度"),
            TicketStatus::Running => line.push_str(" · worker 正在处理"),
            TicketStatus::Done | TicketStatus::Cancelled => {}
        }
    }
    line
}

fn status_label(status: TicketStatus) -> &'static str {
    match status {
        TicketStatus::Todo => "待办",
        TicketStatus::Running => "进行中",
        TicketStatus::Waiting => "等你",
        TicketStatus::Done => "完成",
        TicketStatus::Cancelled => "取消",
    }
}

/// Swap a Bot's home chat for a fresh one.
///
/// `from_chat_id` is the chat the person clicked in. When it is no longer the
/// home chat the rotation already happened (a retry, or a stale button): the
/// call archives that stale chat if needed and returns the current home chat
/// with `rotated = false`, so retries are safe. Only an idle home chat is
/// rotated; a turn in flight is refused without touching anything.
pub fn rotate_home_chat(
    deps: &BotDeps,
    bot_id: &str,
    from_chat_id: Option<&str>,
) -> Result<Rotated, EngineError> {
    rotate_home_chat_with_reason(deps, bot_id, from_chat_id, None)
}

/// Rotate a home chat, recording why (automatic rotations pass a reason;
/// manual ones leave it out).
pub fn rotate_home_chat_with_reason(
    deps: &BotDeps,
    bot_id: &str,
    from_chat_id: Option<&str>,
    reason: Option<&str>,
) -> Result<Rotated, EngineError> {
    let store = deps.bot.store();
    let bot = store
        .bot(bot_id)?
        .ok_or_else(|| EngineError::Other(format!("no such bot: {bot_id}")))?;
    let home = bot
        .home_chat_id
        .clone()
        .ok_or_else(|| EngineError::Other(format!("bot {bot_id} has no main chat yet")))?;

    if let Some(from) = from_chat_id {
        if from != home {
            // A retry after the swap: finish archiving the old chat if a
            // previous attempt stopped between switching and archiving, but
            // never move the home chat back or create another chat.
            if let Ok(Some(chat)) = deps.workspace.chat(from) {
                if !chat.archived && chat.bot_id.as_deref() == Some(bot_id) {
                    deps.workspace.set_chat_archived(from, true)?;
                }
            }
            return Ok(Rotated {
                chat_id: home,
                previous_chat_id: from.to_string(),
                rotated: false,
            });
        }
    }

    if deps.sessions.turn_in_flight(&home) {
        return Err(EngineError::Other(
            "主会话正在运行，等这一轮结束再换脑".into(),
        ));
    }

    let old_chat = deps.workspace.chat(&home)?;
    let files = BotFiles::new(deps.bot.folder(&bot.folder));
    // Deterministic id: a retry after a crash halfway through lands on the
    // same chat instead of making a second one.
    let mut id_bytes = [0u8; 16];
    {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(format!("nia/bot-rotate/{bot_id}/{home}").as_bytes());
        id_bytes.copy_from_slice(&digest[..16]);
        id_bytes[6] = (id_bytes[6] & 0x0f) | 0x50;
        id_bytes[8] = (id_bytes[8] & 0x3f) | 0x80;
    }
    let new_id = uuid::Uuid::from_bytes(id_bytes).to_string();
    let existed = deps.workspace.chat(&new_id)?.is_some();

    if !existed {
        let config = old_chat
            .as_ref()
            .and_then(|chat| chat.config.clone())
            .unwrap_or_else(|| bot.home_config());
        let cwd = old_chat
            .as_ref()
            .and_then(|chat| chat.cwd.clone())
            .filter(|cwd| !cwd.trim().is_empty())
            .unwrap_or_else(|| files.root().to_string_lossy().to_string());
        deps.workspace.create_chat_hosted(
            &new_id,
            None,
            Some(&deps.doc_host.device_id()),
            None,
            Some(config),
            Some(cwd),
            None,
            None,
        )?;
        let title = old_chat
            .as_ref()
            .and_then(|chat| chat.title.clone())
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| bot.name.clone());
        deps.workspace.rename_chat(&new_id, &title)?;
        deps.workspace.set_chat_bot(&new_id, Some(&bot.id))?;
    }

    // Send the handover packet once: if the new chat already has any message
    // or queued message, this is a retry that got this far last time.
    let handle = deps.doc_host.open(&new_id)?;
    let already_has_content = !handle
        .doc()
        .read_entries()
        .map(|entries| entries.is_empty())
        .unwrap_or(true)
        || !handle
            .doc()
            .read_queue()
            .map(|queue| queue.is_empty())
            .unwrap_or(true);
    if !already_has_content {
        let soul = files.read_soul().unwrap_or_default();
        let memory = std::fs::read_to_string(files.memory_path()).unwrap_or_default();
        let memory: String = memory
            .lines()
            .take(crate::bot::prompt::MEMORY_IN_PROMPT_LINES)
            .collect::<Vec<_>>()
            .join("\n");
        let open: Vec<Ticket> = store
            .tickets(&bot.id, None)?
            .into_iter()
            .filter(|ticket| !ticket.status.is_closed())
            .collect();
        let old_entries = deps
            .doc_host
            .open(&home)
            .ok()
            .and_then(|handle| handle.doc().read_entries().ok())
            .unwrap_or_default();
        let digest = conversation_digest(&old_entries, HANDOVER_DIGEST_CHARS);
        let packet = handover_packet(
            &bot,
            &files,
            &home,
            &soul,
            &memory,
            &open,
            &digest,
            reason,
        );
        deps.doc_host
            .queue_bot_notice(&new_id, &packet)?;
    }

    // Switch ownership first, then archive the old chat: a crash between the
    // two leaves the old chat briefly unarchived, which the retry path above
    // finishes, and never leaves two live home chats.
    store.set_home_chat(&bot.id, &new_id)?;
    deps.workspace.set_chat_archived(&home, true)?;
    deps.bot.notify();

    Ok(Rotated {
        chat_id: new_id,
        previous_chat_id: home,
        rotated: true,
    })
}

/// Serializes automatic rotation checks so the turn-end hook and the
/// supervisor sweep never create the same new home chat concurrently.
static AUTO_ROTATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Check whether one Bot's home chat needs to rotate automatically, and do
/// it when it is safe: no turn in flight, no queued message about to run.
/// Returns `Ok(Some(_))` only when this call performed a rotation.
pub fn maybe_auto_rotate(deps: &BotDeps, bot_id: &str) -> Result<Option<Rotated>, EngineError> {
    let _guard = AUTO_ROTATE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let store = deps.bot.store();
    let Some(bot) = store.bot(bot_id)? else {
        return Ok(None);
    };
    let Some(home) = bot.home_chat_id.clone() else {
        return Ok(None);
    };
    let Ok(handle) = deps.doc_host.open(&home) else {
        return Ok(None);
    };
    let entries = handle
        .doc()
        .read_entries()
        .map_err(|error| EngineError::Other(error.to_string()))?;
    let stats = HistoryStats::from_entries(&entries, handle.doc().context_usage());
    let Some(reason) = rotation_reason(&bot, &stats) else {
        return Ok(None);
    };
    if deps.sessions.turn_in_flight(&home) {
        return Ok(None);
    }
    // Never swap while a queued message is waiting for this chat: it would
    // otherwise deliver into the archived old conversation.
    let queue_empty = handle
        .doc()
        .read_queue()
        .map(|queue| queue.is_empty())
        .unwrap_or(true);
    if !queue_empty {
        return Ok(None);
    }
    rotate_home_chat_with_reason(deps, bot_id, Some(&home), Some(&reason)).map(Some)
}

/// Durable safety net for automatic rotation: run from the Bot supervisor's
/// periodic reconciliation so a rotation missed by the turn-end hook still
/// happens once the home chat is idle.
pub async fn auto_rotate_due(deps: &BotDeps) {
    let Ok(bots) = deps.bot.store().bots() else {
        return;
    };
    for bot in bots {
        match maybe_auto_rotate(deps, &bot.id) {
            Ok(Some(rotated)) => tracing::info!(
                target: "nia::bot",
                bot = %bot.id,
                from = %rotated.previous_chat_id,
                to = %rotated.chat_id,
                "auto-rotated Bot main chat"
            ),
            Ok(None) => {}
            Err(error) => tracing::debug!(
                target: "nia::bot",
                bot = %bot.id,
                %error,
                "auto-rotate check skipped"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use nia_proto::bot::{Need, NeedKind, ProjectBinding};
    use nia_proto::{AccessMode, HarnessId, SandboxLevel};

    fn bot() -> Bot {
        let now = Utc::now();
        Bot {
            id: "bot_1".into(),
            name: "管家".into(),
            folder: "guan-jia".into(),
            harness: HarnessId::Codex,
            model: None,
            home_chat_id: Some("old".into()),
            policy: nia_proto::BotPolicy::default(),
            projects: Vec::new(),
            paused: false,
            avatar: None,
            device_id: None,
            created_at: now,
            updated_at: now,
        }
    }

    fn ticket(status: TicketStatus, need: Option<Need>) -> Ticket {
        let now = Utc::now();
        Ticket {
            id: "NIA-3".into(),
            bot_id: "bot_1".into(),
            number: 3,
            title: "修登录".into(),
            branch_slug: String::new(),
            brief: String::new(),
            done_means: String::new(),
            request: String::new(),
            status,
            control_stage: match status {
                TicketStatus::Todo => nia_proto::bot::ControlStage::Queued,
                TicketStatus::Running | TicketStatus::Waiting => nia_proto::bot::ControlStage::Open,
                TicketStatus::Done | TicketStatus::Cancelled => nia_proto::bot::ControlStage::Closed,
            },
            last_seq: 0,
            result_revision: 0,
            paused: false,
            review_pending: false,
            need,
            project: ProjectBinding {
                space_id: "s".into(),
                alias: "nia".into(),
                base_branch: "main".into(),
                checkout: Default::default(),
                instructions: String::new(),
            },
            worker_chat_id: None,
            worktree: None,
            attempt: 0,
            created_at: now,
            updated_at: now,
            closed_at: None,
            result: None,
            completion_policy: Default::default(),
            archived: false,
        }
    }

    #[test]
    fn packet_carries_soul_memory_and_open_tickets() {
        let dir = tempfile::tempdir().unwrap();
        let files = BotFiles::new(dir.path());
        files.create("管家").unwrap();
        let mut memory = String::new();
        for n in 0..250 {
            memory.push_str(&format!("- 2026-12-17 fact {n}\n"));
        }
        let memory_head: String = memory.lines().take(200).collect::<Vec<_>>().join("\n");
        let open = vec![
            ticket(
                TicketStatus::Waiting,
                Some(Need {
                    kind: NeedKind::Input,
                    source: nia_proto::bot::NeedSource::Session,
                    note: "等确认".into(),
                    question: Some("用哪个仓库？".into()),
                    options: vec![],
                    responsible: "owner".into(),
                    wake_condition: "收到仓库选择后继续".into(),
                    expires_at: None,
                }),
            ),
            ticket(TicketStatus::Running, None),
        ];
        let packet = handover_packet(
            &bot(),
            &files,
            "old-chat",
            "# 管家\n只做被要求的事。",
            &memory_head,
            &open,
            "用户：帮我看一下 NIA-9\n助手：已经交给 worker。",
            Some("历史消息 100 条达到上限 100 条"),
        );
        assert!(packet.contains("[换脑]"), "{packet}");
        assert!(packet.contains("old-chat"), "{packet}");
        assert!(packet.contains("换脑原因：历史消息 100 条达到上限 100 条"), "{packet}");
        assert!(packet.contains("近期脉络（旧会话压缩摘要）"), "{packet}");
        assert!(packet.contains("帮我看一下 NIA-9"), "{packet}");
        assert!(packet.contains("只做被要求的事"), "{packet}");
        assert!(packet.contains("fact 199"), "{packet}");
        assert!(!packet.contains("fact 200"), "only the first 200 lines");
        assert!(packet.contains("NIA-3 · 修登录 · 等你 · 需要人回答：用哪个仓库？"), "{packet}");
        assert!(packet.contains("NIA-3 · 修登录 · 进行中 · worker 正在处理"), "{packet}");
        assert!(packet.contains(&files.root().display().to_string()), "{packet}");
    }

    #[test]
    fn policy_threshold_defaults_to_eighty_and_round_trips() {
        let policy = nia_proto::BotPolicy::default();
        assert_eq!(policy.context_rotate_percent, 80);
        // Older payloads without the field still parse as the default.
        let parsed: nia_proto::BotPolicy = serde_json::from_value(serde_json::json!({
            "maxConcurrentTickets": 2,
            "access": "full-access",
            "sandbox": "workspace-write"
        }))
        .unwrap();
        assert_eq!(parsed.context_rotate_percent, 80);
        let _ = (AccessMode::FullAccess, SandboxLevel::WorkspaceWrite);
    }

    fn entry(role: MessageRole, text: &str) -> SessionMessageEntry {
        SessionMessageEntry {
            id: format!("m-{}", text.len()),
            role,
            parts: vec![MessagePart::Text {
                id: "p".into(),
                text: text.into(),
            }],
            created_at: 0,
            device_id: "d".into(),
            status: None,
            continuation_of: None,
            duration_ms: None,
        }
    }

    #[test]
    fn digest_keeps_recent_turns_within_budget_and_lists_tickets() {
        let entries = vec![
            entry(MessageRole::User, "最早的问题"),
            entry(MessageRole::Assistant, "很久以前的回答"),
            entry(MessageRole::User, "[换脑] 主会话交接 旧材料"),
            entry(MessageRole::User, "帮我盯一下 NIA-12"),
            entry(MessageRole::Assistant, "已交给 worker，NIA-12 在跑。"),
        ];
        let digest = conversation_digest(&entries, 45);
        assert!(digest.contains("用户：帮我盯一下 NIA-12"), "{digest}");
        assert!(digest.contains("助手：已交给 worker"), "{digest}");
        assert!(!digest.contains("旧材料"), "handover packets are not digested: {digest}");
        assert!(!digest.contains("最早的问题"), "over budget: {digest}");
        assert!(digest.contains("更早的 2 条消息已归档"), "{digest}");
        assert!(digest.contains("涉及工单：NIA-12"), "{digest}");
        // Newest line comes after older ones.
        assert!(digest.find("帮我盯一下").unwrap() < digest.find("已交给 worker").unwrap());
        // Empty history yields nothing to append.
        assert!(conversation_digest(&[], 100).is_empty());
    }

    #[test]
    fn rotation_reason_covers_context_messages_and_bytes() {
        let mut bot = bot();
        bot.policy.context_rotate_percent = 80;
        let empty = HistoryStats::default();
        assert_eq!(rotation_reason(&bot, &empty), None);

        let from_context = HistoryStats {
            messages: 2,
            bytes: 10,
            estimated_tokens: 4,
            context_percent: Some(82),
        };
        assert!(rotation_reason(&bot, &from_context)
            .unwrap()
            .contains("上下文占用达到 82%"));

        let from_messages = HistoryStats {
            messages: AUTO_ROTATE_MAX_MESSAGES,
            bytes: 10,
            estimated_tokens: 4,
            context_percent: Some(10),
        };
        assert!(rotation_reason(&bot, &from_messages)
            .unwrap()
            .contains("达到上限 100 条"));

        let from_bytes = HistoryStats {
            messages: 3,
            bytes: AUTO_ROTATE_MAX_BYTES,
            estimated_tokens: AUTO_ROTATE_MAX_BYTES / ESTIMATED_BYTES_PER_TOKEN,
            context_percent: None,
        };
        assert!(rotation_reason(&bot, &from_bytes)
            .unwrap()
            .contains("达到上限 96 KB"));
    }

    #[test]
    fn history_stats_count_all_parts_and_estimate_tokens() {
        let entries = vec![
            entry(MessageRole::User, "你好"),
            entry(MessageRole::Assistant, "世界"),
        ];
        let stats = HistoryStats::from_entries(
            &entries,
            Some(ContextUsage {
                tokens: Some(500),
                window: Some(1000),
            }),
        );
        assert_eq!(stats.messages, 2);
        assert_eq!(stats.bytes, "你好".len() + "世界".len());
        assert_eq!(stats.estimated_tokens, stats.bytes.div_ceil(3));
        assert_eq!(stats.context_percent, Some(50));
    }
}
