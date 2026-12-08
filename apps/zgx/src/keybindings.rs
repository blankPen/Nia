//! `keybindings.json`: the person's own shortcuts, in Nia's data dir
//! (`~/.nia` for Nia.app, `.nia-staging` for a development build), as
//! t3code keeps them — a list of rules:
//!
//!   [ { "command": "shell.palette", "key": "cmd+k" },
//!     { "command": "shell.find", "when": "!browserFocus" } ]
//!
//! An entry gives a command the person's own key, its own `when`, or both;
//! a command not in the file keeps Nia's rule. The scripts own what the
//! rules mean and when they apply (ui/screens/shell/keymap.luau); this is
//! only the file: read as they load, and written as Settings → Shortcuts
//! changes a rule, so the file and the app never disagree.
//!
//! zgx keeps Luau from reading a path of its own, so the file is the host's:
//! `ui.call_sync("nia.keybindings.read")` answers `{ exists, broken, rules }`
//! and `ui.invoke("nia.keybindings.write", rules)` writes it (atomically: a
//! file half written is never one the next launch reads). A file that isn't
//! JSON, or isn't a list, is `broken` and the rules it held are Nia's own:
//! the next change writes a good one over it.

use std::path::{Path, PathBuf};

use zgx_script::{ScriptHost, Value};

/// The file in Nia's data dir.
const FILE: &str = "keybindings.json";

/// Where the file is: the data dir this launch's engine has (the same
/// `~/.nia` the person keeps their workspaces in), never one of its own.
pub fn path() -> PathBuf {
    crate::engine::manager::data_dir_now().join(FILE)
}

/// The file as the scripts read it (`nia.keybindings.read`): the rules it
/// holds, whether it is there, and whether it was read (`broken` when it is
/// there and isn't a list of rules).
fn read_at(path: &Path) -> Value {
    let exists = path.is_file();
    let mut broken = false;
    let mut rules: Vec<Value> = Vec::new();
    match std::fs::read_to_string(path) {
        Ok(text) => match Value::from_json(&text) {
            Some(Value::List(items)) => rules.extend(items.iter().cloned()),
            // (Anything else — an object, a string, nothing JSON — is not
            // the list t3code keeps, and Nia's own rules stand.)
            Some(_) | None => broken = true,
        },
        // (No file yet: Nia's own rules, and nothing to say about it.)
        Err(_) => broken = exists,
    }
    if broken {
        eprintln!("nia-zgx: {} is not a list of rules; using Nia's own", path.display());
    }
    Value::record([
        ("exists", Value::Bool(exists)),
        ("broken", Value::Bool(broken)),
        ("rules", Value::List(rules.into())),
    ])
}

/// The rules written to the file (`nia.keybindings.write`), as Settings has
/// them now: the whole file, so a rule set back to Nia's is gone from it.
fn write_at(path: &Path, rules: &Value) -> Result<(), String> {
    if !matches!(rules, Value::List(_)) {
        return Err("not a list of rules".to_owned());
    }
    let Some(dir) = path.parent() else {
        return Err(format!("{} has no directory", path.display()));
    };
    std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    // Its layout, one rule to a line, as a person writing it by hand has it:
    // `to_json`'s is one line for the lot.
    let text = match serde_json::from_str::<serde_json::Value>(&rules.to_json()) {
        Ok(json) => serde_json::to_string_pretty(&json).unwrap_or_else(|_| rules.to_json()),
        Err(_) => rules.to_json(),
    };
    // Written beside it and moved over: a launch reading the file as this
    // writes it reads the whole of one, never half of two.
    let beside = path.with_extension("json.tmp");
    std::fs::write(&beside, format!("{text}\n")).map_err(|error| format!("{}: {error}", beside.display()))?;
    // (Windows' rename won't write over a file that's there.)
    #[cfg(windows)]
    if path.exists() {
        std::fs::remove_file(path).map_err(|error| format!("{}: {error}", path.display()))?;
    }
    std::fs::rename(&beside, path).map_err(|error| format!("{}: {error}", path.display()))
}

/// The scripts' way to the file (ui/screens/shell/keymap.luau): read it, and
/// write it. The app's own scripts alone (a plugin reaches neither).
pub fn install(host: &ScriptHost) {
    install_at(host, &path());
}

fn install_at(host: &ScriptHost, file: &Path) {
    let read = file.to_path_buf();
    crate::plugins::app_function(host, "nia.keybindings.read", move |_| read_at(&read));
    let written = file.to_path_buf();
    crate::plugins::app_action(host, "nia.keybindings.write", move |rules| {
        if let Err(error) = write_at(&written, &rules) {
            eprintln!("nia-zgx: {}: {error}", written.display());
        }
    });
    // Opening the file to edit it by hand (Settings → Shortcuts' button). A
    // file that isn't there yet is made first: opening one that isn't there
    // would show nothing to edit.
    let opened = file.to_path_buf();
    crate::plugins::app_action(host, "nia.keybindings.open", move |_| {
        if !opened.is_file() {
            if let Err(error) = write_at(&opened, &Value::List(Vec::new().into())) {
                eprintln!("nia-zgx: {}: {error}", opened.display());
                return;
            }
        }
        if let Err(error) = open::that_detached(&opened) {
            eprintln!("nia-zgx: {}: {error}", opened.display());
        }
    });
    // Where it is, for Settings → Shortcuts to say (a person writing one by
    // hand has to find it).
    host.shared("nia.keybindings.path", file.display().to_string().as_str());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_is_no_rules() {
        let dir = tempfile::tempdir().unwrap();
        let read = read_at(&dir.path().join(FILE));
        assert_eq!(read.field("exists"), Some(&Value::Bool(false)));
        assert_eq!(read.field("broken"), Some(&Value::Bool(false)));
        assert!(matches!(read.field("rules"), Some(Value::List(items)) if items.is_empty()));
    }

    #[test]
    fn a_files_rules_are_read_as_they_are() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        std::fs::write(&file, r#"[{"command": "shell.palette", "key": "cmd+p", "when": "!browserFocus"}]"#).unwrap();
        let read = read_at(&file);
        assert_eq!(read.field("exists"), Some(&Value::Bool(true)));
        assert_eq!(read.field("broken"), Some(&Value::Bool(false)));
        let Some(Value::List(items)) = read.field("rules") else {
            panic!("not a list")
        };
        assert_eq!(items.len(), 1);
    }

    #[test]
    fn a_file_that_is_not_a_list_of_rules_is_broken() {
        for text in ["{\"shell.palette\": \"cmd+p\"}", "not json at all", ""] {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join(FILE);
            std::fs::write(&file, text).unwrap();
            let read = read_at(&file);
            assert_eq!(read.field("exists"), Some(&Value::Bool(true)), "{text}");
            assert_eq!(read.field("broken"), Some(&Value::Bool(true)), "{text}");
            assert!(matches!(read.field("rules"), Some(Value::List(items)) if items.is_empty()), "{text}");
        }
    }

    #[test]
    fn what_is_written_is_what_is_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("nested").join(FILE);
        let written = Value::from_json(r#"[{"command": "shell.palette", "key": "cmd+p", "when": "!browserFocus"}]"#).unwrap();
        write_at(&file, &written).unwrap();
        let read = read_at(&file);
        assert_eq!(read.field("broken"), Some(&Value::Bool(false)));
        assert_eq!(read.field("rules"), Some(&written));
    }

    #[test]
    fn the_file_is_written_one_rule_to_a_line() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let written = Value::from_json(r#"[{"command": "shell.palette", "key": "cmd+p"}, {"command": "shell.find", "when": "!browserFocus"}]"#).unwrap();
        write_at(&file, &written).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("[\n"), "{text}");
        assert_eq!(text.matches("\"command\"").count(), 2);
        assert!(text.ends_with("\n"), "{text}");
        // (The one written beside it is gone.)
        assert!(!dir.path().join("keybindings.json.tmp").exists());
    }

    #[test]
    fn writing_again_replaces_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let first = Value::from_json(r#"[{"command": "shell.palette", "key": "cmd+p"}]"#).unwrap();
        let second = Value::from_json(r#"[{"command": "shell.find", "when": "!browserFocus"}]"#).unwrap();
        write_at(&file, &first).unwrap();
        write_at(&file, &second).unwrap();
        assert_eq!(read_at(&file).field("rules"), Some(&second));
        assert!(write_at(&file, &first).is_ok());
        assert_eq!(read_at(&file).field("rules"), Some(&first));
    }

    #[test]
    fn anything_but_a_list_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        assert!(write_at(&file, &Value::from("nope")).is_err());
        assert!(!file.exists());
    }

    // The whole way: a file, the host's actions, and the scripts that read
    // it (ui/screens/shell/keymap.luau) — the shell mounted as the app
    // mounts it.
    fn shell_with(file: &Path) -> zgx_script::testing::TestApp {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/shell_fixture.luau");
        let file = file.to_path_buf();
        let app = zgx_script::testing::TestApp::new(|runtime| {
            let host = ScriptHost::new(runtime, path);
            install_at(&host, &file);
            host
        });
        app.ui.scene.borrow_mut().resize(1200., 800.);
        app.frames(30);
        assert_eq!(app.error(), None, "the shell failed");
        app
    }

    fn command_key(app: &zgx_script::testing::TestApp, id: &str) -> Option<String> {
        app.host.commands().get().iter().find(|command| command.id == id).and_then(|command| command.key.clone())
    }

    #[test]
    fn a_files_rules_are_the_scripts_own() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        // (`mod` is t3code's word, read as Nia's `cmd`.)
        std::fs::write(&file, r#"[{"command": "shell.toggle_sidebar", "key": "mod+alt+b"}]"#).unwrap();
        let app = shell_with(&file);
        assert_eq!(command_key(&app, "shell.toggle_sidebar").as_deref(), Some("cmd+alt+b"));
        // (Nia's rule for a command the file leaves out.)
        assert_eq!(command_key(&app, "shell.palette").as_deref(), Some("cmd+k"));
        // (And the person's own rules, as the scripts keep them.)
        let kept = app.host.states().into_iter().find(|(name, _)| name == "nia_keybindings" || name.ends_with("::nia_keybindings"));
        let Some((_, kept)) = kept else {
            panic!("the rules the file gave are not kept")
        };
        assert!(matches!(kept.field("shell.toggle_sidebar"), Some(Value::Map(_))), "{kept:?}");
    }

    #[test]
    fn a_file_with_no_rule_for_a_command_keeps_nia_s() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        std::fs::write(&file, "[]").unwrap();
        let app = shell_with(&file);
        assert_eq!(command_key(&app, "shell.toggle_sidebar").as_deref(), Some("cmd+b"));
        assert_eq!(command_key(&app, "shell.palette").as_deref(), Some("cmd+k"));
    }

    #[test]
    fn a_broken_file_leaves_the_keys_as_nia_has_them() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        std::fs::write(&file, "{\"shell.toggle_sidebar\": \"cmd+alt+b\"}").unwrap();
        let app = shell_with(&file);
        assert_eq!(command_key(&app, "shell.toggle_sidebar").as_deref(), Some("cmd+b"));
    }
}
