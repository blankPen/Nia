//! Auditable candidates for long-term Bot memory.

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MemoryReview {
    Pending,
    Accepted,
    Rejected,
    Archived,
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
    pub fn may_auto_accept(&self) -> bool {
        !self.sensitive && self.confidence >= 0.9
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sensitive_memory_always_needs_review() {
        let candidate = MemoryCandidate {
            id: "m".into(),
            bot_id: "b".into(),
            source_ticket: None,
            kind: MemoryKind::Preference,
            fact: "x".into(),
            evidence: vec!["e".into()],
            confidence: 1.0,
            sensitive: true,
            review: MemoryReview::Pending,
            created_at: Utc::now(),
        };
        assert!(!candidate.may_auto_accept());
    }
}
