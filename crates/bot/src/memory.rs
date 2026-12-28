//! 长期记忆的类型：可审计候选、每条记忆的元数据、任务摘要。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MemoryKind {
    Preference,
    ProjectRule,
    Verification,
    FailurePattern,
    Architecture,
    Workflow,
}

impl MemoryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MemoryKind::Preference => "preference",
            MemoryKind::ProjectRule => "project-rule",
            MemoryKind::Verification => "verification",
            MemoryKind::FailurePattern => "failure-pattern",
            MemoryKind::Architecture => "architecture",
            MemoryKind::Workflow => "workflow",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "preference" => Some(MemoryKind::Preference),
            "project-rule" => Some(MemoryKind::ProjectRule),
            "verification" => Some(MemoryKind::Verification),
            "failure-pattern" => Some(MemoryKind::FailurePattern),
            "architecture" => Some(MemoryKind::Architecture),
            "workflow" => Some(MemoryKind::Workflow),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MemoryReview {
    Pending,
    Accepted,
    Rejected,
    Archived,
}

impl MemoryReview {
    pub fn as_str(self) -> &'static str {
        match self {
            MemoryReview::Pending => "pending",
            MemoryReview::Accepted => "accepted",
            MemoryReview::Rejected => "rejected",
            MemoryReview::Archived => "archived",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "pending" => Some(MemoryReview::Pending),
            "accepted" => Some(MemoryReview::Accepted),
            "rejected" => Some(MemoryReview::Rejected),
            "archived" => Some(MemoryReview::Archived),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryCandidate {
    pub id: String,
    pub bot_id: String,
    pub source_ticket: Option<String>,
    pub kind: MemoryKind,
    pub fact: String,
    pub evidence: Vec<String>,
    pub confidence: f32,
    pub sensitive: bool,
    pub review: MemoryReview,
    pub created_at: DateTime<Utc>,
}

impl MemoryCandidate {
    /// 自动转正需要：不敏感、置信度够高、有可回查的证据、内容像一条短期事实。
    pub fn may_auto_accept(&self) -> bool {
        let fact = self.fact.trim();
        !self.sensitive
            && self.confidence >= 0.9
            && !self.evidence.iter().all(|item| item.trim().is_empty())
            && !fact.is_empty()
            && fact.chars().count() <= 500
    }
}

/// 每条记忆的旁路元数据。Markdown 文件仍是正文真源；这里只保存检索、
/// 整理与界面需要的结构信息，丢了可以从文件行重建默认值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryMeta {
    pub bot_id: String,
    pub memory_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<MemoryKind>,
    /// `global` | `project:<alias>` | `private`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
    #[serde(default)]
    pub pinned: bool,
    /// `active` | `archived`
    #[serde(default = "default_meta_status")]
    pub status: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ticket: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub use_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reason: Option<String>,
}

fn default_meta_status() -> String {
    "active".into()
}

impl MemoryMeta {
    pub fn new(bot_id: impl Into<String>, memory_id: impl Into<String>) -> Self {
        Self {
            bot_id: bot_id.into(),
            memory_id: memory_id.into(),
            kind: None,
            scope: None,
            confidence: None,
            pinned: false,
            status: default_meta_status(),
            evidence: Vec::new(),
            source_ticket: None,
            created_at: None,
            last_used_at: None,
            use_count: 0,
            last_reason: None,
        }
    }

    pub fn is_active(&self) -> bool {
        self.status != "archived"
    }
}

/// 一个完成 Issue 的短摘要。只用于整理与回查，不会在每轮自动注入。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSummaryRecord {
    pub bot_id: String,
    pub ticket_id: String,
    pub project: String,
    pub title: String,
    pub summary: String,
    pub created_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(evidence: Vec<&str>, confidence: f32) -> MemoryCandidate {
        MemoryCandidate {
            id: "m".into(),
            bot_id: "b".into(),
            source_ticket: Some("tk-1".into()),
            kind: MemoryKind::Verification,
            fact: "项目验证命令通过：cargo test".into(),
            evidence: evidence.into_iter().map(str::to_string).collect(),
            confidence,
            sensitive: false,
            review: MemoryReview::Pending,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn sensitive_memory_always_needs_review() {
        let mut candidate = candidate(vec!["e"], 1.0);
        candidate.sensitive = true;
        assert!(!candidate.may_auto_accept());
    }

    #[test]
    fn auto_accept_needs_confidence_and_evidence() {
        assert!(candidate(vec!["ticket:tk-1"], 0.9).may_auto_accept());
        assert!(!candidate(vec![], 0.95).may_auto_accept());
        assert!(!candidate(vec!["  "], 0.95).may_auto_accept());
        assert!(!candidate(vec!["ticket:tk-1"], 0.85).may_auto_accept());
    }

    #[test]
    fn kind_and_review_round_trip_strings() {
        for kind in [
            MemoryKind::Preference,
            MemoryKind::ProjectRule,
            MemoryKind::Verification,
            MemoryKind::FailurePattern,
            MemoryKind::Architecture,
            MemoryKind::Workflow,
        ] {
            assert_eq!(MemoryKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(MemoryReview::parse(MemoryReview::Archived.as_str()), Some(MemoryReview::Archived));
    }
}
