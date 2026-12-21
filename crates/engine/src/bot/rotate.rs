//! Swapping a Bot's main chat for a fresh one ("换脑"), on the person's word.
//!
//! Nothing here runs on a timer: the context prompt in the main chat is the
//! trigger, and the engine only acts when `RotateBotHomeChat` arrives. The
//! swap keeps the Bot's folder, ledger and workers untouched: a new top-level
//! chat becomes the home chat, the old home chat is archived (still readable),
//! and the new chat's first message is a handover packet — SOUL.md, the first
//! 200 lines of MEMORY.md, the open tickets, and what happened.
//!
//! Workers are never touched: they are their own top-level chats, not children
//! of the main chat, and they report through `bot.home_chat_id`, which now
//! points at the new chat. If someone later replies in the archived old chat,
//! it revives as an ordinary archived chat (`doc_host::unarchive_on_send`);
//! `home_chat_id` stays on the new chat, so the old one never becomes the
//! Bot's main chat again.

use nia_bot::BotFiles;
use nia_proto::bot::{Bot, Ticket, TicketStatus};
use nia_proto::ChatConfig;

use crate::EngineError;
use crate::bot::BotDeps;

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
pub fn handover_packet(
    bot: &Bot,
    files: &BotFiles,
    previous_chat_id: &str,
    soul: &str,
    memory: &str,
    open: &[Ticket],
) -> String {
    let mut out = String::new();
    out.push_str("[换脑] 主会话交接\n");
    out.push_str(&format!(
        "这是「{}」换脑后的新主会话。上一段主会话 `{}` 的上下文快满，已经归档（可以回看，不再接单）。\
         下面是交接材料：SOUL.md 全文、MEMORY.md 前 {} 行、未结工单一句话清单。\n\n",
        bot.name,
        previous_chat_id,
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
        let config = match old_chat.as_ref().and_then(|chat| chat.config.clone()) {
            Some(config) => config,
            None => ChatConfig {
                harness: bot.harness,
                model: bot.model.clone(),
                reasoning: None,
                model_options: serde_json::Map::new(),
                sandbox: bot.policy.sandbox,
                access: bot.policy.access,
                plan: false,
            },
        };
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
        let packet = handover_packet(&bot, &files, &home, &soul, &memory, &open);
        deps.doc_host
            .queue_message_with_behavior(&new_id, &packet, Vec::new(), false)?;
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
            id: "tk-3".into(),
            bot_id: "bot_1".into(),
            number: 3,
            title: "修登录".into(),
            branch_slug: String::new(),
            brief: String::new(),
            done_means: String::new(),
            request: String::new(),
            status,
            need,
            project: ProjectBinding {
                space_id: "s".into(),
                alias: "nia".into(),
                base_branch: "main".into(),
                checkout: Default::default(),
                instructions: String::new(),
                max_concurrent: None,
            },
            worker_chat_id: None,
            worktree: None,
            attempt: 0,
            created_at: now,
            updated_at: now,
            closed_at: None,
            result: None,
            completion_policy: Default::default(),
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
        );
        assert!(packet.contains("[换脑]"), "{packet}");
        assert!(packet.contains("old-chat"), "{packet}");
        assert!(packet.contains("只做被要求的事"), "{packet}");
        assert!(packet.contains("fact 199"), "{packet}");
        assert!(!packet.contains("fact 200"), "only the first 200 lines");
        assert!(packet.contains("tk-3 · 修登录 · 等你 · 需要人回答：用哪个仓库？"), "{packet}");
        assert!(packet.contains("tk-3 · 修登录 · 进行中 · worker 正在处理"), "{packet}");
        assert!(packet.contains(&files.root().display().to_string()), "{packet}");
    }

    #[test]
    fn policy_threshold_defaults_to_eighty_and_round_trips() {
        let policy = nia_proto::BotPolicy::default();
        assert_eq!(policy.context_rotate_percent, 80);
        // Older payloads without the field still parse as the default.
        let parsed: nia_proto::BotPolicy = serde_json::from_value(serde_json::json!({
            "maxConcurrentTickets": 2,
            "maxOpenTickets": 4,
            "access": "full-access",
            "sandbox": "workspace-write"
        }))
        .unwrap();
        assert_eq!(parsed.context_rotate_percent, 80);
        let _ = (AccessMode::FullAccess, SandboxLevel::WorkspaceWrite);
    }
}
