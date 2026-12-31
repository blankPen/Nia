//! Versioned working methods proposed from tickets.
//!
//! A candidate has no authority until its owner accepts it. Accepting creates
//! an immutable revision; only the prompt of a new worker attempt carries the
//! current revision. It cannot change permissions, acceptance criteria or the
//! running attempt's instructions.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SkillReview {
    Pending,
    Accepted,
    Rejected,
}

impl SkillReview {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "pending" => Some(Self::Pending),
            "accepted" => Some(Self::Accepted),
            "rejected" => Some(Self::Rejected),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillCandidate {
    pub id: String,
    pub bot_id: String,
    pub name: String,
    pub text: String,
    pub evidence: Vec<String>,
    pub source_ticket: Option<String>,
    pub review: SkillReview,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillRevision {
    pub id: i64,
    pub bot_id: String,
    pub name: String,
    pub revision: u32,
    pub text: String,
    pub candidate_id: String,
    pub created_at: DateTime<Utc>,
}

pub fn validate_candidate(name: &str, text: &str, evidence: &[String]) -> Result<(), &'static str> {
    if name.is_empty()
        || name.len() > 64
        || !name.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
    {
        return Err("skill name must be a short lowercase slug");
    }
    let text = text.trim();
    if !(20..=6000).contains(&text.chars().count()) {
        return Err("skill text must be 20–6000 characters");
    }
    if evidence.iter().all(|item| item.trim().is_empty()) {
        return Err("a skill candidate needs a replayable evidence reference");
    }
    Ok(())
}
