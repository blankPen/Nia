//! Which project a ticket lands in.
//!
//! The choice is deterministic before the model gets a say: a name the Bot
//! used wins, then the Bot's only project, and only when neither applies does
//! anyone have to choose. A name that isn't on the Bot's whitelist is
//! refused outright — the whitelist is the gate, not a suggestion.

use nia_proto::bot::ProjectBinding;

/// A project a ticket could land in, as the Bot sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectCandidate {
    /// The local nickname the Bot may use ("nia", "relay").
    pub alias: String,
    /// The Space the work happens in.
    pub space_id: String,
    /// Where that Space lives on this device.
    pub path: String,
    /// The branch the ticket starts from.
    pub base_branch: String,
    /// Notes about this project (how to test it, how it ships).
    pub instructions: String,
}

impl ProjectCandidate {
    /// The candidate as it looks in a prompt.
    pub fn describe(&self) -> String {
        let mut line = format!("{}（{}）· 基分支 {}", self.alias, self.path, self.base_branch);
        if !self.instructions.is_empty() {
            line.push_str(" · ");
            line.push_str(&self.instructions);
        }
        line
    }
}

/// Where a ticket's project came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectResolution {
    /// Settled: this binding, and why.
    Settled {
        binding: ProjectBinding,
        reason: &'static str,
    },
    /// The Bot named something that isn't on the whitelist.
    NotAllowed {
        requested: String,
        allowed: Vec<String>,
    },
    /// Nothing settled it. Either the Bot picks from the candidates, or a
    /// person answers.
    NeedsChoice {
        candidates: Vec<ProjectCandidate>,
    },
}

impl ProjectResolution {
    /// The binding, when the project is settled.
    pub fn binding(&self) -> Option<&ProjectBinding> {
        match self {
            ProjectResolution::Settled { binding, .. } => Some(binding),
            _ => None,
        }
    }

    /// Whether the project is settled.
    pub fn is_settled(&self) -> bool {
        matches!(self, ProjectResolution::Settled { .. })
    }
}

/// Find a binding by the name the Bot used: an alias (case-insensitive) or a
/// Space id.
pub fn find_binding<'a>(
    bindings: &'a [ProjectBinding],
    requested: &str,
) -> Option<&'a ProjectBinding> {
    let wanted = requested.trim();
    if wanted.is_empty() {
        return None;
    }
    bindings
        .iter()
        .find(|binding| binding.space_id == wanted)
        .or_else(|| {
            bindings
                .iter()
                .find(|binding| binding.alias.eq_ignore_ascii_case(wanted))
        })
        .or_else(|| {
            // A path is a legitimate way to name a project too.
            bindings
                .iter()
                .find(|binding| binding.space_id.eq_ignore_ascii_case(wanted))
        })
}

/// Decide which project a ticket goes to.
///
/// `requested` is whatever the Bot named (alias, Space id or path); `paths`
/// maps a Space id to where it lives, so the candidates can say.
pub fn resolve(
    requested: Option<&str>,
    bindings: &[ProjectBinding],
    paths: &dyn Fn(&str) -> Option<String>,
) -> ProjectResolution {
    let candidates: Vec<ProjectCandidate> = bindings
        .iter()
        .map(|binding| ProjectCandidate {
            alias: binding.alias.clone(),
            space_id: binding.space_id.clone(),
            path: paths(&binding.space_id).unwrap_or_default(),
            base_branch: binding.base_branch.clone(),
            instructions: binding.instructions.clone(),
        })
        .collect();

    if let Some(name) = requested.map(str::trim).filter(|name| !name.is_empty()) {
        return match find_binding(bindings, name) {
            Some(binding) => ProjectResolution::Settled {
                binding: binding.clone(),
                reason: "the Bot named it",
            },
            None => ProjectResolution::NotAllowed {
                requested: name.to_string(),
                allowed: candidates.iter().map(|c| c.alias.clone()).collect(),
            },
        };
    }

    match bindings.len() {
        0 => ProjectResolution::NeedsChoice {
            candidates: Vec::new(),
        },
        1 => ProjectResolution::Settled {
            binding: bindings[0].clone(),
            reason: "it is the only project",
        },
        _ => ProjectResolution::NeedsChoice { candidates },
    }
}

/// Whether a ticket may run in this project: the project's own concurrency
/// cap, when it has one.
pub fn project_allows(
    binding: &ProjectBinding,
    running_for_project: u8,
) -> Result<(), String> {
    match binding.max_concurrent {
        Some(cap) if running_for_project >= cap => Err(format!(
            "{} is already running {} ticket(s) (cap {})",
            binding.alias, running_for_project, cap
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nia_proto::bot::CheckoutMode;

    fn binding(alias: &str, space_id: &str) -> ProjectBinding {
        ProjectBinding {
            space_id: space_id.into(),
            alias: alias.into(),
            base_branch: "main".into(),
            checkout: CheckoutMode::Worktree,
            instructions: String::new(),
            max_concurrent: None,
        }
    }

    fn paths(space_id: &str) -> Option<String> {
        match space_id {
            "space_nia" => Some("/code/nia".into()),
            "space_relay" => Some("/code/relay".into()),
            _ => None,
        }
    }

    #[test]
    fn a_named_alias_settles_the_project() {
        let bindings = vec![binding("nia", "space_nia"), binding("relay", "space_relay")];
        let resolved = resolve(Some("relay"), &bindings, &paths);
        assert!(resolved.is_settled());
        assert_eq!(resolved.binding().unwrap().alias, "relay");
    }

    #[test]
    fn a_space_id_settles_the_project_too() {
        let bindings = vec![binding("nia", "space_nia"), binding("relay", "space_relay")];
        let resolved = resolve(Some("space_relay"), &bindings, &paths);
        assert_eq!(resolved.binding().unwrap().alias, "relay");
    }

    #[test]
    fn a_project_off_the_whitelist_is_refused() {
        let bindings = vec![binding("nia", "space_nia")];
        let resolved = resolve(Some("other-repo"), &bindings, &paths);
        match resolved {
            ProjectResolution::NotAllowed { requested, allowed } => {
                assert_eq!(requested, "other-repo");
                assert_eq!(allowed, vec!["nia".to_string()]);
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_bot_with_one_project_needs_no_asking() {
        let bindings = vec![binding("nia", "space_nia")];
        let resolved = resolve(None, &bindings, &paths);
        assert_eq!(resolved.binding().unwrap().alias, "nia");
    }

    #[test]
    fn a_bot_with_several_projects_gets_candidates_to_choose_from() {
        let bindings = vec![binding("nia", "space_nia"), binding("relay", "space_relay")];
        match resolve(None, &bindings, &paths) {
            ProjectResolution::NeedsChoice { candidates } => {
                assert_eq!(candidates.len(), 2);
                assert!(candidates[0].describe().contains("/code/nia"));
            }
            other => panic!("expected a choice, got {other:?}"),
        }
    }

    #[test]
    fn a_project_cap_stops_the_next_ticket() {
        let mut binding = binding("nia", "space_nia");
        binding.max_concurrent = Some(1);
        assert!(project_allows(&binding, 0).is_ok());
        assert!(project_allows(&binding, 1).is_err());
    }
}
