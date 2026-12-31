//! Optional LLM heartbeat: a periodic, budgeted summary over open tickets.
//!
//! The engine — not the model — decides whether a heartbeat may run: enabled
//! flag, interval, quiet hours, token/run budgets, quiet after the user was
//! active, open work, and a state fingerprint that suppresses a model call
//! when nothing changed. A heartbeat turn has no user words, so it can only
//! summarize and propose; it cannot open, cancel, approve or change policy.

use chrono::{Datelike, Local, TimeZone, Timelike, Utc};
use nia_bot::BotFiles;
use nia_proto::bot::{
    Bot, ControlStage, HeartbeatResult, ReportPolicy, Ticket, TicketStatus, WorkerView,
};
use nia_proto::local_time;

use crate::EngineError;
use crate::bot::{BotDeps, binder};

/// Check every enabled Bot once. Cheap when nothing is due: no model call,
/// only ledger reads and comparisons.
pub async fn maybe_run(deps: &BotDeps) {
    mark_existing_sessions(deps);
    let Ok(bots) = deps.bot.store().bots() else {
        return;
    };
    for bot in bots {
        if !bot.policy.heartbeat.enabled {
            continue;
        }
        let _ = run_for(deps, &bot, "auto", false).await;
    }
}

/// Ensure every registered heartbeat session carries the hidden flag before
/// any UI reads the session list. This also repairs sessions created by older
/// engines that only stored the mapping in `bots.sqlite3`.
pub fn mark_existing_sessions(deps: &BotDeps) -> usize {
    let Ok(sessions) = deps.bot.store().all_heartbeat_sessions() else {
        return 0;
    };
    let mut marked = 0;
    for (chat_id, bot_id) in sessions {
        if let Ok(Some(chat)) = deps.workspace.chat(&chat_id)
            && (!chat.bot_heartbeat || chat.bot_id.as_deref() != Some(&bot_id))
            && deps
                .workspace
                .mark_bot_heartbeat_chat(&chat_id, &bot_id)
                .is_ok()
        {
            marked += 1;
        }
    }
    marked
}

/// Manually trigger a heartbeat (UI / command), bypassing interval, quiet
/// hours and fingerprint but still recorded in history and budgets.
pub async fn trigger_manual(deps: &BotDeps, bot_id: &str) -> Result<bool, EngineError> {
    let bot = deps
        .bot
        .store()
        .bot(bot_id)?
        .ok_or_else(|| EngineError::Other(format!("no such bot: {bot_id}")))?;
    run_for(deps, &bot, "manual", true).await
}

/// Get or lazily create the Bot's dedicated heartbeat session. It lives in
/// the Bot's folder (same SOUL/MEMORY) but keeps its own transcript and model
/// history, so the periodic inspection never mixes into the main chat.
pub fn ensure_heartbeat_session(deps: &BotDeps, bot: &Bot) -> Result<String, EngineError> {
    let store = deps.bot.store();
    if let Some(chat_id) = store.heartbeat_session_for_bot(&bot.id)? {
        deps.workspace.mark_bot_heartbeat_chat(&chat_id, &bot.id)?;
        return Ok(chat_id);
    }
    let chat_id = uuid::Uuid::new_v4().to_string();
    let files = BotFiles::new(deps.bot.folder(&bot.folder));
    let config = bot.home_config();
    let cwd = files.root().to_string_lossy().to_string();
    deps.workspace
        .create_chat_hosted(
            &chat_id,
            None,
            Some(&deps.doc_host.device_id()),
            None,
            Some(config),
            Some(cwd),
            None,
            None,
        )
        .map_err(|error| EngineError::Other(format!("create heartbeat session chat: {error}")))?;
    let _ = deps
        .workspace
        .rename_chat(&chat_id, &format!("{} · 心跳", bot.name));
    deps.workspace.mark_bot_heartbeat_chat(&chat_id, &bot.id)?;
    let stored_chat = store.insert_heartbeat_session(&bot.id, &chat_id)?;
    if stored_chat != chat_id {
        let _ = deps.workspace.delete_chat(&chat_id);
    }
    deps.bot.notify();
    Ok(stored_chat)
}

fn in_quiet_hours(start: u32, end: u32, hour: u32) -> bool {
    let start = start % 24;
    let end = end % 24;
    if start == end {
        false
    } else if start < end {
        hour >= start && hour < end
    } else {
        hour >= start || hour < end
    }
}

fn local_day_start_utc() -> chrono::DateTime<Utc> {
    let now = Local::now();
    let start = Local
        .with_ymd_and_hms(now.year(), now.month(), now.day(), 0, 0, 0)
        .single()
        .unwrap_or(now);
    start.with_timezone(&Utc)
}

async fn run_for(
    deps: &BotDeps,
    bot: &Bot,
    trigger: &str,
    manual: bool,
) -> Result<bool, EngineError> {
    let store = deps.bot.store();
    let policy = &bot.policy.heartbeat;
    let skipped = |reason| {
        crate::activity::event("debug", "bot", "heartbeat.skipped", "本轮未运行 BOT 心跳巡检")
            .bot(&bot.id)
            .data(serde_json::json!({"trigger": trigger, "reason": reason}))
            .emit();
        Ok(false)
    };
    let Some(home_chat) = bot.home_chat_id.clone() else {
        return skipped("no_home_session");
    };
    if bot.paused && !manual {
        return skipped("paused");
    }
    if !manual
        && in_quiet_hours(
            u32::from(policy.quiet_start_hour),
            u32::from(policy.quiet_end_hour),
            Local::now().hour(),
        )
    {
        tracing::debug!(target: "nia::heartbeat", bot = %bot.id, "skip: quiet hours");
        return skipped("quiet_hours");
    }
    let now = Utc::now();
    // Yield to the user: an active home turn, or one that just ran.
    if let Some(session) = deps.sessions.session_status(&home_chat) {
        if session.status == nia_proto::SessionStatus::Working && !manual {
            tracing::debug!(target: "nia::heartbeat", bot = %bot.id, "skip: home session busy");
            return skipped("home_session_busy");
        }
        if !manual
            && policy.min_interval_after_user_ms > 0
            && now.signed_duration_since(session.updated_at).num_milliseconds()
                < policy.min_interval_after_user_ms as i64
        {
            tracing::debug!(target: "nia::heartbeat", bot = %bot.id, "skip: recent user activity");
            return skipped("recent_user_activity");
        }
    }
    let last = store.last_heartbeat_run(&bot.id)?;
    if !manual {
        if let Some(last) = &last {
            if now.signed_duration_since(last.created_at).num_milliseconds()
                < policy.interval_ms as i64
            {
                tracing::debug!(target: "nia::heartbeat", bot = %bot.id, "skip: interval");
                return skipped("interval");
            }
        }
    }
    // Budgets: runs in the last hour, tokens since local midnight.
    let hour_runs = store
        .heartbeat_runs_since(&bot.id, now - chrono::Duration::hours(1))?
        .len();
    if !manual && hour_runs >= policy.max_runs_per_hour as usize {
        tracing::debug!(target: "nia::heartbeat", bot = %bot.id, "skip: hourly run budget");
        return skipped("hourly_run_budget");
    }
    let daily_tokens: u64 = store
        .heartbeat_runs_since(&bot.id, local_day_start_utc())?
        .iter()
        .map(|run| u64::from(run.tokens))
        .sum();
    if !manual && daily_tokens >= u64::from(policy.daily_token_budget) {
        tracing::debug!(target: "nia::heartbeat", bot = %bot.id, "skip: daily token budget");
        return skipped("daily_token_budget");
    }
    let tickets: Vec<Ticket> = store
        .all_tickets()
        .unwrap_or_default()
        .into_iter()
        .filter(|ticket| ticket.bot_id == bot.id)
        .collect();
    let open: Vec<&Ticket> = tickets
        .iter()
        .filter(|ticket| {
            !ticket.archived && !ticket.status.is_closed() && ticket.control_stage != ControlStage::Closed
                && (!super::verified::enabled(ticket) || super::verified::awaiting_person(ticket))
        })
        .collect();
    store.expire_suggestions(now)?;
    let suggestions = store.suggestions(&bot.id)?;
    let pending_suggestions = suggestions
        .iter()
        .filter(|suggestion| suggestion.status == "pending")
        .count();
    if open.is_empty() && pending_suggestions == 0 && !manual {
        tracing::debug!(target: "nia::heartbeat", bot = %bot.id, "skip: nothing open");
        return skipped("no_open_work");
    }
    let fingerprint = fingerprint(&bot.id, &open, pending_suggestions);
    if !manual {
        if let Some(last) = &last {
            if last.fingerprint == fingerprint {
                tracing::debug!(target: "nia::heartbeat", bot = %bot.id, "skip: unchanged fingerprint");
                return skipped("unchanged_state");
            }
        }
    }
    let prompt = compose_prompt(deps, bot, &open, &suggestions);
    // The heartbeat runs in its own session: its prompt never enters the main
    // chat's transcript or model history.
    let heartbeat_chat = match ensure_heartbeat_session(deps, bot) {
        Ok(chat_id) => chat_id,
        Err(error) => {
            crate::activity::error("bot", "heartbeat.failed", "无法打开 BOT 心跳巡检会话")
                .bot(&bot.id)
                .ok(false)
                .error(error.to_string())
                .data(serde_json::json!({"trigger": trigger, "stage": "open_session"}))
                .emit();
            return Ok(false);
        }
    };
    if let Some(session) = deps.sessions.session_status(&heartbeat_chat)
        && session.status == nia_proto::SessionStatus::Working
        && !manual
    {
        tracing::debug!(target: "nia::heartbeat", bot = %bot.id, "skip: heartbeat session busy");
        return skipped("heartbeat_session_busy");
    }
    // A cheap upper-bound-ish estimate so budgets still move even when the
    // harness reports no token usage to the submit tool.
    let prompt_tokens = ((prompt.chars().count() / 3).min(u32::MAX as usize)) as u32;
    let run_id = store.record_heartbeat_run(
        &bot.id,
        trigger,
        &fingerprint,
        true,
        "",
        "[]",
        false,
        prompt_tokens,
        now,
    )?;
    let message_id = super::frontdesk::heartbeat_id();
    let trace = deps.doc_host.activity_turn_trace(&heartbeat_chat, &message_id);
    if let Err(error) = deps.doc_host.queue_bot_heartbeat(&heartbeat_chat, &prompt, message_id) {
        tracing::warn!(target: "nia::heartbeat", bot = %bot.id, %error, "cannot queue heartbeat turn");
        // Do not keep retrying every tick: finish the placeholder as sent=false.
        let _ = store.update_heartbeat_run(run_id, true, "", "[]", false, 0);
        crate::activity::error("bot", "heartbeat.failed", format!("BOT 心跳巡检入队失败：{}", crate::activity::truncate_chars(&error.to_string(), 120)))
            .trace(trace)
            .bot(bot.id.clone())
            .chat(heartbeat_chat.clone())
            .ok(false)
            .error(error.to_string())
            .data(serde_json::json!({"trigger": trigger, "runId": run_id}))
            .emit();
        return Ok(false);
    }
    tracing::info!(target: "nia::heartbeat", bot = %bot.id, trigger, run_id, "heartbeat queued");
    crate::activity::info("bot", "heartbeat.started", format!("BOT 心跳巡检已入队（{trigger}，{} 个未结工单）", open.len()))
        .trace(trace)
        .bot(bot.id.clone())
        .chat(heartbeat_chat)
        .ok(true)
        .data(serde_json::json!({
            "trigger": trigger,
            "manual": manual,
            "runId": run_id,
            "openTickets": open.len(),
            "pendingSuggestions": pending_suggestions,
            "promptTokens": prompt_tokens,
        }))
        .emit();
    Ok(true)
}

fn fingerprint(
    bot_id: &str,
    open: &[&Ticket],
    pending_suggestions: usize,
) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bot_id.hash(&mut hasher);
    pending_suggestions.hash(&mut hasher);
    for ticket in open {
        ticket.id.hash(&mut hasher);
        ticket.status.as_str().hash(&mut hasher);
        ticket.control_stage.as_str().hash(&mut hasher);
        ticket.result_revision.hash(&mut hasher);
        ticket.paused.hash(&mut hasher);
        ticket.attempt.hash(&mut hasher);
        ticket.last_seq.hash(&mut hasher);
        ticket
            .need
            .as_ref()
            .map(|need| (need.kind.as_str(), need.source.as_str(), need.note.as_str()))
            .hash(&mut hasher);
    }
    format!("{:016x}", hasher.finish())
}

fn escape_data(text: &str, limit: usize) -> String {
    let mut out: String = text.chars().take(limit).collect();
    if text.chars().count() > limit {
        out.push('…');
    }
    super::prompt::escape_prompt_data(&out)
}

fn worker_status(worker: &WorkerView) -> String {
    if !worker.present {
        return "会话缺失".into();
    }
    let mut parts = Vec::new();
    if let Some(status) = worker.session_status {
        parts.push(format!("{status:?}").to_lowercase());
    }
    if worker.turn_in_flight {
        parts.push("回合进行中".into());
    }
    if worker.background_work {
        parts.push("后台工作".into());
    }
    if worker.queued_input {
        parts.push("有排队输入".into());
    }
    if parts.is_empty() {
        "空闲".into()
    } else {
        parts.join("/")
    }
}

fn compose_prompt(
    deps: &BotDeps,
    bot: &Bot,
    open: &[&Ticket],
    suggestions: &[nia_bot::StoredSuggestion],
) -> String {
    let files = BotFiles::new(deps.bot.folder(&bot.folder));
    let heartbeat_md = files.read_heartbeat();
    let mut out = String::new();
    out.push_str("[心跳] 这是 Bot 的定时巡检，不是用户消息，也没有用户原话。\n");
    out.push_str("职责：汇总未结工单的进展、风险和下一步建议。只能汇总、提醒、记录和建议；不能新建/取消工单，不能批准审批，不能改完成策略或代替用户确认。\n");
    out.push_str("完全没有实质变化时保持静默（silent=true）。完成后必须调用 bot_heartbeat_submit 提交结构化结果：");
    out.push_str("{\"silent\":bool,\"summary\":\"给用户看的摘要\",\"suggestions\":[{\"dedupeKey\":\"\",\"ticketId\":\"\",\"title\":\"\",\"reason\":\"\",\"action\":{\"kind\":\"open_chat|retry_ticket|answer_need|view_pr|custom\",\"ticketId\":\"\",\"label\":\"\"}}]}。\n");
    out.push_str("建议最多 3 条，必须可执行、不重复旧建议。\n");
    out.push_str("\n<bot_heartbeat trust=\"data-only\">\n");
    if heartbeat_md.trim().is_empty() {
        out.push_str("（HEARTBEAT.md 为空）\n");
    } else {
        out.push_str(&super::prompt::escape_prompt_data(&heartbeat_md));
        out.push('\n');
    }
    out.push_str("</bot_heartbeat>\n\n<bot_board trust=\"data-only\" source=\"heartbeat\">\n");
    out.push_str(&format!("当前时间：{}\n", local_time::local_now_display()));
    out.push_str(&format!("未结工单 {} 个\n", open.len()));
    for ticket in open {
        let view = binder::ticket_view(deps, ticket);
        let mut line = format!(
            "{} {} [{}] {}",
            ticket.id,
            view.status.as_str(),
            ticket.control_stage.as_str(),
            escape_data(&ticket.title, 64)
        );
        if let Some(need) = view.need.as_ref() {
            line.push_str(&format!(
                " | need {} {} {}",
                need.kind.as_str(),
                need.source.as_str(),
                escape_data(&need.note, 100)
            ));
        }
        if view.review_pending {
            line.push_str(" | 旧审核已过期");
        }
        if let Some(worker) = view.worker.as_ref() {
            line.push_str(&format!(" | worker {}", worker_status(worker)));
            if let Some(at) = worker.last_activity_at {
                line.push_str(&format!(" 最近活动 {}", local_time::local_display(at)));
            }
            if let Some(step) = worker.current_step.as_deref() {
                line.push_str(&format!(" {}", escape_data(step, 60)));
            }
        }
        if let Some(result) = ticket.result.as_ref() {
            line.push_str(&format!(" | result {}", escape_data(&result.summary, 80)));
            if let Some(pr) = result.pull_request.as_deref() {
                line.push_str(&format!(" | PR {}", escape_data(pr, 96)));
            }
        }
        line.push_str(&format!(" | 第 {} 次", ticket.attempt));
        out.push_str(&line);
        out.push('\n');
    }
    let pending: Vec<_> = suggestions
        .iter()
        .filter(|suggestion| suggestion.status == "pending")
        .collect();
    if !pending.is_empty() {
        out.push_str("未处理建议：\n");
        for suggestion in pending {
            out.push_str(&format!(
                "- {} · {} · {}\n",
                escape_data(&suggestion.title, 60),
                escape_data(&suggestion.reason, 100),
                escape_data(&suggestion.action.kind, 30)
            ));
        }
    }
    out.push_str("</bot_board>");
    out
}

fn truncate_chars(text: &str, limit: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= limit {
        trimmed.to_string()
    } else {
        let mut out: String = trimmed.chars().take(limit.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// Persist one heartbeat result submitted through `bot_heartbeat_submit`.
///
/// Called from the RPC handler. Honors suggestion caps/dedupe, writes the
/// heartbeat log, updates budgets, and pushes a digest to channels only when
/// there is something to say (never for a silent run).
pub fn submit(
    deps: &BotDeps,
    bot_id: &str,
    result: HeartbeatResult,
    tokens: u32,
) -> Result<serde_json::Value, EngineError> {
    let store = deps.bot.store();
    let bot = store
        .bot(bot_id)?
        .ok_or_else(|| EngineError::Other(format!("no such bot: {bot_id}")))?;
    let policy = bot.policy.heartbeat.clone();
    let report: ReportPolicy = bot.policy.report_policy.clone();
    let now = Utc::now();
    store.expire_suggestions(now)?;
    let dedupe_since = now - chrono::Duration::days(i64::from(policy.suggestion_dedupe_days));
    let expires_at = now + chrono::Duration::days(i64::from(policy.suggestion_dedupe_days.max(1)));
    let mut inserted = Vec::new();
    for suggestion in result.suggestions.iter().take(10) {
        let title = truncate_chars(&suggestion.title, 120);
        if title.is_empty() {
            continue;
        }
        let reason = truncate_chars(&suggestion.reason, 400);
        let mut action = suggestion.action.clone();
        if !matches!(
            action.kind.as_str(),
            "open_chat" | "retry_ticket" | "answer_need" | "view_pr" | "custom"
        ) {
            action.kind = "custom".into();
        }
        if action.ticket_id.is_none() {
            action.ticket_id = suggestion.ticket_id.clone();
        }
        let dedupe_key = if suggestion.dedupe_key.trim().is_empty() {
            format!(
                "{}:{}:{}",
                suggestion.ticket_id.as_deref().unwrap_or(""),
                action.kind,
                title.to_lowercase()
            )
        } else {
            truncate_chars(&suggestion.dedupe_key, 160)
        };
        if let Some(stored) = store.insert_suggestion(
            &bot.id,
            suggestion.ticket_id.as_deref(),
            &title,
            &reason,
            &action,
            &dedupe_key,
            expires_at,
            usize::from(policy.max_suggestions.max(1)),
            dedupe_since,
        )? {
            inserted.push(stored);
        }
    }
    let summary = truncate_chars(&result.summary, 2000);
    let silent = result.silent || summary.is_empty();
    let suggestions_json =
        serde_json::to_string(&result.suggestions).unwrap_or_else(|_| "[]".into());
    // Finish the placeholder run created when the turn was queued; otherwise
    // record a standalone submission.
    let last = store.last_heartbeat_run(&bot.id)?;
    let mut sent = false;
    if !silent {
        let mut body = summary.clone();
        if !inserted.is_empty() {
            body.push_str("\n建议：");
            for suggestion in &inserted {
                body.push_str(&format!("\n- {}：{}", suggestion.title, suggestion.reason));
            }
        }
        let digest = format!("[心跳] {}\n{}", bot.name, body);
        if let Ok(bindings) = store.channel_bindings(&bot.id) {
            for binding in bindings.into_iter().filter(|binding| {
                binding.enabled && binding.notify_delivery && report.notify_delivery
            }) {
                let outbound = nia_bot::OutboundMessage {
                    binding_id: binding.id.clone(),
                    channel: binding.channel,
                    target: nia_bot::ReplyTarget {
                        conversation_id: binding.conversation_id,
                        message_id: None,
                        thread_id: None,
                        topic_id: None,
                    },
                    text: digest.clone(),
                    attachments: Vec::new(),
                    content: None,
                    kind: "heartbeat".into(),
                    idempotency_key: format!("heartbeat:{}:{}", bot.id, now.timestamp_millis()),
                };
                let trace = crate::activity::current_trace();
                match store.enqueue_traced_outbox(&outbound, trace.as_deref(), None) {
                    Ok(changed) => sent |= changed,
                    Err(error) => {
                        crate::activity::error("bot", "heartbeat.failed", "BOT 心跳通知未能入队")
                            .bot(bot_id)
                            .ok(false)
                            .error(error.to_string())
                            .data(serde_json::json!({"stage": "queue_delivery", "bindingId": binding.id}))
                            .emit();
                    }
                }
            }
        }
    }
    match last {
        Some(run)
            if run.trigger != "submit"
                && run.summary.is_empty()
                && now.signed_duration_since(run.created_at).num_minutes() < 15 =>
        {
            let tokens = if tokens == 0 { run.tokens } else { tokens };
            store.update_heartbeat_run(run.id, silent, &summary, &suggestions_json, sent, tokens)?;
        }
        _ => {
            store.record_heartbeat_run(
                &bot.id,
                "submit",
                "",
                silent,
                &summary,
                &suggestions_json,
                sent,
                tokens,
                now,
            )?;
        }
    }
    let files = BotFiles::new(deps.bot.folder(&bot.folder));
    let _ = files.append_heartbeat_log(&serde_json::json!({
        "at": now,
        "botId": bot.id,
        "silent": silent,
        "summary": summary,
        "suggestions": inserted.iter().map(|suggestion| serde_json::json!({
            "id": suggestion.id,
            "title": suggestion.title,
            "reason": suggestion.reason,
            "dedupeKey": suggestion.dedupe_key,
            "action": suggestion.action,
        })).collect::<Vec<_>>(),
        "sent": sent,
        "tokens": tokens,
    }));
    deps.bot.notify();
    let mut event = crate::activity::info("bot", "heartbeat.reported", "BOT 心跳巡检已提交结果")
        .bot(bot_id)
        .ok(true)
        .data(serde_json::json!({"silent": silent, "sent": sent, "suggestions": inserted.len()}));
    if let Ok(Some(chat_id)) = store.heartbeat_session_for_bot(bot_id) {
        event = event.chat(chat_id);
    }
    event.emit();
    Ok(serde_json::json!({
        "ok": true,
        "silent": silent,
        "sent": sent,
        "summary": summary,
        "suggestions": inserted.len(),
    }))
}

/// Deterministic helper used by the board/RPC: main status label.
pub fn status_label(status: TicketStatus) -> &'static str {
    status.as_str()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_hours_wrap_midnight_and_skip_when_empty() {
        assert!(in_quiet_hours(22, 8, 23));
        assert!(in_quiet_hours(22, 8, 3));
        assert!(!in_quiet_hours(22, 8, 8));
        assert!(!in_quiet_hours(22, 8, 12));
        assert!(in_quiet_hours(9, 17, 10));
        assert!(!in_quiet_hours(9, 17, 18));
        assert!(!in_quiet_hours(5, 5, 5));
    }

    #[test]
    fn truncation_never_splits_multibyte_and_marks_ellipsis() {
        let text = "一二三四五";
        assert_eq!(truncate_chars(text, 10), text);
        assert_eq!(truncate_chars(text, 3), "一二…");
    }
}
