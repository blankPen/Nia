//! Trusted ingress and plan operations shared by native and MCP front desks.

use nia_bot::intake::{Incoming, Item, Origin, Proposal, Request, words_fingerprint};
use nia_proto::Bot;
use nia_proto::bot::{CheckoutMode, OutcomeAutomation, OutcomeGrant, Ticket};

use super::BotDeps;

pub(crate) fn feishu_incoming(
    deps: &BotDeps,
    bot: &Bot,
    event: &nia_bot::InboundEvent,
    chat_id: &str,
    message_id: &str,
    worker: Option<nia_bot::intake::WorkerTarget>,
) -> Incoming {
    let projects = if worker.is_none() { scope(bot, deps.bot.store(), &deps.workspace) } else { Vec::new() };
    Incoming {
        bot_id: bot.id.clone(),
        chat_id: chat_id.to_owned(),
        message_id: message_id.to_owned(),
        origin: Origin::Feishu(Box::new(event.clone())),
        text_fingerprint: words_fingerprint(&event.text),
        text: event.text.clone(),
        attachments: event.attachments.iter().map(|attachment| attachment.id.clone()).collect(),
        grant_revisions: grant_revisions(deps.bot.store(), bot, &projects),
        projects,
        worker,
    }
}

fn failed(error: impl std::fmt::Display) -> String {
    format!("bot intake: {error}")
}

pub(crate) fn scope(
    bot: &Bot,
    store: &nia_bot::BotStore,
    workspace: &crate::WorkspaceHost,
) -> Vec<nia_bot::ProjectBinding> {
    let (Ok(spaces), Ok(excluded)) = (workspace.read_spaces(), store.project_exclusions(&bot.id)) else {
        return Vec::new();
    };
    let local: Vec<_> = spaces.into_iter().filter(|space| space.device_id == workspace.device_id()).collect();
    super::frontdesk::project_pool(bot, &local, workspace.device_id(), &excluded.into_iter().collect())
}

pub(crate) fn active_grant(
    store: &nia_bot::BotStore,
    bot: &Bot,
    project: &nia_bot::ProjectBinding,
) -> Option<OutcomeGrant> {
    store.outcome_grant(&bot.id, &project.space_id).ok().flatten().filter(|grant| {
        grant.base_branch == project.base_branch
            && grant.mode != OutcomeAutomation::Observe
            && grant.expires_at.is_some_and(|until| until > chrono::Utc::now())
            && project.checkout == CheckoutMode::Worktree
    })
}

pub(crate) fn grant_revisions(
    store: &nia_bot::BotStore,
    bot: &Bot,
    projects: &[nia_bot::ProjectBinding],
) -> std::collections::BTreeMap<String, u64> {
    projects.iter().filter_map(|project| {
        active_grant(store, bot, project).map(|grant| (project.space_id.clone(), grant.revision))
    }).collect()
}

pub(crate) fn desktop_incoming(
    bot: &Bot,
    store: &nia_bot::BotStore,
    workspace: &crate::WorkspaceHost,
    chat_id: &str,
    message_id: &str,
    words: &str,
    attachments: &[String],
) -> Incoming {
    let projects = scope(bot, store, workspace);
    Incoming {
        bot_id: bot.id.clone(),
        chat_id: chat_id.to_owned(),
        message_id: message_id.to_owned(),
        origin: Origin::Desktop { device_id: workspace.device_id().to_owned() },
        text_fingerprint: words_fingerprint(words),
        text: words.to_owned(),
        attachments: attachments.to_vec(),
        grant_revisions: grant_revisions(store, bot, &projects),
        projects,
        worker: None,
    }
}

pub(crate) fn validate_access(
    deps: &BotDeps, bot: &Bot, request: &Request, project_id: &str,
) -> Result<(), String> {
    let captured = request.incoming.projects.iter().find(|project| project.space_id == project_id)
        .ok_or_else(|| "project is outside the request's scope".to_string())?;
    let current = scope(bot, deps.bot.store(), &deps.workspace);
    if !current.contains(captured) {
        return Err("project binding changed after receipt".into());
    }
    if let Origin::Feishu(event) = &request.incoming.origin {
        let binding = deps.bot.store().channel_binding(&event.binding_id).map_err(failed)?
            .ok_or_else(|| "channel binding was removed".to_string())?;
        if !super::channel::principal_allowed(&binding, event)
            || !super::channel::binding_scopes_project(&binding, captured)
            || binding.bot_id != bot.id
            || !deps.bot.store().admits_inbound_event(event).map_err(failed)?
        {
            return Err("channel principal or project scope is no longer allowed".into());
        }
    }
    Ok(())
}

fn current_request(
    deps: &BotDeps, bot: &Bot, chat_id: &str, message_id: &str,
) -> Result<Request, String> {
    deps.bot.store().request_for_message(chat_id, message_id).map_err(failed)?
        .filter(|request| {
            request.authorizes(&bot.id, chat_id, message_id) && request.handed_off && request.error.is_none()
        })
        .ok_or_else(|| "本轮用户消息没有可靠的接收记录，不能据此新建工单。不要重复调用工具；请用户重新发送明确的任务原话。".to_string())
}

fn original(deps: &BotDeps, request: &Request) -> Result<(String, String), String> {
    let (document_text, words) = deps.doc_host.bot_request_original(request).map_err(failed)?;
    if request.incoming.text_fingerprint != words_fingerprint(&words) {
        return Err("本轮消息与接收记录不一致，请重新发送后再规划。".into());
    }
    Ok((document_text, words))
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RequestView {
    pub request_id: String,
    pub plan_rev: u32,
    pub projects: Vec<String>,
    pub items: Vec<Item>,
}

pub(crate) fn get(
    deps: &BotDeps, bot: &Bot, chat_id: &str, message_id: &str,
) -> Result<RequestView, String> {
    let request = current_request(deps, bot, chat_id, message_id)?;
    let items = deps.bot.store().request_plan(&request.id).map_err(failed)?;
    Ok(RequestView {
        request_id: request.id,
        plan_rev: request.plan_rev,
        projects: request.incoming.projects.iter().map(|project| project.space_id.clone()).collect(),
        items,
    })
}

pub(crate) fn plan(
    deps: &BotDeps, bot: &Bot, chat_id: &str, message_id: &str, request_id: &str,
    proposals: &[Proposal],
) -> Result<RequestView, String> {
    let request = current_request(deps, bot, chat_id, message_id)?;
    require_current_id(&request, request_id)?;
    if request.plan_rev == 0 {
        let (_, words) = original(deps, &request)?;
        for proposal in proposals {
            let project = nia_bot::intake::resolve_project(&request.incoming.projects, &proposal.project)
                .ok_or_else(|| "project is outside the request's scope".to_string())?;
            validate_access(deps, bot, &request, &project.space_id)?;
        }
        deps.bot.store().submit_request_plan(&request.id, &words, proposals).map_err(failed)?;
    }
    get(deps, bot, chat_id, message_id)
}

fn require_current_id(request: &Request, id: &str) -> Result<(), String> {
    if request.id != id {
        return Err("request id does not match the current turn".into());
    }
    Ok(())
}

pub(crate) fn materialize(
    deps: &BotDeps, bot: &Bot, chat_id: &str, message_id: &str, request_id: &str, item_id: &str,
) -> Result<(Ticket, bool), String> {
    let request = current_request(deps, bot, chat_id, message_id)?;
    require_current_id(&request, request_id)?;
    let item = deps.bot.store().request_plan(&request.id).map_err(failed)?
        .into_iter().find(|item| item.item_id == item_id)
        .ok_or_else(|| "item is not in the current request".to_string())?;
    if let Some(ticket_id) = item.ticket_id {
        return deps.bot.store().ticket(&ticket_id).map_err(failed)?
            .map(|ticket| (ticket, true)).ok_or_else(|| "the item's ticket was removed".to_string());
    }
    validate_access(deps, bot, &request, &item.proposal.project)?;
    let (document_text, _) = original(deps, &request)?;
    let (ticket, reused) = deps.bot.store().materialize_request_item(&request.id, item_id, &document_text)
        .map_err(failed)?;
    crate::activity::info("bot", "ticket.materialized", "BOT 已将请求落实为工单")
        .trace(deps.doc_host.activity_turn_trace(chat_id, message_id))
        .bot(&bot.id)
        .chat(chat_id)
        .ticket(&ticket.id)
        .ok(true)
        .data(serde_json::json!({"requestId": request.id, "itemId": item_id, "reused": reused}))
        .emit();
    if !reused {
        deps.bot.notify();
        if !bot.paused {
            let deps = deps.clone();
            tokio::spawn(async move { super::scheduler::dispatch_queued(&deps).await });
        }
    }
    Ok((ticket, reused))
}

pub fn resume_pending_channel(deps: &BotDeps) {
    let deps = deps.clone();
    tokio::spawn(async move {
        let Ok(pending) = deps.bot.store().pending_channel_requests() else {
            return;
        };
        for request in pending {
            if let Origin::Feishu(event) = request.incoming.origin
                && let Err(error) = super::channel::route_inbound(&deps, &event).await
            {
                tracing::debug!(target: "nia::bot", %error, "pending Feishu intake resume failed");
            }
        }
    });
}

pub(crate) async fn resume_desktop_request(
    deps: &BotDeps,
    request: &Request,
) -> Result<(), String> {
    deps.doc_host
        .recover_desktop_handoff(deps.bot.store(), request)
        .await
        .map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nia_doc::{MessagePart, MessageRole, MessageStatus, SessionMessageEntry};
    use serde_json::{Value, json};

    #[tokio::test]
    async fn desktop_handoff_recovers_only_messages_present_in_the_document() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(dir.path()).unwrap(),
            std::sync::Arc::new(crate::default_registry()),
            crate::HarnessId::Mock,
            None,
        ).unwrap();
        let rpc = nia_rpc::memory_client(core.rpc_service());
        let created: Value = rpc.call("CreateBot", json!({"name":"Desk","soul":"Help.","harness":"mock"}))
            .await.unwrap();
        let store = core.bot.store();
        let bot = store.bot(created["id"].as_str().unwrap()).unwrap().unwrap();
        let chat = bot.home_chat_id.as_deref().unwrap();
        let pending = |message_id, words| {
            let incoming = desktop_incoming(&bot, store, &core.workspace, chat, message_id, words, &[]);
            store.accept_request(&incoming).unwrap()
        };
        let delivered = pending("recovery-documented", "原来那条");
        let missing = pending("recovery-not-persisted", "还没发送");
        let handle = core.doc_host.open(chat).unwrap();
        handle.doc().push_message(&SessionMessageEntry {
            id: delivered.incoming.message_id.clone(),
            role: MessageRole::User,
            parts: vec![MessagePart::Text { id: "text".into(), text: delivered.incoming.text.clone() }],
            created_at: chrono::Utc::now().timestamp_millis(),
            device_id: core.workspace.device_id().to_owned(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
        }).unwrap();

        core.doc_host.recover_desktop_handoff(store, &delivered).await.unwrap();
        core.doc_host.recover_desktop_handoff(store, &delivered).await.unwrap();
        core.doc_host.recover_desktop_handoff(store, &missing).await.unwrap();
        assert_eq!(store.pending_desktop_requests().unwrap(), vec![missing.clone()]);
        assert_eq!(handle.doc().read_entries_shared().unwrap().iter()
            .filter(|entry| entry.id == delivered.incoming.message_id).count(), 1);
        assert!(!handle.doc().read_queue().unwrap().iter().any(|row| row.id == missing.incoming.message_id));
        core.shutdown().await;
    }
}
