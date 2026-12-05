//! What a plugin may do, from what it was allowed: the permissions the
//! engine granted it, and the rules Nia holds it to.
//!
//! zgx keeps no rules between scripts (0.2: every script is equal, and
//! each reaches everything the app's own script does). The rules are the
//! app's, and Nia's are here: what a plugin may read of the app's shared
//! state, what it may change, and which of the app's actions it may call.
//! Each is checked where the request is made: the app's own actions are
//! closed to a plugin (`app_action`), the few it may call read
//! `host.calling_script()` and answer the plugin asking (or refuse it), and
//! the app's transport reads `Body::script()` and holds each plugin to the
//! hosts its manifest named.
//!
//! Plugins place their nodes by selector, anywhere (`elements` names what's
//! there); what they read of Nia comes as records the host keeps for each
//! plugin, holding only what it was allowed (`records`). Each plugin's own
//! calls, messages, records and actions (`plugin.<id>.*`) are its own: the
//! host answers them to that plugin alone, and what it is told lives in the
//! plugin's own state (zgx 0.2: a script's `ui.state` is its own, and the
//! shared state is one store, every script's).

/// Adding anywhere takes ("ui.add"): every contribution before or after
/// an element asks it.
pub const UI_ADD: &str = "nia.ui.add";

/// Adding into a slot whose place gives what only "files.read" reads:
/// a plugin allowed both "ui.add" and "files.read".
pub const UI_ADD_FILES: &str = "nia.ui.add.files";

/// Those slots: Git's, whose places give a checkout's folder, its remote
/// and its commits' authors (`git_branch`, `git_commit`).
pub const FILES_SLOTS: &[&str] = &["git.branch", "git.commit", "git.commit.face", "git.commit.head"];

/// What the app shows every plugin to read and follow. The app writes them
/// (screens/plugins); plugins may read them, and write none.
///
/// (The shared state is one store, every script's: a plugin that names
/// another key of the app's reads it too, and writes it. These are the keys
/// a plugin is *meant* to have; see the note in `plugins/mod.rs`.)
pub const SHARED_READ: &[&str] = &[
    "nia.route",
    "nia.appearance",
    // The locale the app shows (Settings → General → Language): a plugin's
    // own words follow it (the SDK's `nia.t`).
    "nia.locale",
    // The session page's session, as an id (what a record is found by).
    "nia.page_session",
    // Whether the window shows and is in front (the SDK's `nia.window`):
    // work no one would see waits for it.
    "zgx.window.shown",
    "zgx.window.active",
    // Whether the system asks for no transparency (src/transparency.rs):
    // the design system's glass, lent to plugins, turns solid with it.
    "system.reduced_transparency",
    "system.popups_blur",
    // The window's corner radius where it follows the window's state
    // (Windows): the design system's inset cards stay concentric with it.
    "window.corner_radius",
    // How much the desktop blurs behind the window's glass (src/desktop_blur.rs):
    // the design system lent to plugins reads it (ds/material), so a plugin's
    // components tint as the app's do.
    "window.blur",
    // Which OS this window runs on ("macos", "linux", "windows", src/main.rs):
    // the design system lent to plugins reads it (ds/locale, ds/title_bar), so
    // labels like "Reveal in File Manager" match the platform.
    "platform",
];

/// What a plugin may read of Nia's own, and the permission each needs.
/// The app tells the host of them (`nia.gated_set`), and the host keeps
/// them out of the shared state: a plugin reads one only with its
/// permission, and the host answers the plugin asking (`nia.gated`).
pub const SHARED_GATED: &[(&str, &str)] = &[
    ("nia.profile_id", "profile.read"),
    ("nia.session", "sessions.read"),
    ("nia.project", "sessions.read"),
    ("nia.device", "devices"),
    ("nia.devices", "devices"),
    // The draft in the window's composer, for a plugin allowed "draft":
    // `{ session, text, attachments = { { kind, name } } }`, never a path.
    ("nia.draft", "draft"),
];

/// The app's action every plugin may call: `nia.open`, the navigation.
pub const ACTION_OPEN: &str = "nia.open";
/// The app's action a plugin may call to put words in the composer.
pub const ACTION_COMPOSE: &str = "nia.compose.insert";

/// The permission each of the app's actions needs.
pub const ACTIONS: &[(&str, &str)] = &[
    (ACTION_OPEN, "navigate"),
    (ACTION_COMPOSE, "compose"),
];

/// The permission the app's action `action` needs, if it is one of the
/// app's.
pub fn permission_for(action: &str) -> Option<&'static str> {
    ACTIONS.iter().find(|(name, _)| *name == action).map(|(_, permission)| *permission)
}

/// What a plugin allowed "ui.change" may change of the app's own shared
/// state: the sidebar's filter (`{ statuses, by }`, the shell's), for a
/// plugin allowed "ui.change" on the sidebar or its rows (it's one virtual
/// list, so the shell filters its sessions by this instead).
pub const SHARED_WRITE: &str = "sidebar.filter";

/// The selectors a "ui.change" plugin names to be allowed the sidebar's
/// filter.
const SIDEBAR: &[&str] = &["#sidebar", "#shell-sidebar", ".session-row", "hook:sidebar.sessions"];

/// Screens no plugin may replace, whatever it was allowed: allowing
/// happens there (or Settings around it).
pub const NEVER_REPLACED: &[&str] = &["@app/screens/plugins", "@app/screens/shell/settings"];

/// Each plugin's own actions (`plugin.<id>.<name>`).
pub const OWN_ACTIONS: &[&str] = &["result", "ack", "send", "menus", "toast", "problem", "open_tab", "add_page", "github_watch", "github_call", "store_set", "setting_status", "open_url", "notify", "cost", "run", "db", "service_call", "agents", "menu_run", "compose_comment", "draft", "draft_of", "file", "block"];
/// Each plugin's own shared state, to read (`plugin.<id>.<name>`).
pub const OWN_SHARED: &[&str] = &["calls", "inbox", "records", "github", "store", "settings", "locales", "menu_items", "composed", "drafts"];

/// Where plugin `id`'s tabs are drawn, as the SDK places them.
pub fn tab_selector(id: &str) -> String {
    format!(".plugin-tab.plugin-{id}")
}

/// Where plugin `id`'s pages are drawn, as the SDK places them.
pub fn page_selector(id: &str) -> String {
    format!(".plugin-page.plugin-{id}")
}

/// May `module` be replaced by a plugin allowed "ui.replace"? A module of
/// the app's own (`@app/screens/…`), never the screens where allowing
/// happens.
pub fn replaceable(module: &str) -> bool {
    module.starts_with("@app/screens/")
        && !NEVER_REPLACED
            .iter()
            .any(|never| module == *never || module.starts_with(&format!("{never}/")))
}

/// May a plugin allowed "ui.change" be given `target`? Only an element's
/// selector, as zgx reads one: a target naming a module or everything (`*`)
/// is never given (zgx's `OverrideElement` doesn't reach modules anyway); nor
/// Nia's plugin placeholders (`.plugin-…`: a plugin's tabs, pages and the
/// Unverified badge, each plugin's own through "panel.tabs" and
/// "pages.add" alone). The engine refuses such a manifest too
/// (`change_target_problem`); this holds whatever it lists.
pub fn change_target(target: &str) -> bool {
    let trimmed = target.trim();
    if trimmed.is_empty()
        || target.len() > 200
        || target.chars().any(char::is_control)
        // Outside quoted names: a module (`@app/…`), a node's number
        // (`@n`), everything (`*`), a row or nth match.
        || unquoted(target).any(|c| matches!(c, '@' | '*' | '[' | ']' | '~'))
        || zgx_script::driver::parse(target).is_err()
    {
        return false;
    }
    !classes(target).any(|class| class.starts_with("plugin-"))
        && last_id(target).is_none_or(|id| !UNTIL_ZGX_KEEPS_PRIVATE.contains(&id))
}

/// The elements holding a control you decide with (an agent's tool
/// approval, Settings, sign-in in it): replacing or filtering one would
/// take the control with it. zgx 0.2 has no `private` a control could be
/// given — every script reaches every element — so Nia keeps these out of
/// "ui.change" itself. Everything else stays open, these elements' insides
/// included (adding, and changing their other parts).
pub const UNTIL_ZGX_KEEPS_PRIVATE: &[&str] = &[
    "shell",
    "shell-chats",
    "shell-page",
    "shell-settings",
    "settings",
    "settings-nav",
    "settings-page",
    "chat-home",
    "chat-session",
    "chat-composer-dock",
    "chat-composer",
];

/// The id a target's last part names (`#id`, or a bare word), if any.
fn last_id(target: &str) -> Option<&str> {
    let last = target.rsplit(">>").next()?.trim();
    if let Some(rest) = last.strip_prefix('#') {
        return rest.split(|c: char| c.is_whitespace() || c == '[').next();
    }
    let word = last.split(|c: char| c.is_whitespace() || c == '[').next()?;
    let bare = !word.is_empty() && !word.starts_with(['.', '"']) && !word.starts_with("hook:") && !word.starts_with("role:");
    bare.then_some(word)
}

/// `target`'s characters outside its quoted names.
fn unquoted(target: &str) -> impl Iterator<Item = char> + '_ {
    let mut quoted = false;
    target.chars().filter(move |c| {
        if *c == '"' {
            quoted = !quoted;
            return false;
        }
        !quoted
    })
}

/// The class names a target asks for (`.name`), as zgx reads them.
fn classes(target: &str) -> impl Iterator<Item = &str> {
    let mut quoted = false;
    let mut starts = Vec::new();
    for (at, c) in target.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '.' if !quoted => starts.push(at + 1),
            _ => {}
        }
    }
    starts.into_iter().map(move |start| {
        let rest = &target[start..];
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '[' || c == '.')
            .unwrap_or(rest.len());
        &rest[..end]
    })
}

/// May a plugin with these `permissions` and these `change` targets set the
/// sidebar's filter? Only one allowed "ui.change" that named the sidebar
/// (or its rows) may.
pub fn sidebar_filter(permissions: &[String], change: &[String]) -> bool {
    permissions.iter().any(|p| p == "ui.change")
        // (Every target it names is one Nia gives: a `*` or a module beside
        // the sidebar's has it hold nothing.)
        && change.iter().all(|t| change_target(t))
        && change.iter().any(|t| SIDEBAR.contains(&t.as_str()))
}

/// May a plugin with these `permissions` change `target`? Only with
/// "ui.change", and only a target it named (and one Nia's rules allow:
/// `change_target`).
pub fn may_change(permissions: &[String], change: &[String], target: &str) -> bool {
    permissions.iter().any(|p| p == "ui.change")
        && change.iter().any(|t| t == target)
        && change_target(target)
}

/// May a plugin with these `permissions` replace `module`? Only with
/// "ui.replace", and only a module Nia's rules allow (`replaceable`).
pub fn may_replace(permissions: &[String], replace: &[String], module: &str) -> bool {
    permissions.iter().any(|p| p == "ui.replace")
        && replace.iter().any(|m| m == module)
        && replaceable(module)
}

/// The permission a plugin needs to read `key` of the app's shared state,
/// if any (none: every plugin may read it).
pub fn shared_permission(key: &str) -> Option<&'static str> {
    SHARED_GATED.iter().find(|(k, _)| *k == key).map(|(_, p)| *p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn a_plugin_with_nothing_allowed_reaches_nothing() {
        assert!(!may_change(&[], &[], "#titlebar-actions"));
        assert!(!may_replace(&[], &[], "@app/screens/chat"));
        assert!(!sidebar_filter(&[], &[]));
        assert!(!sidebar_filter(&s(&["ui.add"]), &s(&["#sidebar"])));
    }

    #[test]
    fn only_ui_change_changes_and_only_what_it_names() {
        let permissions = s(&["ui.change"]);
        assert!(may_change(&permissions, &s(&[".session-row"]), ".session-row"));
        assert!(!may_change(&permissions, &s(&[".session-row"]), "#titlebar-actions"));
        assert!(!may_change(&s(&["ui.add"]), &s(&[".session-row"]), ".session-row"));
    }

    /// R1 and R8: "ui.change" holds selectors of elements alone, never a
    /// module (`@app/…`), everything, or another plugin's placeholders.
    #[test]
    fn change_holds_elements_never_modules_or_placeholders() {
        for target in [
            "@app/screens/plugins/state",
            " @app/screens/chat",
            "*",
            "",
            "@3",
            ".row[2]",
            ".plugin-tab.plugin-github",
            ".plugin-page",
            "#panel >> .plugin-unverified",
        ] {
            assert!(!change_target(target), "{target}");
        }
        assert!(change_target("#composer-toolbar"));
        assert!(change_target("hook:sidebar.sessions"));
        assert!(change_target("\"Send @ once\""));
    }

    #[test]
    fn replacing_never_reaches_plugins_or_settings_and_never_everything() {
        let permissions = s(&["ui.replace"]);
        assert!(may_replace(&permissions, &s(&["@app/screens/shell/sidebar"]), "@app/screens/shell/sidebar"));
        for module in [
            "@app/screens/plugins",
            "@app/screens/plugins/page",
            "@app/screens/shell/settings",
            "*",
            "@ds/button",
        ] {
            assert!(!may_replace(&permissions, &s(&[module]), module), "{module}");
        }
    }

    #[test]
    fn the_sidebars_filter_is_the_change_of_the_sidebar_alone() {
        assert!(sidebar_filter(&s(&["ui.change"]), &s(&["#sidebar"])));
        assert!(sidebar_filter(&s(&["ui.change"]), &s(&["hook:sidebar.sessions"])));
        assert!(!sidebar_filter(&s(&["ui.change"]), &s(&["#composer-toolbar"])));
        assert!(!sidebar_filter(&s(&["ui.change", "ui.add"]), &s(&["#sidebar", "*"])));
    }

    /// "draft" reads the composer's draft; "compose" alone never does.
    #[test]
    fn only_draft_reads_the_draft() {
        assert_eq!(shared_permission("nia.draft"), Some("draft"));
        assert_eq!(shared_permission("nia.devices"), Some("devices"));
        assert_eq!(shared_permission("nia.session"), Some("sessions.read"));
        assert_eq!(shared_permission("nia.route"), None);
        assert!(!SHARED_READ.contains(&"nia.draft"));
    }

    /// Allowing and claiming a plugin, and installing someone else's
    /// template, are the consent windows' alone: no
    /// other file in the app asks the engine to decide or sign, or names
    /// the actions that do, so nothing the main window runs (plugins and
    /// templates among it) can say yes on your behalf.
    #[test]
    fn only_the_consent_window_decides_or_signs() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut found = Vec::new();
        let mut stack = vec![root.join("src"), root.join("ui")];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    // (Not `.zgx/`: generated types, not the app's own code.)
                    if path.file_name().is_some_and(|n| n != ".zgx") {
                        stack.push(path);
                    }
                    continue;
                }
                let name = path.file_name().unwrap().to_string_lossy().to_string();
                let allowed = matches!(
                    name.as_str(),
                    "consent.rs"
                        | "consent.luau"
                        | "consent_fixture.luau"
                        | "plugins_consent.test.luau"
                        | "grants.rs"
                        // Installing someone else's template: its own window.
                        | "template_consent.rs"
                        | "template_consent.luau"
                        | "template_consent_fixture.luau"
                        | "templates_consent.test.luau"
                );
                if allowed || !(name.ends_with(".rs") || name.ends_with(".luau")) {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                for word in ["DecidePlugin", "SignPlugin", "ReviewPlugin", "ReviewTemplate", "plugins.decide", "plugins.sign", "DecideTemplate", "templates.decide"] {
                    if text.contains(word) {
                        found.push(format!("{word} in {}", path.display()));
                    }
                }
            }
        }
        assert!(found.is_empty(), "only the consent window may decide or sign: {found:?}");
    }
}
