//! The `env` block of the user's own Claude Code settings.
//!
//! A titling run starts the CLI with `--setting-sources ""`, so the CLI reads
//! no settings file at all. A user whose Claude Code authenticates through
//! the `env` block of their settings — a gateway's `ANTHROPIC_BASE_URL` with
//! its `ANTHROPIC_AUTH_TOKEN` — has no credentials in that run: the CLI comes
//! back "Not logged in", and the chat is named after the prompt's first words
//! instead (a Chinese prompt becomes a pinyin branch name).
//!
//! Only the environment is read here. The rest of the settings (hooks,
//! plugins, permissions) stay out of a run that only names a chat.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The settings files, in the order the CLI merges them: the user's own,
/// then the user's local overrides.
const SETTINGS_FILES: [&str; 2] = ["settings.json", "settings.local.json"];

/// The environment the user's Claude Code settings declare.
///
/// A run's own environment wins over the process environment for the config
/// dir, the way the rest of the harness resolves it.
pub(super) fn env_for(run_env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let root = config_root(run_env);
    let mut env = BTreeMap::new();
    for name in SETTINGS_FILES {
        env.extend(env_in_file(&root.join(name)));
    }
    env
}

/// The `env` block of one settings file. Strings only: a number or an object
/// in the block is not a variable this process can export.
fn env_in_file(path: &Path) -> BTreeMap<String, String> {
    let Ok(bytes) = std::fs::read(path) else {
        return BTreeMap::new();
    };
    let Ok(settings) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return BTreeMap::new();
    };
    let Some(block) = settings.get("env").and_then(|block| block.as_object()) else {
        return BTreeMap::new();
    };
    block
        .iter()
        .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_string())))
        .collect()
}

/// Where the CLI keeps its settings: `CLAUDE_CONFIG_DIR`, else `~/.claude`.
fn config_root(run_env: &BTreeMap<String, String>) -> PathBuf {
    let var = |name: &str| {
        run_env
            .get(name)
            .map(OsString::from)
            .or_else(|| std::env::var_os(name))
    };
    var("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::executable::home_or_current_dir().join(".claude"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, body: &str) {
        std::fs::write(dir.join(name), body).unwrap();
    }

    #[test]
    fn the_settings_environment_is_read_from_both_files() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "settings.json",
            r#"{"env": {"ANTHROPIC_BASE_URL": "http://127.0.0.1:8080", "COUNT": 3}}"#,
        );
        write(
            dir.path(),
            "settings.local.json",
            r#"{"env": {"ANTHROPIC_AUTH_TOKEN": "magpie"}}"#,
        );
        let env = env_for(&BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".to_string(),
            dir.path().display().to_string(),
        )]));
        assert_eq!(
            env.get("ANTHROPIC_BASE_URL").map(String::as_str),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(
            env.get("ANTHROPIC_AUTH_TOKEN").map(String::as_str),
            Some("magpie")
        );
        // A number is not a variable this process can export.
        assert!(!env.contains_key("COUNT"));
    }

    #[test]
    fn a_settings_file_without_an_environment_reads_as_nothing() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "settings.json", r#"{"model": "sonnet"}"#);
        write(dir.path(), "settings.local.json", "not json at all");
        let env = env_for(&BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".to_string(),
            dir.path().display().to_string(),
        )]));
        assert!(env.is_empty());
    }
}
