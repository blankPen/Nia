//! Bot 长期记忆服务：结构化记住 / 召回 / 编辑 / 忘记 / 候选转正 / 定期整理。
//!
//! Markdown 文件（`MEMORY.md` 与 `memory/<topic>.md`）仍是正文真源；账本里的
//! `bot_memory_meta` 保存类型、范围、置顶、置信度与使用统计。检索用本地
//! BM25 索引，按预算（默认 1200 token）渲染进尾注，并记录召回原因与使用次数。

use std::collections::{HashMap, HashSet};

use chrono::{Duration, Utc};
use nia_bot::{
    Bot, BotFiles, HistoryEntry, MemoryCandidate, MemoryIndex, MemoryKind, MemoryLine, MemoryMeta,
    MemoryReview, RecallMeta, RecallOptions, TaskSummaryRecord, TicketStatus,
    estimate_memory_tokens, memory_id, render_recalled,
};
use serde::{Deserialize, Serialize};

use crate::EngineError;

use super::BotDeps;

pub const DEFAULT_RECALL_TOP_K: usize = 6;
pub const DEFAULT_RECALL_BUDGET: u32 = 1200;
/// 低置信度且长期未用的自动记忆，整理时移入 archive。
pub const STALE_AFTER_DAYS: i64 = 45;

fn today() -> String {
    nia_proto::local_time::local_date(Utc::now())
}

fn store_err(error: nia_bot::StoreError) -> EngineError {
    EngineError::Other(format!("memory store: {error}"))
}

fn file_err(error: nia_bot::FileError) -> EngineError {
    EngineError::Other(error.to_string())
}

/// 界面/工具使用的一条记忆视图。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntryView {
    pub id: String,
    pub text: String,
    pub at: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    pub kind: String,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
    pub pinned: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<String>,
    pub use_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ConsolidateReport {
    pub duplicates_archived: usize,
    pub stale_archived: usize,
    pub task_summaries: usize,
}

impl ConsolidateReport {
    pub fn total(&self) -> usize {
        self.duplicates_archived + self.stale_archived + self.task_summaries
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MemoryPatch {
    pub text: Option<String>,
    pub kind: Option<String>,
    pub scope: Option<String>,
    pub pinned: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct RememberParams {
    pub text: String,
    pub topic: Option<String>,
    pub kind: Option<MemoryKind>,
    pub scope: Option<String>,
    pub pinned: bool,
    pub evidence: Vec<String>,
    /// 写历史用的操作者：`owner` / `tool` / `bot-memory` / `consolidate`。
    pub by: String,
    pub source: String,
    pub confidence: Option<f32>,
    pub source_ticket: Option<String>,
}

impl RememberParams {
    pub fn owner(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            topic: None,
            kind: None,
            scope: None,
            pinned: false,
            evidence: Vec::new(),
            by: "owner".into(),
            source: "owner".into(),
            confidence: Some(1.0),
            source_ticket: None,
        }
    }

    pub fn tool(text: impl Into<String>, evidence: Vec<String>) -> Self {
        Self {
            text: text.into(),
            topic: None,
            kind: None,
            scope: None,
            pinned: false,
            evidence,
            by: "tool".into(),
            source: "tool".into(),
            confidence: Some(0.95),
            source_ticket: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RememberResult {
    pub stored: bool,
    pub id: String,
    pub kind: String,
    pub scope: String,
}

#[derive(Debug, Clone)]
pub struct RecallOutcome {
    pub rendered: String,
    pub ids: Vec<String>,
    pub reasons: HashMap<String, String>,
    pub tokens: u32,
    pub candidates: usize,
}

fn is_pointer(line: &MemoryLine) -> bool {
    line.source == "topic" && line.text.contains("→ memory/")
}

/// 没有元数据的手写/旧记忆，按文本与来源猜一个类型。
pub fn infer_kind(text: &str, source: &str) -> MemoryKind {
    let lower = text.to_lowercase();
    let user = source == "owner" || source == "user";
    if user
        && ["偏好", "喜欢", "不喜欢", "回复", "风格", "习惯", "prefer"]
            .iter()
            .any(|word| lower.contains(word))
    {
        return MemoryKind::Preference;
    }
    if ["验证", "测试", "test", "cargo ", "npm ", "pnpm ", "vitest", "pytest", "lint", "check"]
        .iter()
        .any(|word| lower.contains(word))
    {
        return MemoryKind::Verification;
    }
    if ["失败", "报错", "错误", "坑", "不要", "避免", "failure", "error"]
        .iter()
        .any(|word| lower.contains(word))
    {
        return MemoryKind::FailurePattern;
    }
    if ["规则", "规范", "必须", "禁止", "项目", "rule", "convention"]
        .iter()
        .any(|word| lower.contains(word))
    {
        return MemoryKind::ProjectRule;
    }
    if ["架构", "目录", "模块", "入口", "architecture", "crate", "structure"]
        .iter()
        .any(|word| lower.contains(word))
    {
        return MemoryKind::Architecture;
    }
    MemoryKind::Workflow
}

fn default_scope(kind: MemoryKind) -> String {
    match kind {
        MemoryKind::Preference => "private".into(),
        _ => "global".into(),
    }
}

fn valid_scope(scope: &str) -> bool {
    scope == "global" || scope == "private" || scope.starts_with("project:")
}

fn meta_map(deps: &BotDeps, bot_id: &str) -> HashMap<String, MemoryMeta> {
    deps.bot
        .store()
        .memory_metas(bot_id)
        .unwrap_or_default()
        .into_iter()
        .map(|meta| (meta.memory_id.clone(), meta))
        .collect()
}

/// 当前活跃的记忆条目（已应用元数据，过滤掉 topic 指针行）。
pub fn entries(deps: &BotDeps, bot: &Bot) -> Result<Vec<MemoryEntryView>, EngineError> {
    let files = BotFiles::new(deps.bot.folder(&bot.folder));
    let metas = meta_map(deps, &bot.id);
    let now = Utc::now();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for line in files.all_memory_lines() {
        if is_pointer(&line) {
            continue;
        }
        let id = memory_id(&line.text);
        if !seen.insert(id.clone()) {
            continue;
        }
        let meta = metas.get(&id);
        if meta.is_some_and(|meta| !meta.is_active()) {
            continue;
        }
        let kind = meta.and_then(|meta| meta.kind).unwrap_or_else(|| infer_kind(&line.text, &line.source));
        let scope = meta
            .and_then(|meta| meta.scope.clone())
            .unwrap_or_else(|| default_scope(kind));
        let project = scope.strip_prefix("project:").map(str::to_string);
        let use_count = meta.map(|meta| meta.use_count).unwrap_or(0);
        let last_used_at = meta
            .and_then(|meta| meta.last_used_at.or(meta.created_at))
            .map(|at| at.to_rfc3339());
        let _ = now;
        out.push(MemoryEntryView {
            id,
            text: line.text,
            at: line.at,
            source: line.source,
            topic: line.topic,
            kind: kind.as_str().to_string(),
            scope,
            confidence: meta.and_then(|meta| meta.confidence),
            pinned: meta.is_some_and(|meta| meta.pinned),
            status: meta.map(|meta| meta.status.clone()).unwrap_or_else(|| "active".into()),
            evidence: meta.map(|meta| meta.evidence.clone()).unwrap_or_default(),
            last_used_at,
            use_count,
            last_reason: meta.and_then(|meta| meta.last_reason.clone()),
            project,
        });
    }
    Ok(out)
}

/// 按预算召回记忆并记录使用统计（不记录正文到日志）。
#[allow(clippy::too_many_arguments)]
pub fn recall(
    deps: &BotDeps,
    bot: &Bot,
    files: &BotFiles,
    query: &str,
    project_keywords: &[String],
    shared: bool,
    top_k: usize,
    budget: u32,
) -> RecallOutcome {
    let metas = meta_map(deps, &bot.id);
    let mut recall_meta = HashMap::new();
    for (id, meta) in &metas {
        recall_meta.insert(
            id.clone(),
            RecallMeta {
                kind: meta.kind,
                scope: meta.scope.clone(),
                pinned: meta.pinned,
                confidence: meta.confidence,
            },
        );
    }
    let index = MemoryIndex::from_files(files);
    let options = RecallOptions {
        top_k,
        min_score: 0.01,
        project_keywords: project_keywords.to_vec(),
        shared,
        meta: recall_meta,
    };
    let hits = index.recall(query, &options);
    let rendered = render_recalled(&hits, budget);
    let tokens = estimate_memory_tokens(&rendered);
    let now = Utc::now();
    let mut ids = Vec::new();
    let mut reasons = HashMap::new();
    for hit in &hits {
        ids.push(hit.id.clone());
        let reason = if hit.reasons.is_empty() {
            "match".to_string()
        } else {
            hit.reasons.join("+")
        };
        reasons.insert(hit.id.clone(), reason.clone());
        if let Err(error) = deps.bot.store().bump_memory_use(&bot.id, &hit.id, now, &reason) {
            tracing::debug!(target: "bot.memory", bot = %bot.id, error = %error, "bump memory use failed");
        }
    }
    tracing::debug!(
        target: "bot.memory",
        bot = %bot.id,
        shared,
        candidates = hits.len(),
        tokens,
        ids = ?ids,
        reasons = ?reasons,
        "memory recalled"
    );
    RecallOutcome {
        rendered,
        ids,
        reasons,
        tokens,
        candidates: hits.len(),
    }
}

/// 记住一条事实（结构化）。重复记住同一句话不移动位置，但会补齐/更新元数据。
pub fn remember(deps: &BotDeps, bot: &Bot, params: RememberParams) -> Result<RememberResult, EngineError> {
    let files = BotFiles::new(deps.bot.folder(&bot.folder));
    let text = params.text.trim().to_string();
    if let Some(scope) = params.scope.as_deref()
        && !valid_scope(scope.trim())
    {
        return Err(EngineError::Other(
            "scope 只能是 global、private 或 project:<项目别名>".into(),
        ));
    }
    let now = Utc::now();
    let line = MemoryLine {
        at: today(),
        text: text.clone(),
        source: params.source.clone(),
        topic: params.topic.clone(),
    };
    let topic = params
        .topic
        .as_deref()
        .map(str::trim)
        .filter(|topic| !topic.is_empty());
    let stored = match topic {
        Some(topic) => files.remember_in_topic(topic, &line).map_err(file_err)?,
        None => files.remember(line).map_err(file_err)?,
    };
    let id = memory_id(&text);
    let mut meta = deps
        .bot
        .store()
        .memory_meta(&bot.id, &id)
        .map_err(store_err)?
        .unwrap_or_else(|| MemoryMeta::new(&bot.id, &id));
    let kind = params
        .kind
        .or(meta.kind)
        .unwrap_or_else(|| infer_kind(&text, &params.source));
    meta.kind = Some(kind);
    meta.scope = params
        .scope
        .map(|scope| scope.trim().to_string())
        .or(meta.scope.take())
        .or_else(|| Some(default_scope(kind)));
    meta.pinned = meta.pinned || params.pinned;
    meta.status = "active".into();
    if !params.evidence.is_empty() {
        for evidence in params.evidence {
            if !meta.evidence.contains(&evidence) {
                meta.evidence.push(evidence);
            }
        }
    }
    if meta.source_ticket.is_none() {
        meta.source_ticket = params.source_ticket;
    }
    if meta.confidence.is_none() {
        meta.confidence = params.confidence.or(Some(if stored { 1.0 } else { 0.95 }));
    }
    if meta.created_at.is_none() {
        meta.created_at = Some(now);
    }
    deps.bot.store().upsert_memory_meta(&meta).map_err(store_err)?;
    if stored {
        files.append_history(&HistoryEntry {
            at: now,
            by: params.by,
            op: "remember".into(),
            line: text.clone(),
            topic: topic.map(str::to_string),
        });
    }
    let scope = meta.scope.clone().unwrap_or_else(|| default_scope(kind));
    Ok(RememberResult {
        stored,
        id,
        kind: kind.as_str().to_string(),
        scope,
    })
}

/// 忘掉一条记忆（按 ID、精确文本或唯一子串查找）。
pub fn forget(deps: &BotDeps, bot: &Bot, needle: &str, by: &str) -> Result<Option<MemoryEntryView>, EngineError> {
    let needle = needle.trim();
    if needle.is_empty() {
        return Err(EngineError::Other("需要记忆 ID 或文本".into()));
    }
    let files = BotFiles::new(deps.bot.folder(&bot.folder));
    let current = entries(deps, bot)?;
    let target = current
        .iter()
        .find(|entry| entry.id == needle)
        .or_else(|| current.iter().find(|entry| entry.text == needle))
        .or_else(|| {
            let matches: Vec<&MemoryEntryView> = current
                .iter()
                .filter(|entry| entry.text.to_lowercase().contains(&needle.to_lowercase()))
                .collect();
            if matches.len() == 1 { matches.into_iter().next() } else { None }
        })
        .cloned();
    let Some(target) = target else {
        return Ok(None);
    };
    let now = Utc::now();
    let removed = files
        .forget_memory_line(&target.text, &today(), by)
        .map_err(file_err)?;
    if removed.is_none() {
        return Ok(None);
    }
    if let Some(mut meta) = deps.bot.store().memory_meta(&bot.id, &target.id).map_err(store_err)? {
        meta.status = "archived".into();
        deps.bot.store().upsert_memory_meta(&meta).map_err(store_err)?;
    }
    files.append_history(&HistoryEntry {
        at: now,
        by: by.to_string(),
        op: "forget".into(),
        line: target.text.clone(),
        topic: target.topic.clone(),
    });
    Ok(Some(target))
}

/// 编辑一条记忆（改文本、类型、范围或置顶）。
pub fn edit(
    deps: &BotDeps,
    bot: &Bot,
    id: &str,
    patch: MemoryPatch,
) -> Result<Option<MemoryEntryView>, EngineError> {
    let files = BotFiles::new(deps.bot.folder(&bot.folder));
    let current = entries(deps, bot)?;
    let Some(entry) = current.iter().find(|entry| entry.id == id).cloned() else {
        return Ok(None);
    };
    let new_text = patch
        .text
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string);
    let mut target_text = entry.text.clone();
    let now = Utc::now();
    if let Some(new_text) = new_text.as_deref()
        && new_text != entry.text
    {
        if current.iter().any(|other| other.id != id && other.text == new_text) {
            return Err(EngineError::Other("已经有一条相同的记忆了".into()));
        }
        files.replace_memory_line(&entry.text, new_text).map_err(file_err)?.ok_or_else(|| {
            EngineError::Other("这条记忆已经不在文件里了，请刷新后再试".into())
        })?;
        target_text = new_text.to_string();
        files.append_history(&HistoryEntry {
            at: now,
            by: "owner".into(),
            op: "edit".into(),
            line: target_text.clone(),
            topic: entry.topic.clone(),
        });
    }
    let new_id = memory_id(&target_text);
    let mut meta = deps
        .bot
        .store()
        .memory_meta(&bot.id, &entry.id)
        .map_err(store_err)?
        .unwrap_or_else(|| MemoryMeta::new(&bot.id, &entry.id));
    if let Some(kind) = patch.kind.as_deref() {
        if kind.trim().is_empty() {
            // 留空表示沿用推断值。
        } else {
            meta.kind = Some(
                MemoryKind::parse(kind)
                    .ok_or_else(|| EngineError::Other(format!("未知的记忆类型：{kind}")))?,
            );
        }
    }
    if let Some(scope) = patch.scope.as_deref() {
        let scope = scope.trim();
        if scope.is_empty() {
            meta.scope = None;
        } else if valid_scope(scope) {
            meta.scope = Some(scope.to_string());
        } else {
            return Err(EngineError::Other(
                "scope 只能是 global、private 或 project:<项目别名>".into(),
            ));
        }
    }
    if let Some(pinned) = patch.pinned {
        meta.pinned = pinned;
    }
    meta.status = "active".into();
    if meta.kind.is_none() {
        meta.kind = Some(infer_kind(&target_text, &entry.source));
    }
    if meta.scope.is_none() {
        meta.scope = Some(default_scope(meta.kind.unwrap_or(MemoryKind::Workflow)));
    }
    meta.bot_id = bot.id.clone();
    meta.memory_id = new_id.clone();
    if new_id != entry.id {
        deps.bot.store().delete_memory_meta(&bot.id, &entry.id).map_err(store_err)?;
    }
    deps.bot.store().upsert_memory_meta(&meta).map_err(store_err)?;
    let after = entries(deps, bot)?;
    Ok(after.into_iter().find(|entry| entry.id == new_id))
}

/// 定期整理：去重归档、低置信长期未用归档、把已完成 Issue 压成任务摘要。
pub fn consolidate(deps: &BotDeps, bot: &Bot) -> Result<ConsolidateReport, EngineError> {
    let files = BotFiles::new(deps.bot.folder(&bot.folder));
    let now = Utc::now();
    let today_text = today();
    let mut report = ConsolidateReport::default();
    // 1. 去重
    let duplicates = files.consolidate_duplicates(&today_text).map_err(file_err)?;
    for line in duplicates {
        report.duplicates_archived += 1;
        let id = memory_id(&line.text);
        if let Some(mut meta) = deps.bot.store().memory_meta(&bot.id, &id).map_err(store_err)? {
            meta.status = "archived".into();
            let _ = deps.bot.store().upsert_memory_meta(&meta);
        }
        files.append_history(&HistoryEntry {
            at: now,
            by: "consolidate".into(),
            op: "dedupe".into(),
            line: line.text,
            topic: line.topic,
        });
    }
    // 2. 低置信、长期未用、非手写的自动记忆归档
    let cutoff = now - Duration::days(STALE_AFTER_DAYS);
    let metas = meta_map(deps, &bot.id);
    let entries = entries(deps, bot)?;
    for entry in entries {
        let manual = entry.source == "owner" || entry.source == "user" || entry.kind == "preference";
        if manual || entry.pinned {
            continue;
        }
        let Some(meta) = metas.get(&entry.id) else { continue; };
        let confidence = meta.confidence.unwrap_or(1.0);
        if confidence >= 0.9 {
            continue;
        }
        let last = meta.last_used_at.or(meta.created_at).unwrap_or(now);
        if last > cutoff {
            continue;
        }
        if files.forget_memory_line(&entry.text, &today_text, "consolidate-stale").map_err(file_err)?.is_some() {
            report.stale_archived += 1;
            let mut archived = meta.clone();
            archived.status = "archived".into();
            let _ = deps.bot.store().upsert_memory_meta(&archived);
            files.append_history(&HistoryEntry {
                at: now,
                by: "consolidate".into(),
                op: "stale-archive".into(),
                line: entry.text,
                topic: entry.topic,
            });
        }
    }
    // 3. 已完成 Issue 的任务摘要（只存账本，不自动注入）
    let existing: HashSet<String> = deps
        .bot
        .store()
        .memory_task_summaries(&bot.id)
        .unwrap_or_default()
        .into_iter()
        .map(|record| format!("{}:{}", record.ticket_id, record.summary))
        .collect();
    if let Ok(tickets) = deps.bot.store().tickets(&bot.id, Some(TicketStatus::Done)) {
        for ticket in tickets {
            let raw = ticket
                .result
                .as_ref()
                .map(|result| result.summary.trim().to_string())
                .filter(|summary| !summary.is_empty())
                .unwrap_or_else(|| ticket.title.clone());
            let summary: String = raw.chars().take(240).collect();
            if existing.contains(&format!("{}:{summary}", ticket.id)) {
                continue;
            }
            deps.bot
                .store()
                .upsert_task_summary(&TaskSummaryRecord {
                    bot_id: bot.id.clone(),
                    ticket_id: ticket.id.clone(),
                    project: ticket.project.alias.clone(),
                    title: ticket.title.clone(),
                    summary,
                    created_at: ticket.updated_at.to_rfc3339(),
                })
                .map_err(store_err)?;
            report.task_summaries += 1;
        }
    }
    if report.total() > 0 {
        tracing::debug!(
            target: "bot.memory",
            bot = %bot.id,
            duplicates = report.duplicates_archived,
            stale = report.stale_archived,
            summaries = report.task_summaries,
            "memory consolidated"
        );
    }
    Ok(report)
}

/// 对全部 Bot 做一遍整理（后台定时调用）。
pub fn consolidate_all(deps: &BotDeps) {
    let bots = match deps.bot.store().bots() {
        Ok(bots) => bots,
        Err(error) => {
            tracing::debug!(target: "bot.memory", error = %error, "list bots for consolidation failed");
            return;
        }
    };
    for bot in bots {
        if let Err(error) = consolidate(deps, &bot) {
            tracing::debug!(target: "bot.memory", bot = %bot.id, error = %error, "consolidate failed");
        }
    }
}

/// 持久化前，把候选记忆对应的项目范围算出来。
fn candidate_scope(deps: &BotDeps, candidate: &MemoryCandidate) -> String {
    if candidate.kind == MemoryKind::Preference {
        return "private".into();
    }
    let alias = candidate
        .source_ticket
        .as_deref()
        .and_then(|ticket_id| deps.bot.store().ticket(ticket_id).ok().flatten())
        .map(|ticket| ticket.project.alias)
        .filter(|alias| !alias.trim().is_empty());
    match alias {
        Some(alias) => format!("project:{alias}"),
        None => "global".into(),
    }
}

/// 从完成的 worker 结果里提取低风险、可复用的验证事实。只接受像「验证命令」
/// 的检查项，排除临时路径、密钥与一次性命令；与已有记忆/候选去重。
pub fn propose_from_result(
    deps: &BotDeps,
    ticket: &nia_proto::bot::Ticket,
    result: &nia_proto::bot::TicketResult,
) {
    let Some(bot) = deps.bot.store().bot(&ticket.bot_id).ok().flatten() else { return; };
    let files = BotFiles::new(deps.bot.folder(&bot.folder));
    let mut known: HashSet<String> = files
        .all_memory_lines()
        .into_iter()
        .map(|line| normalize_fact(&line.text))
        .collect();
    if let Ok(existing) = deps.bot.store().memory_candidates(&ticket.bot_id) {
        for candidate in existing {
            known.insert(normalize_fact(&candidate.fact));
        }
    }
    let mut proposed = 0usize;
    for check in result.checks.iter() {
        if proposed >= 8 {
            break;
        }
        let Some(command) = durable_check(check) else { continue; };
        let fact = format!("项目验证命令通过：{command}");
        if fact.chars().count() > 500 {
            continue;
        }
        let key = normalize_fact(&fact);
        if !known.insert(key) {
            continue;
        }
        let mut evidence = vec![format!("ticket:{}", ticket.id)];
        if !ticket.project.alias.trim().is_empty() {
            evidence.push(format!("project:{}", ticket.project.alias));
        }
        let candidate = MemoryCandidate {
            id: format!("mem_{}", uuid::Uuid::new_v4()),
            bot_id: ticket.bot_id.clone(),
            source_ticket: Some(ticket.id.clone()),
            kind: MemoryKind::Verification,
            fact,
            evidence,
            confidence: 0.92,
            sensitive: false,
            review: MemoryReview::Pending,
            created_at: Utc::now(),
        };
        let Ok(inserted) = deps.bot.store().add_memory_candidate(&candidate) else { continue; };
        if !inserted {
            continue;
        }
        proposed += 1;
        if candidate.may_auto_accept() {
            if let Err(error) = accept_candidate(deps, &candidate, None) {
                tracing::debug!(target: "bot.memory", error = %error, "auto-accept memory candidate failed");
            }
        }
    }
}

fn normalize_fact(text: &str) -> String {
    text.trim()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(['。', '.', '!', '！', '?', '？', ';', '；'])
        .to_string()
}

/// 判断一条 check 是否是值得长期记住的验证命令。
fn durable_check(check: &str) -> Option<String> {
    let check = check.trim();
    let command = check
        .strip_suffix(": passed")
        .or_else(|| check.strip_suffix(": ok"))
        .unwrap_or(check)
        .trim()
        .trim_start_matches('$')
        .trim();
    if command.chars().count() < 3 || command.chars().count() > 180 {
        return None;
    }
    if command.contains('\n') || command.contains('\r') || command.contains('\0') {
        return None;
    }
    let lower = command.to_lowercase();
    for bad in [
        "token", "secret", "password", "api_key", "apikey", "bearer", "/tmp/", "/var/folders",
        "$tmpdir", "mktemp", "://", "curl ", "wget ", "export ",
    ] {
        if lower.contains(bad) {
            return None;
        }
    }
    let verify_words = [
        "test", "check", "lint", "build", "typecheck", "tsc", "pytest", "vitest", "jest",
        "cargo ", "go test", "npm ", "pnpm ", "yarn ", "bun ", "make ", "gradle", "mvn ",
        "dotnet ", "swift test", "xcodebuild", "nextest",
    ];
    if !verify_words.iter().any(|word| lower.contains(word)) {
        return None;
    }
    Some(command.to_string())
}

pub fn accept_candidate(
    deps: &BotDeps,
    candidate: &MemoryCandidate,
    topic: Option<&str>,
) -> Result<bool, EngineError> {
    let Some(stored) = deps.bot.store().memory_candidate(&candidate.id).map_err(store_err)? else {
        return Ok(false);
    };
    if stored.bot_id != candidate.bot_id || stored.review != MemoryReview::Pending {
        return Ok(false);
    }
    let Some(bot) = deps.bot.store().bot(&stored.bot_id).map_err(store_err)? else {
        return Ok(false);
    };
    let files = BotFiles::new(deps.bot.folder(&bot.folder));
    let fact = stored.fact.trim().to_string();
    let duplicate = files
        .all_memory_lines()
        .iter()
        .any(|line| !is_pointer(line) && line.text.trim() == fact);
    if duplicate {
        let _ = deps.bot.store().set_memory_review(&candidate.id, MemoryReview::Accepted);
        return Ok(false);
    }
    let scope = candidate_scope(deps, &stored);
    let params = RememberParams {
        text: fact.clone(),
        topic: topic.map(str::to_string),
        kind: Some(stored.kind),
        scope: Some(scope),
        pinned: false,
        evidence: stored.evidence.clone(),
        by: "bot-memory".into(),
        source: stored
            .source_ticket
            .clone()
            .map(|ticket| format!("ticket:{ticket}"))
            .unwrap_or_else(|| "candidate".into()),
        confidence: Some(stored.confidence),
        source_ticket: stored.source_ticket.clone(),
    };
    let stored_ok = remember(deps, &bot, params)?.stored;
    if stored_ok {
        let _ = deps.bot.store().set_memory_review(&candidate.id, MemoryReview::Accepted);
        files.append_history(&HistoryEntry {
            at: Utc::now(),
            by: "bot-memory".into(),
            op: "accept-candidate".into(),
            line: fact,
            topic: topic.map(str::to_string),
        });
    }
    Ok(stored_ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durable_check_only_keeps_verification_commands() {
        assert_eq!(
            durable_check("cargo test -p nia-bot --lib memory: passed").as_deref(),
            Some("cargo test -p nia-bot --lib memory")
        );
        assert!(durable_check("git status: passed").is_none());
        assert!(durable_check("cat /tmp/foo: passed").is_none());
        assert!(durable_check("curl http://example.com: passed").is_none());
        assert!(durable_check("API_KEY=secret npm test: passed").is_none());
    }

    #[test]
    fn kind_inference_covers_common_facts() {
        assert_eq!(infer_kind("用户偏好中文回复", "owner"), MemoryKind::Preference);
        assert_eq!(infer_kind("验证命令用 pnpm vitest", "ticket:NIA-1"), MemoryKind::Verification);
        assert_eq!(infer_kind("导出失败先查权限", "owner"), MemoryKind::FailurePattern);
        assert_eq!(infer_kind("架构上分两个 workspace", "owner"), MemoryKind::Architecture);
    }
}
