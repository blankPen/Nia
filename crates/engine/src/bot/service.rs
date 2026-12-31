//! Bot 的业务操作层：原生前台工具、RPC 与 MCP 共用同一套 Issue/记忆/项目逻辑。
//!
//! 这里不碰 JSON 线与回执文案；调用方（NativeToolbox、RPC handler）负责把
//! 结果/错误包装成各自的协议格式。授权与「原话校验」集中在这里，避免不同
//! 入口出现两套规则。

use nia_bot::{Bot, MemoryKind, NewTicket, ProjectBinding, Ticket, TicketEvent, TicketStatus};
use nia_doc::SessionCommandPayload;
use nia_proto::bot::{
    Need, NeedKind, ProjectBinding as ProtoProjectBinding, TicketCompletionPolicy, TicketResult,
};
use nia_proto::{UserInputAnswer, UserInputQuestion};
use serde::{Deserialize, Serialize};

use super::BotDeps;
use super::frontdesk::project_pool;
use super::memory::{
    self, MemoryEntryView, RememberParams, RememberResult,
};

const UNAUTHORIZED: &str = "本轮没有用户原话授权，不能执行这个操作。你只能根据 Issue 事实向用户汇报。";

/// 谁在调用：本机主人（RPC/桌面端）或 Bot 主会话（带本轮用户原话）。
#[derive(Debug, Clone, Default)]
pub struct ServiceActor {
    pub authorized: bool,
    pub source: String,
    pub message_id: String,
    pub user_text: String,
}

impl ServiceActor {
    /// 本机主人经 RPC/桌面端手动操作：不需要引用原话。
    pub fn owner() -> Self {
        Self {
            authorized: true,
            source: "owner".into(),
            message_id: String::new(),
            user_text: String::new(),
        }
    }

    /// Bot 主会话里的操作：必须带本轮用户原话授权。
    pub fn bot(
        source: impl Into<String>,
        message_id: impl Into<String>,
        user_text: impl Into<String>,
    ) -> Self {
        Self {
            authorized: true,
            source: source.into(),
            message_id: message_id.into(),
            user_text: user_text.into(),
        }
    }

    pub fn require_authorized(&self) -> Result<(), String> {
        if !self.authorized {
            return Err(UNAUTHORIZED.into());
        }
        Ok(())
    }

    fn verified_quote(&self, quote: Option<&str>) -> Result<(), String> {
        self.require_authorized()?;
        if self.source == "owner" && self.user_text.trim().is_empty() {
            return Ok(());
        }
        let quote = quote.ok_or_else(|| "request 必须逐字引用本轮用户原话。".to_string())?;
        nia_frontdesk::verify_quote(&self.user_text, quote)
    }

    fn is_owner(&self) -> bool {
        self.source == "owner" && self.user_text.trim().is_empty()
    }

    /// 本轮是否带着用户原话：owner 和 notice/自动通知轮次都没有。
    fn has_user_words(&self) -> bool {
        self.authorized && !self.is_owner() && !self.user_text.trim().is_empty()
    }
}

#[derive(Debug, Clone, Default)]
pub struct CreateTicketParams {
    pub title: String,
    /// 交给 worker 的请求文本：Bot 理解并转述的需求，或用户原话。
    /// 主会话路径缺省时由引擎补上本轮用户原话。
    pub request: String,
    /// 可选定位线索（本轮原话引用或 Bot 的转述），用于去重键；不再逐字校验。
    pub quote: Option<String>,
    pub branch_slug: String,
    pub brief: String,
    pub done_means: String,
    /// 项目别名或 spaceId；`project` 已给出时可省略。
    pub project_wanted: Option<String>,
    pub project: Option<ProtoProjectBinding>,
    pub completion_policy: TicketCompletionPolicy,
    pub requester: String,
    pub event_id: Option<String>,
    /// 本轮接收记录（bot_requests.id），只用于给新工单留可追溯凭据。
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TicketReceipt {
    pub ticket: Ticket,
    pub reused: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SteerReceipt {
    pub ticket: Ticket,
    pub chat_id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnswerReceipt {
    pub ticket: Ticket,
    pub chat_id: String,
    pub request_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySearchRow {
    pub id: String,
    pub text: String,
    pub at: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    pub kind: String,
    pub scope: String,
    pub matched: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reason: Option<String>,
}

/// Bot 现在可用哪些项目（绑定 + 本机 Spaces）。
pub fn projects(deps: &BotDeps, bot: &Bot) -> Vec<ProjectBinding> {
    let ws = deps.workspace.clone();
    let excluded: std::collections::HashSet<String> = deps
        .bot
        .store()
        .project_exclusions(&bot.id)
        .unwrap_or_default()
        .into_iter()
        .collect();
    match ws.read_spaces() {
        Ok(spaces) => project_pool(bot, &spaces, ws.device_id(), &excluded),
        Err(_) => bot
            .projects
            .iter()
            .filter(|project| !excluded.contains(&project.space_id))
            .cloned()
            .collect(),
    }
}

pub fn pick_project(pool: &[ProjectBinding], wanted: &str) -> Result<ProjectBinding, String> {
    pool.iter()
        .find(|candidate| candidate.space_id == wanted || candidate.alias.eq_ignore_ascii_case(wanted))
        .cloned()
        .ok_or_else(|| {
            let names: Vec<String> = pool
                .iter()
                .map(|candidate| format!("{} / {}", candidate.alias, candidate.space_id))
                .collect();
            format!("找不到项目「{wanted}」。可用项目：{}", names.join("、"))
        })
}

pub fn ticket_of(deps: &BotDeps, bot: &Bot, ticket_id: &str) -> Result<Ticket, String> {
    let store = deps.bot.store();
    let ticket = store
        .ticket(ticket_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("no such ticket: {ticket_id}"))?;
    if ticket.bot_id != bot.id {
        return Err("这个 Issue 不属于当前 Bot".into());
    }
    Ok(ticket)
}

/// A ticket opened from a Feishu message (Channel session or topic) binds
/// that topic to its worker so later topic messages reach the worker chat
/// directly and reports answer in the same topic. Other turns have no
/// `channel_turns` row and bind nothing.
fn bind_channel_topic(
    store: &nia_bot::BotStore,
    bot_id: &str,
    actor: &ServiceActor,
    ticket_id: &str,
) -> Result<(), String> {
    if actor.message_id.trim().is_empty() {
        return Ok(());
    }
    let Some(origin) = store
        .channel_turn(&actor.message_id)
        .map_err(|error| error.to_string())?
    else {
        return Ok(());
    };
    store
        .bind_topic(
            &origin.binding_id,
            bot_id,
            &origin.conversation_id,
            origin.topic_id.as_deref(),
            origin.thread_id.as_deref(),
            &origin.external_message_id,
            ticket_id,
        )
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// 创建 Issue：校验本轮授权、解析项目、同一条消息幂等、记下本轮溯源后触发调度。
pub fn create_ticket(
    deps: &BotDeps,
    bot: &Bot,
    actor: &ServiceActor,
    params: CreateTicketParams,
) -> Result<TicketReceipt, String> {
    actor.require_authorized()?;
    if !actor.is_owner() && !actor.has_user_words() {
        return Err(UNAUTHORIZED.into());
    }
    // 开单只要求这是带本轮用户消息的已授权回合：Bot 把理解到的需求写进
    // title/brief/doneMeans 即可，不再要求 request 逐字等于本轮原话。
    // 原话或转述都只作为可选定位线索与去重键；缺失时退回本轮原话。
    let request_text = if !actor.is_owner() && params.request.trim().is_empty() {
        actor.user_text.trim().to_string()
    } else {
        params.request.clone()
    };
    let quote = params
        .quote
        .as_deref()
        .map(str::trim)
        .filter(|quote| !quote.is_empty())
        .or_else(|| {
            let request = request_text.trim();
            (!request.is_empty()).then_some(request)
        })
        .unwrap_or_else(|| actor.user_text.trim())
        .to_string();
    let store = deps.bot.store();
    // 重试快路径：同一段引用、同一诉求（标题/brief/验收）的重试只开一张单；
    // 同一段引用下另一个诉求（或同一消息里另一段引用）继续走下面开新单。
    let intent = nia_bot::ticket_intent(&params.title, &params.brief, &params.done_means);
    if !actor.message_id.trim().is_empty()
        && let Ok(Some(existing)) = store.ticket_for_turn(
            &bot.id,
            &actor.source,
            &actor.message_id,
            &quote,
            &intent,
        )
    {
        bind_channel_topic(store, &bot.id, actor, &existing.id)?;
        return Ok(TicketReceipt { ticket: existing, reused: true });
    }
    let project = match params.project {
        Some(project) => project,
        None => {
            let wanted = params
                .project_wanted
                .as_deref()
                .map(str::trim)
                .filter(|wanted| !wanted.is_empty())
                .ok_or_else(|| "project is required（按任务板上的别名或 spaceId）".to_string())?;
            let pool = projects(deps, bot);
            pick_project(&pool, wanted)?
        }
    };
    let new = NewTicket {
        bot_id: bot.id.clone(),
        title: params.title,
        branch_slug: params.branch_slug,
        brief: params.brief,
        done_means: params.done_means,
        request: request_text,
        project,
        requester: Some(params.requester),
        completion_policy: params.completion_policy,
    };
    if new.completion_policy == TicketCompletionPolicy::VerifiedPullRequest
        && (new.project.checkout != nia_proto::bot::CheckoutMode::Worktree
            || new.done_means.trim().is_empty())
    {
        return Err("核验 PR 的工单需要独立工作树和明确验收条件。".into());
    }
    let stored = if let Some(event_id) = params.event_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
        store
            .create_ticket_with_trigger_and_claim(
                event_id,
                &new,
                deps.bot.owner(),
                crate::bot::lease::LEASE,
            )
            .map_err(|error| error.to_string())?
    } else if actor.message_id.trim().is_empty() {
        store
            .create_ticket_and_claim(&new, deps.bot.owner(), crate::bot::lease::LEASE)
            .map_err(|error| error.to_string())?
    } else {
        store
            .create_ticket_for_turn_and_claim(
                &actor.source,
                &actor.message_id,
                &quote,
                &new,
                deps.bot.owner(),
                crate::bot::lease::LEASE,
            )
            .map_err(|error| error.to_string())?
    };
    let direct = stored.lease;
    let receipt = TicketReceipt { ticket: stored.ticket, reused: stored.reused };
    bind_channel_topic(store, &bot.id, actor, &receipt.ticket.id)?;
    if !receipt.reused && !actor.is_owner() {
        // 底线：新工单必须能追溯回本轮用户消息（及接收记录 requestId）。
        // 写入失败不影响已入账的工单。
        let provenance = TicketEvent {
            id: 0,
            ticket_id: receipt.ticket.id.clone(),
            at: chrono::Utc::now(),
            kind: "request".into(),
            actor: "bot".into(),
            data: serde_json::json!({
                "source": actor.source,
                "messageId": actor.message_id,
                "requestId": params.request_id,
                "userWords": actor.user_text.trim(),
                "quote": quote,
                "verbatim": actor.user_text.contains(quote.as_str()),
            }),
        };
        if let Err(error) = store.append_event(&provenance) {
            tracing::warn!(target: "nia::bot", %error, "ticket request provenance was not saved");
        }
    }
    let ticket_trace = super::dispatch::ticket_trace(store, &receipt.ticket.id);
    crate::activity::info("bot", "ticket.created", "工单已写入账本")
        .trace(ticket_trace)
        .bot(&bot.id)
        .ticket(&receipt.ticket.id)
        .ok(true)
        .data(serde_json::json!({"reused": receipt.reused, "source": actor.source}))
        .emit();
    if !receipt.reused {
        deps.bot.notify();
        if let Some(lease) = direct {
            // 建单事务里已经占到了并发槽位：直接拿租约去搭 worker，
            // 不经过 todo，也不等下一轮 scheduler。
            let deps = deps.clone();
            let dispatch_ticket = receipt.ticket.clone();
            tokio::spawn(async move {
                if let Err(error) =
                    crate::bot::dispatch::dispatch_with_lease(&deps, dispatch_ticket, lease).await
                {
                    tracing::warn!(target: "nia::bot", %error, "direct dispatch failed");
                }
            });
        } else if !bot.paused {
            let deps = deps.clone();
            tokio::spawn(async move {
                crate::bot::scheduler::dispatch_queued(&deps).await;
            });
        }
    }
    Ok(receipt)
}

#[derive(Debug, Clone, Default)]
pub struct UpdateTicketParams {
    pub title: Option<String>,
    pub brief: Option<String>,
    pub done_means: Option<String>,
    /// 目标状态。`cancelled` 只能走 `cancel_ticket`。
    pub status: Option<TicketStatus>,
    /// 置为 waiting 时的等待说明。
    pub note: Option<String>,
    pub question: Option<String>,
    pub options: Vec<String>,
    pub kind: Option<NeedKind>,
    /// 结果证据：随 done 一起写（同一事务），或单独回填。
    pub result: Option<TicketResult>,
}

/// 更新 Issue：状态流转与结果回填是 Bot 自己的决定，不要求本轮用户原话；
/// 给了 `request` 且本轮有用户原话时仍逐字核对。纯改文字沿用旧规则，
/// 只允许待办的 Issue。
pub fn update_ticket(
    deps: &BotDeps,
    bot: &Bot,
    actor: &ServiceActor,
    quote: Option<&str>,
    ticket_id: &str,
    params: UpdateTicketParams,
) -> Result<Ticket, String> {
    if let (Some(quote), true) = (quote, actor.has_user_words()) {
        actor.verified_quote(Some(quote))?;
    }
    let ticket = ticket_of(deps, bot, ticket_id)?;
    let store = deps.bot.store();
    let text_change = params.title.is_some() || params.brief.is_some() || params.done_means.is_some();
    let moves = params.status.is_some() || params.result.is_some();
    if super::verified::enabled(&ticket) && moves {
        if params.status != Some(TicketStatus::Done) {
            return Err("核验型工单由引擎记录执行和验收；请使用取消或联系原 worker。".into());
        }
        // 人工收口：仅在用户本轮明确指示下允许（owner 直接操作或 Bot 带本轮
        // 完整用户原话），保留现有 PR 证据并标记 manualConfirmation，不视为
        // CI 通过或已合并。
        let instruction = if actor.is_owner() {
            quote
                .map(str::trim)
                .filter(|quote| !quote.is_empty())
                .unwrap_or(nia_bot::completion::MANUAL_CONFIRMATION_FALLBACK)
                .to_string()
        } else if actor.has_user_words() {
            let full = actor.user_text.trim();
            if quote.map(str::trim) != Some(full) {
                return Err("核验型工单人工完成需要本轮用户完整原话，请勿截取片段。".into());
            }
            full.to_string()
        } else {
            return Err(
                "核验型工单人工完成需要本轮用户明确指示；没有用户原话时只能取消或联系原 worker。"
                    .into(),
            );
        };
        let mut updated = complete_verified_manually(deps, &ticket, params.result.as_ref(), &instruction)?;
        if text_change {
            updated = store
                .update_ticket_text(
                    &updated.id,
                    params.title.as_deref(),
                    params.brief.as_deref(),
                    params.done_means.as_deref(),
                )
                .map_err(|error| error.to_string())?;
        }
        deps.bot.notify();
        return Ok(updated);
    }
    if params.status == Some(TicketStatus::Cancelled) {
        return Err("取消 Issue 请用 bot_ticket_cancel。".into());
    }
    if !moves {
        if ticket.status != TicketStatus::Todo {
            return Err(format!(
                "{} 当前状态是 {}，只有待办的 Issue 可用 bot_ticket_update 补充；进行中的 Issue 请用 bot_ticket_steer",
                ticket.id,
                ticket.status.as_str()
            ));
        }
        if !text_change {
            return Err("至少提供 status / result / title / brief / doneMeans 之一".into());
        }
    }
    let actor_name = "bot";
    let mut updated = ticket;
    if let Some(status) = params.status {
        let result = params.result.clone();
        if status == TicketStatus::Done && let Some(result) = result {
            updated = store
                .complete_ticket(&updated.id, &result, actor_name)
                .map_err(|error| error.to_string())?;
        } else {
            let need = if status == TicketStatus::Waiting {
                let note = params
                    .note
                    .clone()
                    .unwrap_or_else(|| updated.need.as_ref().map(|need| need.note.clone()).unwrap_or_default());
                Some(Need {
                    kind: params.kind.unwrap_or_else(|| {
                        updated.need.as_ref().map(|need| need.kind).unwrap_or(NeedKind::Input)
                    }),
                    source: nia_proto::bot::NeedSource::Policy,
                    note,
                    question: params.question.clone(),
                    options: params.options.clone(),
                    responsible: "owner".into(),
                    wake_condition: "supervisor patrol".into(),
                    expires_at: None,
                })
            } else {
                None
            };
            updated = store
                .set_current_ticket_status(&updated, status, need, actor_name)
                .map_err(|error| error.to_string())?;
            if let Some(result) = result {
                updated = store
                    .record_result(&updated.id, &result, actor_name)
                    .map_err(|error| error.to_string())?;
            }
        }
    } else if let Some(result) = params.result.as_ref() {
        updated = store
            .record_result(&updated.id, result, actor_name)
            .map_err(|error| error.to_string())?;
    }
    if text_change {
        updated = store
            .update_ticket_text(
                &updated.id,
                params.title.as_deref(),
                params.brief.as_deref(),
                params.done_means.as_deref(),
            )
            .map_err(|error| error.to_string())?;
    }
    if params.status == Some(TicketStatus::Running)
        && let Some(chat_id) = updated
            .worker_chat_id
            .as_deref()
            .map(str::trim)
            .filter(|chat_id| !chat_id.is_empty())
    {
        // Reopening / resuming a ticket whose worker went idle: watch the
        // worker again so the new turn's result lands on the ticket.
        let baseline = deps.sessions.journal_seq(chat_id);
        let _ = crate::bot::dispatch::resume_watching(deps, &updated.id, baseline);
        if let Ok(Some(fresh)) = store.ticket(&updated.id) {
            updated = fresh;
        }
    }
    if params.status == Some(TicketStatus::Todo) && !bot.paused {
        let deps = deps.clone();
        tokio::spawn(async move {
            crate::bot::scheduler::dispatch_queued(&deps).await;
        });
    }
    deps.bot.notify();
    Ok(updated)
}

pub(crate) fn complete_verified_manually(
    deps: &BotDeps,
    ticket: &Ticket,
    provided: Option<&TicketResult>,
    instruction: &str,
) -> Result<Ticket, String> {
    if super::binder::worker_is_active(deps, ticket) {
        return Err("worker 仍在执行，请等待本轮结束或先停止 worker。".into());
    }
    let store = deps.bot.store();
    let delivery_pr = store.delivery_record(&ticket.id)
        .map_err(|error| error.to_string())?
        .and_then(|record| record.pull_request);
    let manual = nia_bot::completion::manual_verified_result(
        ticket.result.as_ref(),
        delivery_pr.as_deref(),
        ticket.worktree.as_ref(),
        provided,
        instruction,
    )?;
    let completed = store.complete_manual_verified(ticket, &manual).map_err(|error| error.to_string())?;
    deps.bot.notify();
    Ok(completed)
}

pub fn cancel_ticket(
    deps: &BotDeps,
    bot: &Bot,
    actor: &ServiceActor,
    quote: Option<&str>,
    ticket_id: &str,
) -> Result<Ticket, String> {
    actor.verified_quote(quote)?;
    if !actor.is_owner() {
        let quote = quote.unwrap_or("").trim();
        if quote != actor.user_text.trim() {
            return Err("取消 Issue 需要本轮用户完整原话，请勿截取片段。".into());
        }
    }
    let ticket = ticket_of(deps, bot, ticket_id)?;
    if ticket.status.is_closed() {
        return Err(format!(
            "{} 已经结束（{}），无需取消",
            ticket.id,
            ticket.status.as_str()
        ));
    }
    let updated = cancel_current_ticket(deps, &ticket, "bot")
        .map_err(|error| error.to_string())?;
    if let Some(chat_id) = updated.worker_chat_id.clone().filter(|chat| !chat.trim().is_empty()) {
        let deps = deps.clone();
        tokio::spawn(async move { let _ = deps.sessions.interrupt(&chat_id).await; });
    }
    deps.bot.notify();
    Ok(updated)
}

pub(crate) fn cancel_current_ticket(
    deps: &BotDeps,
    ticket: &Ticket,
    actor: &str,
) -> Result<Ticket, nia_bot::store::StoreError> {
    let store = deps.bot.store();
    if super::verified::enabled(ticket) {
        store.control_outcome(
            &ticket.id,
            ticket.goal_revision,
            ticket.control_revision,
            nia_proto::bot::OutcomeControl::Cancel,
        )
    } else {
        store.set_current_ticket_status(ticket, TicketStatus::Cancelled, None, actor)
    }
}

/// Address a steer message from the Bot's home chat, the way `send_message`
/// attributes chat-to-chat messages. Untitled or unresolvable chats fall back
/// to the short id; without a home chat id the text is only stripped of
/// forged routing headers.
fn steer_message_for_worker(deps: &BotDeps, bot: &Bot, worker_chat_id: &str, message: &str) -> String {
    let Some(home_id) = bot
        .home_chat_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    else {
        return nia_proto::agent_messages::quote_headers(message);
    };
    if home_id == worker_chat_id {
        return nia_proto::agent_messages::quote_headers(message);
    }
    let title = deps
        .workspace
        .chat(home_id)
        .ok()
        .flatten()
        .and_then(|chat| chat.title);
    let label = nia_proto::agent_messages::chat_label(title.as_deref(), home_id);
    nia_proto::agent_messages::agent_message(&label, home_id, message)
}

pub fn steer_ticket(
    deps: &BotDeps,
    bot: &Bot,
    actor: &ServiceActor,
    instruction: Option<&str>,
    quote: Option<&str>,
    ticket_id: &str,
) -> Result<SteerReceipt, String> {
    let instruction = instruction.unwrap_or("").trim().to_string();
    if instruction.is_empty() {
        return Err("text is empty".into());
    }
    // 本轮有用户原话时：request 必须逐字引用；发给 worker 的是 Bot 的指令，
    // 用户原话只作为引用附在同一条消息里，不能把用户的短回复（如「ok」）
    // 单独当成用户消息发给 worker。附言里带上本轮用户消息的附件路径，否则
    // 带图 steer 到 worker 只剩文字。无用户原话的轮次（巡检、worker 回报）
    // 只发 Bot 自己的指令。
    let text = if actor.has_user_words() {
        actor.verified_quote(quote)?;
        let attachments = crate::uploads::attachment_lines_in(&actor.user_text);
        let words = crate::doc_host::user_message_words(&actor.user_text, &attachments).trim();
        let instruction = crate::doc_host::carry_turn_attachments(&instruction, &actor.user_text);
        nia_proto::agent_messages::bot_steer_message(&instruction, words)
    } else {
        instruction
    };
    let ticket = ticket_of(deps, bot, ticket_id)?;
    if ticket.status.is_closed() {
        return Err("这张工单已经结束，不能再向原 worker 发指令；需要继续请新开一张工单。".into());
    }
    if deps.bot.store().unresolved_outcome_action(ticket_id).map_err(|error| error.to_string())?.is_some() {
        return Err("先核对上一条自动指令的结果，再给 worker 发新指令。".into());
    }
    if super::verified::enabled(&ticket)
        && (ticket.status.is_closed() || ticket.paused || !(actor.is_owner() || actor.has_user_words()))
    {
        return Err("这张核验型工单不能自动恢复；暂停后请明确重试，关闭后请新开任务。".into());
    }
    let chat_id = ticket
        .worker_chat_id
        .clone()
        .filter(|chat| !chat.trim().is_empty())
        .ok_or_else(|| "worker 尚未启动，请先用 bot_ticket_update 补充".to_string())?;
    // Capture the worker's journal cursor before the steer lands so a watcher
    // resumed afterwards still sees the new turn even if it starts at once.
    let baseline = deps.sessions.journal_seq(&chat_id);
    let message_id = uuid::Uuid::new_v4().to_string();
    // 指令来源是 Bot 主会话：带上和 send_message 一样的来源头，worker 会话
    // 才会显示为「来自 Bot」的消息，而不是一条没有来源的用户气泡。
    let text = steer_message_for_worker(deps, bot, &chat_id, &text);
    deps.doc_host
        .queue_ticket_control(
            &ticket,
            &chat_id,
            SessionCommandPayload::Steer {
                prompt: text,
                message_id: Some(message_id),
            },
        )
        .map_err(|error| error.to_string())?;
    // A ticket whose worker went idle has no live watcher: resume one, and
    // put the ticket back to running so it is not stuck in waiting/closed.
    let _ = crate::bot::dispatch::resume_watching(deps, &ticket.id, baseline);
    let mut ticket = deps
        .bot
        .store()
        .ticket(&ticket.id)
        .map_err(|error| error.to_string())?
        .unwrap_or(ticket);
    if ticket.status != TicketStatus::Running && !super::verified::enabled(&ticket) {
        ticket = deps
            .bot
            .store()
            .set_current_ticket_status(&ticket, TicketStatus::Running, None, "bot")
            .map_err(|error| error.to_string())?;
    }
    deps.bot.notify();
    Ok(SteerReceipt { ticket, chat_id })
}

pub fn answer_ticket(
    deps: &BotDeps,
    bot: &Bot,
    actor: &ServiceActor,
    quote: Option<&str>,
    ticket_id: &str,
    answer: &str,
) -> Result<AnswerReceipt, String> {
    actor.verified_quote(quote)?;
    let ticket = ticket_of(deps, bot, ticket_id)?;
    if ticket.status.is_closed() || ticket.paused || ticket.archived {
        return Err("这张工单不再接受转发回答，请先核对它的当前状态。".into());
    }
    if deps.bot.store().unresolved_outcome_action(ticket_id).map_err(|error| error.to_string())?.is_some() {
        return Err("先核对上一条自动指令的结果，再给 worker 转发回答。".into());
    }
    let chat_id = ticket
        .worker_chat_id
        .clone()
        .ok_or_else(|| "worker 尚未启动，没有可回答的问题".to_string())?;
    let (request_id, questions): (String, Vec<UserInputQuestion>) = deps
        .doc_host
        .pending_question(&chat_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{} 上的 worker 现在没有在等待回答", ticket.id))?;
    if nia_proto::is_approval(&questions) {
        return Err(format!(
            "{} 在等待审批，这是本人才能给的答复，不能由 Bot 代答",
            ticket.id
        ));
    }
    if questions.len() > 1 {
        return Err(format!(
            "{} 上的 worker 一次问了多个问题，请本人在 worker 对话里回答",
            ticket.id
        ));
    }
    let question = questions
        .first()
        .ok_or_else(|| "worker 没有提出任何问题".to_string())?;
    if !question.options.is_empty()
        && !question
            .options
            .iter()
            .any(|option| option.eq_ignore_ascii_case(answer))
    {
        return Err(format!(
            "这个问题只能从选项里回答：{}",
            question.options.join(" / ")
        ));
    }
    let question_id = question.id.clone();
    deps.doc_host
        .queue_ticket_control(
            &ticket,
            &chat_id,
            SessionCommandPayload::RespondInput {
                request_id: request_id.clone(),
                answers: vec![UserInputAnswer {
                    question_id,
                    labels: vec![answer.to_string()],
                }],
            },
        )
        .map_err(|error| error.to_string())?;
    Ok(AnswerReceipt { ticket, chat_id, request_id })
}

pub fn list_tickets(
    deps: &BotDeps,
    bot: &Bot,
    status: Option<TicketStatus>,
) -> Result<Vec<Ticket>, String> {
    deps.bot
        .store()
        .tickets(&bot.id, status)
        .map_err(|error| error.to_string())
}

pub fn ticket_detail(deps: &BotDeps, bot: &Bot, ticket_id: &str) -> Result<(Ticket, Vec<TicketEvent>), String> {
    let ticket = ticket_of(deps, bot, ticket_id)?;
    let events = deps.bot.store().events(&ticket.id).map_err(|error| error.to_string())?;
    Ok((ticket, events))
}

// ---------------------------------------------------------------------------
// 记忆
// ---------------------------------------------------------------------------

pub fn remember(
    deps: &BotDeps,
    bot: &Bot,
    actor: &ServiceActor,
    params: RememberParams,
) -> Result<RememberResult, String> {
    actor.require_authorized()?;
    memory::remember(deps, bot, params).map_err(|error| error.to_string())
}

pub fn forget_memory(
    deps: &BotDeps,
    bot: &Bot,
    actor: &ServiceActor,
    quote: Option<&str>,
    needle: &str,
) -> Result<MemoryEntryView, String> {
    actor.verified_quote(quote)?;
    let by = if actor.is_owner() { "owner" } else { "tool" };
    memory::forget(deps, bot, needle, by)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "找不到这条记忆，请先用 bot_memory_search 确认 ID 或更完整的文本。".to_string())
}

pub fn search_memory(
    deps: &BotDeps,
    bot: &Bot,
    query: &str,
    limit: usize,
    shared: bool,
) -> Result<Vec<MemorySearchRow>, String> {
    let files = nia_bot::BotFiles::new(deps.bot.folder(&bot.folder));
    let entries = memory::entries(deps, bot).map_err(|error| error.to_string())?;
    let by_id: std::collections::HashMap<String, MemoryEntryView> = entries
        .into_iter()
        .map(|entry| (entry.id.clone(), entry))
        .collect();
    let mut meta = std::collections::HashMap::new();
    for (id, entry) in &by_id {
        meta.insert(
            id.clone(),
            nia_bot::RecallMeta {
                kind: MemoryKind::parse(&entry.kind),
                scope: Some(entry.scope.clone()),
                pinned: entry.pinned,
                confidence: entry.confidence,
            },
        );
    }
    let index = nia_bot::MemoryIndex::from_files(&files);
    let hits = index.recall(
        query,
        &nia_bot::RecallOptions {
            top_k: limit.clamp(1, 20),
            meta,
            shared,
            ..Default::default()
        },
    );
    Ok(hits
        .into_iter()
        .filter_map(|hit| {
            let entry = by_id.get(&hit.id)?;
            Some(MemorySearchRow {
                id: hit.id,
                text: hit.line.text,
                at: hit.line.at,
                source: hit.line.source,
                topic: hit.line.topic,
                kind: entry.kind.clone(),
                scope: entry.scope.clone(),
                matched: hit.matched_terms,
                last_reason: entry.last_reason.clone(),
            })
        })
        .collect())
}

/// 把内部记忆类型字符串解析成枚举（RPC/UI 传入）。
pub fn parse_kind(value: Option<&str>) -> Result<Option<MemoryKind>, String> {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        None => Ok(None),
        Some(value) => MemoryKind::parse(value)
            .map(Some)
            .ok_or_else(|| format!("未知的记忆类型：{value}")),
    }
}
