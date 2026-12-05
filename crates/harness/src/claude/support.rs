//! What the Claude Code CLI at hand accepts.
//!
//! The CLI exits on an option it does not know, so a flag is only passed to a
//! CLI that has it. `claude --help` lists the options it takes; the answer is
//! probed once per binary and kept.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// How long the CLI gets to print its help before it is killed.
const HELP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether the CLI at `exe` accepts `--no-session-persistence` ("Don't save
/// sessions to disk; they can't be resumed"). A titling run is a throwaway
/// that never resumes, and the session it would otherwise leave behind is a
/// file in the user's own `~/.claude/projects`.
pub(super) fn accepts_no_session_persistence(exe: &Path) -> bool {
    static PROBED: OnceLock<Mutex<HashMap<PathBuf, bool>>> = OnceLock::new();
    let mut probed = PROBED
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(known) = probed.get(exe) {
        return *known;
    }
    let accepted = probe_help(exe);
    probed.insert(exe.to_path_buf(), accepted);
    accepted
}

/// The CLI's own help, read once. A CLI that will not print it (or does not
/// exist) is taken not to know the option.
fn probe_help(exe: &Path) -> bool {
    let mut child = match std::process::Command::new(exe)
        .arg("--help")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return false,
    };
    let reader = child.stdout.take().map(|mut out| {
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = out.read_to_string(&mut text);
            text
        })
    });
    let deadline = std::time::Instant::now() + HELP_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            // A CLI that hangs on `--help` is one that says nothing.
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    reader
        .and_then(|reader| reader.join().ok())
        .is_some_and(|text| text.contains("--no-session-persistence"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cli_that_says_nothing_knows_no_option() {
        assert!(!accepts_no_session_persistence(Path::new(
            "/nonexistent/claude-that-is-not-there"
        )));
    }

    /// A stand-in for the CLI: it prints what `--help` would print.
    #[cfg(unix)]
    fn fake_cli(dir: &Path, help: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let cli = dir.join("claude");
        std::fs::write(&cli, format!("#!/bin/sh\ncat <<'HELP'\n{help}\nHELP\n")).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        cli
    }

    #[cfg(unix)]
    #[test]
    fn a_cli_that_lists_the_option_knows_it() {
        let dir = tempfile::tempdir().unwrap();
        let cli = fake_cli(
            dir.path(),
            "  --no-session-persistence   Don't save sessions to disk",
        );
        assert!(accepts_no_session_persistence(&cli));
    }

    #[cfg(unix)]
    #[test]
    fn a_cli_that_does_not_list_the_option_does_not_know_it() {
        let dir = tempfile::tempdir().unwrap();
        let cli = fake_cli(dir.path(), "  --print   Print the result and exit");
        assert!(!accepts_no_session_persistence(&cli));
    }
}
