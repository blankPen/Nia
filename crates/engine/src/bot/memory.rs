//! Controlled promotion of memory candidates into Bot files.

use chrono::Utc;

use super::BotDeps;

/// Extract a small, low-risk durable fact from a completed worker result.
/// Volatile identifiers and progress text are deliberately excluded.
pub fn propose_from_result(
    deps: &BotDeps,
    ticket: &nia_proto::bot::Ticket,
    result: &nia_proto::bot::TicketResult,
) {
    for check in result.checks.iter().take(8) {
        let fact = format!("项目验证命令通过：{}", check.trim());
        if fact.len() > 500 { continue; }
        let candidate = nia_bot::MemoryCandidate {
            id: format!("mem_{}", uuid::Uuid::new_v4()),
            bot_id: ticket.bot_id.clone(),
            source_ticket: Some(ticket.id.clone()),
            kind: nia_bot::MemoryKind::Verification,
            fact,
            evidence: vec![format!("ticket:{}", ticket.id)],
            confidence: 0.92,
            sensitive: false,
            review: nia_bot::MemoryReview::Pending,
            created_at: chrono::Utc::now(),
        };
        let Ok(inserted) = deps.bot.store().add_memory_candidate(&candidate) else { continue; };
        if inserted && candidate.may_auto_accept() {
            let _ = accept_candidate(deps, &candidate, None);
        }
    }
}

pub fn accept_candidate(deps: &BotDeps, candidate: &nia_bot::MemoryCandidate, topic: Option<&str>) -> Result<bool, crate::EngineError> {
    let Some(stored) = deps.bot.store().memory_candidate(&candidate.id)? else { return Ok(false); };
    if stored.bot_id != candidate.bot_id || stored.review != nia_bot::MemoryReview::Pending { return Ok(false); }
    let Some(bot) = deps.bot.store().bot(&stored.bot_id)? else { return Ok(false); };
    let files = nia_bot::BotFiles::new(deps.bot.folder(&bot.folder));
    let memory_fact = stored.fact.clone();
    let line = nia_bot::MemoryLine {
        at: nia_proto::local_time::local_date(Utc::now()),
        text: memory_fact.clone(),
        source: stored.source_ticket.unwrap_or_else(|| "candidate".into()),
        topic: topic.map(str::to_owned),
    };
    let stored = match topic.map(str::trim).filter(|topic| !topic.is_empty()) {
        Some(topic) => files.remember_in_topic(topic, &line)
            .map_err(|error| crate::EngineError::Other(error.to_string()))?,
        None => files.remember(line)
            .map_err(|error| crate::EngineError::Other(error.to_string()))?,
    };
    if stored { let _ = deps.bot.store().set_memory_review(&candidate.id, nia_bot::MemoryReview::Accepted); }
    if stored {
        files.append_history(&nia_bot::HistoryEntry {
            at: Utc::now(), by: "bot-memory".into(), op: "accept-candidate".into(),
            line: memory_fact, topic: topic.map(str::to_owned),
        });
    }
    Ok(stored)
}
