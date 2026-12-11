//! Turning a ticket into a worker: worktree, session, dispatch packet.
//!
//! The worker is an ordinary top-level chat on the project's device — same
//! harness, same permissions, same approval flow as any chat the person
//! starts. What makes it a worker is only that the ticket remembers its chat
//! id and that its first message is the packet below.

use std::path::Path;

use nia_bot::BotFiles;
use nia_proto::bot::{CheckoutMode, TicketStatus, WorktreeRef};
use nia_proto::{ChatConfig, Ticket};

use crate::EngineError;
use crate::bot::BotDeps;
use crate::repos::BranchName;

/// Dispatch one ticket: create its worktree and worker chat, record both on
/// the ticket, then send the packet that starts the turn.
///
/// Failure is deliberate about what it leaves behind: a worktree made before
/// a failed chat creation is recorded on the ticket anyway, so the cleanup
/// prompt can find it; the ticket goes back to `todo` with `attempt + 1`.
pub async fn dispatch_ticket(deps: &BotDeps, ticket_id: &str) -> Result<Ticket, EngineError> {
    let store = deps.bot.store();
    let ticket = store
        .ticket(ticket_id)?
        .ok_or_else(|| EngineError::Other(format!("no such ticket: {ticket_id}")))?;
    let bot = store
        .bot(&ticket.bot_id)?
        .ok_or_else(|| EngineError::Other(format!("no such bot: {}", ticket.bot_id)))?;
    let space = deps
        .workspace
        .space(&ticket.project.space_id)?
        .ok_or_else(|| EngineError::Other(format!("no such space: {}", ticket.project.space_id)))?;

    // Worktree mode isolates the ticket from every other one; shared mode runs
    // in the project folder itself (and the scheduler keeps it alone there).
    let (path, branch, worktree) = match ticket.project.checkout {
        CheckoutMode::Worktree => {
            let name = BranchName {
                namespace: "nia".to_string(),
                slug: worker_slug(&ticket),
            };
            let made = deps
                .repos
                .create_worktree_named(Path::new(&space.path), &ticket.project.base_branch, &name)
                .await?;
            let worktree = WorktreeRef {
                path: made.path.clone(),
                branch: made.branch.clone(),
            };
            (made.path, made.branch, Some(worktree))
        }
        CheckoutMode::Shared => (
            space.path.clone(),
            ticket.project.base_branch.clone(),
            None,
        ),
    };

    let config = ChatConfig {
        harness: bot.harness,
        model: bot.model.clone(),
        reasoning: None,
        model_options: serde_json::Map::new(),
        sandbox: bot.policy.sandbox,
        access: bot.policy.access,
        plan: false,
    };
    let chat_id = uuid::Uuid::new_v4().to_string();
    deps.workspace.create_chat_hosted(
        &chat_id,
        Some(&space.id),
        None,
        None,
        Some(config),
        Some(path.clone()),
        None,
        None,
    )?;
    let _ = deps
        .workspace
        .rename_chat(&chat_id, &format!("{} · {}", ticket.id, ticket.title));
    let _ = deps.workspace.set_chat_branch(&chat_id, &branch);

    store.set_ticket_dispatch(ticket_id, &chat_id, worktree.as_ref(), ticket.attempt)?;
    let files = BotFiles::new(deps.bot.folder(&bot.folder));
    let packet = crate::bot::prompt::dispatch_packet(&bot, &ticket, &files, &path);
    // Queued before the status moves: a packet that never lands is a ticket
    // back in `todo`, not one that looks running with an empty chat.
    if let Err(error) = deps
        .doc_host
        .queue_message_with_behavior(&chat_id, &packet, Vec::new(), false)
    {
        let _ = deps
            .workspace
            .delete_chat(&chat_id);
        return Err(error);
    }
    let ticket = store.set_ticket_status(ticket_id, TicketStatus::Running, None, "bot")?;
    crate::bot::watcher::spawn(deps.clone(), ticket_id.to_string(), chat_id.clone());
    store.append_event(&nia_proto::bot::TicketEvent {
        id: 0,
        ticket_id: ticket_id.to_string(),
        at: chrono::Utc::now(),
        kind: "dispatched".into(),
        actor: "bot".into(),
        data: serde_json::json!({
            "chatId": chat_id,
            "worktree": worktree.as_ref().map(|w| w.path.clone()),
            "branch": branch,
        }),
    })?;
    deps.bot.notify();
    Ok(ticket)
}

/// The branch leaf for a ticket: `tk-12-login-timeout`.
fn worker_slug(ticket: &Ticket) -> String {
    let title = nia_bot::title_slug(&ticket.title);
    let title = title.trim_matches('-');
    if title.is_empty() {
        format!("tk-{}", ticket.number)
    } else {
        let short = title.chars().take(32).collect::<String>();
        format!("tk-{}-{}", ticket.number, short.trim_end_matches('-'))
    }
}

/// Put a ticket back in the queue after its dispatch failed: one more
/// attempt, or a question for the person once the attempts run out.
pub fn note_failure(deps: &BotDeps, ticket_id: &str, error: &str) -> Result<(), EngineError> {
    let store = deps.bot.store();
    let Some(ticket) = store.ticket(ticket_id)? else {
        return Ok(());
    };
    let attempt = ticket.attempt.saturating_add(1);
    store.set_ticket_dispatch(ticket_id, "", ticket.worktree.as_ref(), attempt)?;
    let status = nia_bot::state::after_failure(attempt);
    // Out of attempts: the ticket stops retrying and waits on a person. It
    // needs a note — a waiting ticket without one is invisible, because the
    // inbox only lists the ones that carry a need.
    if status == TicketStatus::Waiting {
        let need = nia_bot::state::unblock_need(attempt, error);
        store.set_ticket_status(ticket_id, TicketStatus::Waiting, Some(need), "auto")?;
    } else {
        store.set_ticket_status(ticket_id, status, None, "auto")?;
    }
    store.append_event(&nia_proto::bot::TicketEvent {
        id: 0,
        ticket_id: ticket_id.to_string(),
        at: chrono::Utc::now(),
        kind: "note".into(),
        actor: "auto".into(),
        data: serde_json::json!({ "dispatchFailed": error, "attempt": attempt }),
    })?;
    deps.bot.notify();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket(number: u32, title: &str) -> Ticket {
        Ticket {
            id: nia_bot::ticket_id(number),
            bot_id: "bot_1".into(),
            number,
            title: title.into(),
            brief: String::new(),
            done_means: String::new(),
            request: String::new(),
            status: TicketStatus::Todo,
            need: None,
            project: nia_proto::bot::ProjectBinding {
                space_id: "space_1".into(),
                alias: "nia".into(),
                base_branch: "main".into(),
                checkout: CheckoutMode::Worktree,
                instructions: String::new(),
                max_concurrent: None,
            },
            worker_chat_id: None,
            worktree: None,
            attempt: 0,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            closed_at: None,
        }
    }

    #[test]
    fn worker_slug_names_the_ticket_and_its_branch_is_readable() {
        assert_eq!(worker_slug(&ticket(12, "Login timeout")), "tk-12-login-timeout");
        assert_eq!(worker_slug(&ticket(3, "改登录超时")), "tk-3-gai-deng-lu-chao-shi");
        assert_eq!(worker_slug(&ticket(4, "!!!")), "tk-4");
    }
}
