//! Themes in the window: the colours Nia wears, chosen apart from the
//! template it runs (docs/themes.md). What a theme is, where each kind comes
//! from and how the choice is kept are the shared catalogue's
//! (`nia_theme::catalog`), which the engine's theme tools use too: this is
//! the window's side of it, handing the list to the scripts and doing what
//! the Themes page asks.
//!
//! ```text
//! shared  themes.library   { state, list = { Palette… }, entries = { Entry… }, chosen = { light?, dark? }, warning? }
//!         Entry            { id, name, source = "builtin" | "template" | "imported", variants = { id… },
//!                            template? (its id), made? (from palettes), status? = { ok, message? } }
//! invoke  themes.edit      open the colour editor; its draft lives in themes.preview
//! call    themes.import    path → { entry, variants = { id… }, skipped = { "name: why"… } }, or its error
//! invoke  themes.remove    entry id (a slot it fills is let go)
//! call    themes.rename    { id, name }
//! call    themes.choose    { light?, dark? }: each slot named takes that theme's id, or "" to let it go
//! ```
//!
//! An agent's theme tools write the same files through the engine, which
//! says so (`WatchThemes`): the list is read again, and a theme worn as it
//! changes restyles the window in place. The templates' own themes come
//! from the templates' bridge as they change (`set_templates`), read with
//! its cache.

mod editor;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use serde_json::json;
use nia_theme::CustomThemeLibrary;
pub use nia_theme::catalog::{TemplateTheme, chosen, choice_of, find_builtin, save_choice};
use nia_theme::catalog::{self, describe};
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Shared, Value};

use crate::auth::text;
use crate::plugins::json_value;

/// `work` on a thread of its own, its result once done (none if it panicked):
/// compiling a theme reads and parses files.
async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tell, mut heard) = zgx::task::latest::<T>();
    std::thread::spawn(move || {
        tell.send(work());
    });
    heard.recv().await
}

fn data_dir() -> Option<PathBuf> {
    crate::engine::data_dir()
}

thread_local! {
    /// The main window's library, once installed.
    static LIBRARY: RefCell<Option<Rc<Shared>>> = const { RefCell::new(None) };
    /// The templates' own themes, as their bridge last told them.
    static TEMPLATES: RefCell<Vec<TemplateTheme>> = const { RefCell::new(Vec::new()) };
    /// The engine's word that its theme tools changed something.
    static WATCH: RefCell<Option<crate::engine::rpc::Watch>> = const { RefCell::new(None) };
}

/// The library as the scripts see it, read again from disk.
fn publish() {
    let Some(shared) = LIBRARY.with(|l| l.borrow().clone()) else { return };
    let Some(dir) = data_dir() else { return };
    let (library, warning) = match CustomThemeLibrary::load(&dir) {
        Ok(library) => (library, None),
        Err(error) => (CustomThemeLibrary::default(), Some(error.to_string())),
    };
    let described = TEMPLATES.with(|t| describe(&library, &t.borrow(), &chosen(&dir), warning.as_deref()));
    shared.set(json_value(&described));
}

/// The templates' own themes now (the templates' bridge, as they change):
/// listed again where they changed.
pub fn set_templates(themes: Vec<TemplateTheme>) {
    let changed = TEMPLATES.with(|t| {
        let mut t = t.borrow_mut();
        let changed = *t != themes;
        *t = themes;
        changed
    });
    if changed {
        publish();
    }
}

fn said(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn create_copy(dir: &std::path::Path, draft: &serde_json::Value) -> Result<catalog::Saved, String> {
    let name = draft["name"].as_str().unwrap_or_default();
    catalog::create(dir, name, draft.get("light"), draft.get("dark")).map_err(said)
}

fn save_and_apply(dir: &std::path::Path, draft: &serde_json::Value) -> Result<catalog::Saved, String> {
    let saved = create_copy(dir, draft)?;
    if let Err(error) = catalog::choose(dir, &json!(saved.variants)) {
        // The choice is written atomically. Remove only this new entry on
        // failure, so retrying never produces a second copy.
        catalog::remove(dir, &saved.id).map_err(said)?;
        return Err(said(error));
    }
    Ok(saved)
}

pub fn install(cx: &mut WindowContext, host: &ScriptHost) {
    editor::install(cx, host);
    let shared = Rc::new(host.shared("themes.library", Value::record([("state", Value::from("loading"))])));
    LIBRARY.with(|l| *l.borrow_mut() = Some(shared));
    publish();
    // Each connection to the engine: told when its tools change a theme (and
    // read again at once, for what changed while there was none).
    crate::engine::get().on_connect(|rpc| {
        let watch = rpc.watch("WatchThemes", json!({}), |_| publish());
        WATCH.with(|w| *w.borrow_mut() = Some(watch));
        publish();
    });
    crate::plugins::app_async_action(&host, "themes.import", move |arg| async move {
        let dir = data_dir().ok_or("Themes aren't available right now")?;
        let path = PathBuf::from(text(&arg));
        if path.as_os_str().is_empty() {
            return Err("Choose a theme file or an extension's folder.".into());
        }
        let imported = off_thread(move || catalog::import(&dir, &path).map_err(said)).await.ok_or("The import stopped")??;
        publish();
        Ok(json_value(&json!({ "entry": imported.entry, "variants": imported.variants, "skipped": imported.skipped })))
    });
    crate::plugins::app_action(&host, "themes.remove", move |arg| {
        let Some(dir) = data_dir() else { return };
        if let Err(error) = catalog::remove(&dir, &text(&arg)) {
            eprintln!("nia-zgx: themes: {error}");
        }
        publish();
    });
    crate::plugins::app_async_action(&host, "themes.rename", move |arg| async move {
        let dir = data_dir().ok_or("Themes aren't available right now")?;
        let id = arg.field("id").map(text).unwrap_or_default();
        let name = arg.field("name").map(text).unwrap_or_default();
        catalog::rename(&dir, &id, &name).map_err(said)?;
        publish();
        Ok(Value::Nil)
    });
    crate::plugins::app_async_action(&host, "themes.choose", move |arg| async move {
        let dir = data_dir().ok_or("Themes aren't available right now")?;
        catalog::choose(&dir, &crate::plugins::value_json(&arg)).map_err(said)?;
        publish();
        Ok(Value::Nil)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use serde_json::Value as Json;
    use nia_theme::ThemeVariant;
    use nia_theme::catalog::{Builtin, Choice, Palette, builtin, import, legibility, remove, rename};

    /// A variant's palette, as the window is handed it.
    fn palette(v: &ThemeVariant, entry: &str) -> Json {
        let kind = if v.appearance.is_dark() { "dark" } else { "light" };
        Palette::of(v).to_json(Some((&v.id, &v.name, kind, entry)))
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/tests/fixtures/themes").join(name)
    }

    fn data(name: &str) -> PathBuf {
        crate::test_scratch::dir(std::env::temp_dir().join(format!("zgx-themes-{name}-{}", std::process::id())))
    }

    fn library(dir: &Path) -> CustomThemeLibrary {
        CustomThemeLibrary::load(dir).unwrap()
    }

    #[test]
    fn a_vs_code_theme_with_comments_imports_as_a_palette() {
        let dir = data("import");
        let imported = import(&dir, &fixture("Harbor Night.json")).unwrap();
        assert_eq!(imported.variants.len(), 1, "{imported:?}");
        let described = describe(&library(&dir), &[], &Choice::default(), None);
        let p = described["list"].as_array().unwrap().iter().find(|p| p["entry"] == imported.entry).unwrap();
        assert_eq!(p["kind"], "dark", "type: dark");
        assert_eq!(p["name"], "Harbor Night");
        // The editor's own colours, as the shipping app maps them.
        assert_eq!(p["background"], "#14181f");
        assert_eq!(p["text"], "#d8dee9");
        assert_eq!(p["syntax"].as_array().unwrap().len(), 12);
        assert_eq!(p["syntax"][0], "#5c6773", "comments, from tokenColors");
        assert_eq!(p["syntax"][1], "#c792ea", "keywords");
        let entry = described["entries"].as_array().unwrap().last().unwrap();
        assert_eq!((entry["name"].as_str(), entry["source"].as_str()), (Some("Harbor Night"), Some("imported")));
    }

    #[test]
    fn a_light_theme_is_told_light() {
        let dir = data("light");
        let imported = import(&dir, &fixture("Paper Mill.json")).unwrap();
        let described = describe(&library(&dir), &[], &Choice::default(), None);
        let p = described["list"].as_array().unwrap().iter().find(|p| p["entry"] == imported.entry).unwrap();
        assert_eq!(p["kind"], "light");
    }

    #[test]
    fn an_extension_folder_imports_too() {
        let dir = data("folder");
        let ext = dir.join("harbor-ext");
        std::fs::create_dir_all(ext.join("themes")).unwrap();
        std::fs::copy(fixture("Harbor Night.json"), ext.join("themes/harbor.json")).unwrap();
        std::fs::write(
            ext.join("package.json"),
            r#"{ "name": "harbor-ext", "contributes": { "themes": [{ "label": "Harbor Night", "uiTheme": "vs-dark", "path": "./themes/harbor.json" }] } }"#,
        )
        .unwrap();
        let imported = import(&dir, &ext).unwrap();
        assert_eq!(imported.variants.len(), 1, "{imported:?}");
        assert_eq!(library(&dir).entry(&imported.entry).unwrap().name, "harbor-ext");
    }

    #[test]
    fn imports_rename_and_remove_and_are_kept() {
        let dir = data("keep");
        let first = import(&dir, &fixture("Harbor Night.json")).unwrap();
        let again = import(&dir, &fixture("Harbor Night.json")).unwrap();
        assert_ne!(first.entry, again.entry, "a second import is a second entry");
        rename(&dir, &first.entry, "Harbor").unwrap();
        assert_eq!(library(&dir).entry(&first.entry).unwrap().name, "Harbor");
        let described = describe(&library(&dir), &[], &Choice::default(), None);
        assert!(described["list"].as_array().unwrap().iter().any(|p| p["entry"] == first.entry && p["name"] == "Harbor"));
        assert!(rename(&dir, &first.entry, "  ").is_err());
        assert!(remove(&dir, &first.entry).unwrap());
        assert!(!remove(&dir, &first.entry).unwrap());
        assert_eq!(library(&dir).entries.len(), 1);
    }

    #[test]
    fn a_broken_file_says_what_s_wrong_and_changes_nothing() {
        let dir = data("broken");
        let error = import(&dir, &fixture("Broken.json")).unwrap_err().to_string();
        assert!(error.starts_with("could not parse JSONC theme"), "{error}");
        let missing = import(&dir, &fixture("nowhere.json")).unwrap_err().to_string();
        assert!(missing.starts_with("could not resolve"), "{missing}");
        assert!(library(&dir).entries.is_empty());
    }

    // -- Each theme worn (ui/theme_check_fixture.luau) ---------------------

    use nia_theme::Color;
    use zgx_script::testing::TestApp;

    /// The roles every theme sets (surfaces and glass, text, hairlines,
    /// accent, focus, selection, code and Markdown, diffs, git, statuses, the
    /// composer and the sidebar's rows), on top of whatever else the mapping
    /// writes.
    const ROLES: &[&str] = &[
        "nia.window", "background", "glass.tint", "popover.bg", "surface.sunken", "surface.base", "surface.raised", "surface.overlay",
        "text.primary", "text.secondary", "text.tertiary", "text.disabled", "border", "border.subtle", "border.strong", "nia.edge",
        "hover", "pressed", "selection", "selection.item", "focus.ring", "accent", "accent.hover", "accent.text", "nia.accents.default",
        "danger", "warning", "success", "info", "nia.selected.flat.bg", "nia.selected.bg", "nia.menu.tint", "nia.menu.solid",
        "nia.composer.tint", "nia.composer.solid", "nia.composer.edge", "nia.island.tint", "nia.panel.tint", "nia.field.glass",
        "nia.field.glass_hover",
        "nia.sidebar.tint", "nia.tab.selected", "nia.tab.hover", "nia.settings.tint", "nia.settings.note", "nia.settings.comment",
        "nia.bar.ink", "nia.bar.hover", "nia.bar.pressed", "caption.pressed", "nia.primary.bg", "nia.primary.text",
        "nia.destructive.bg", "nia.destructive.text", "nia.diff.added", "nia.diff.removed", "nia.git.modified",
        "nia.git.added", "nia.git.deleted", "nia.pr.open", "nia.pr.merged", "nia.status.approval", "nia.status.dot.done",
        "nia.status.failed", "nia.tone.accent.ink", "nia.tone.danger.ink", "nia.tone.success.ink", "nia.tone.warning.ink",
        "nia.tone.info.ink", "nia.visual.series.teal",
    ];
    /// Code's and Markdown's roles (nia.syntax.*): all of them.
    const SYNTAX_ROLES: &[&str] = &[
        "text", "keyword", "string", "escape", "regex", "number", "constant", "comment", "function", "macro", "type", "variable",
        "property", "attribute", "label", "operator", "punctuation", "tag", "heading", "link", "url", "emphasis", "strong", "quote",
        "inserted", "deleted", "hunk", "meta",
    ];
    /// Code's quieter roles, read at 3:1 as faint text is.
    const QUIET: &[&str] = &["comment", "url", "punctuation"];

    fn ui() -> PathBuf {
        std::env::var_os("NIA_ZGX_TEST_UI").map(PathBuf::from).unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("ui"))
    }

    struct Rig {
        app: TestApp,
    }

    impl Rig {
        fn new() -> Self {
            let entry = ui().join("theme_check_fixture.luau");
            let app = TestApp::new(|runtime| ScriptHost::new(runtime, entry));
            app.frames(4);
            let keys: Vec<Json> = ROLES.iter().map(|k| json!(k)).chain(SYNTAX_ROLES.iter().map(|k| json!(format!("nia.syntax.{k}")))).collect();
            app.host.shared("theme_check.keys", Value::Nil).set(json_value(&Json::Array(keys)));
            Rig { app }
        }

        fn run(&self, command: &str) -> Json {
            assert!(self.app.host.run_command(command), "no command {command}");
            self.app.frames(3);
            assert!(self.app.host.run_command("read"));
            self.app.frames(2);
            crate::plugins::value_json(&self.app.host.shared("theme_check.report", Value::Nil).signal().with_untracked(Value::clone))
        }

        /// `slots` (`{ light?, dark? }`, palettes) worn, `kind` showing.
        fn wear(&self, slots: &Json, kind: &str) -> Json {
            self.app.host.shared("theme_check.slots", Value::Nil).set(json_value(slots));
            self.app.host.shared("theme_check.kind", Value::Nil).set(Value::from(kind));
            self.run("wear")
        }
    }

    fn color(value: &Json) -> Color {
        let text = value.as_str().unwrap_or_else(|| panic!("not a colour: {value}"));
        text.parse().unwrap_or_else(|_| panic!("not a colour: {text}"))
    }

    /// `#rrggbb` and `#rrggbbff` are one colour.
    fn same(a: &str, b: &str) -> bool {
        let norm = |s: &str| {
            let s = s.to_ascii_lowercase();
            if s.len() == 9 && s.ends_with("ff") { s[..7].to_string() } else { s }
        };
        norm(a) == norm(b)
    }

    fn slots_of(theme: &Builtin) -> Json {
        let mut out = json!({});
        for v in &theme.variants {
            out[if v.appearance.is_dark() { "dark" } else { "light" }] = palette(v, &theme.id);
        }
        out
    }

    #[test]
    fn saving_a_draft_keeps_the_authored_colours_and_leaves_the_window_alone() {
        let dir = data("editor");
        let base = find_builtin("nia").unwrap();
        let before = choice_of(&base);
        save_choice(&dir, &before).unwrap();
        let mut draft = slots_of(&base);
        draft["name"] = json!("潮汐");
        draft["dark"]["text"] = json!("#10101080");
        draft["light"]["ansi"][4] = json!("#036579");
        draft["light"]["pane"] = json!("#f1f4f6");
        draft["light"]["group"] = json!("#ffffff");
        draft["dark"]["popup"] = json!("#273545");
        draft["dark"]["field"] = json!("#152332");
        draft["light"]["info"] = json!("#1c5a76");
        draft["light"]["series"] = json!(["#008482", "#a53c16", "#a43650", "#842eab", "#427b24", "#234cac"]);
        let payload = crate::plugins::value_json(&json_value(&draft));
        let saved = create_copy(&dir, &payload).unwrap();
        assert_eq!(chosen(&dir), before);
        let listed = describe(&library(&dir), &[], &before, None);
        let entries = listed["entries"].as_array().unwrap();
        let entry = entries.iter().find(|e| e["id"] == saved.id).unwrap();
        assert_eq!(entry["made"], true);
        assert_eq!(entry["name"], "潮汐");
        let variants = listed["list"].as_array().unwrap();
        for kind in ["light", "dark"] {
            let copy = variants.iter().find(|p| p["id"] == saved.variants[kind]).unwrap();
            for role in ["text", "ansi", "syntax", "terminal", "pane", "group", "popup", "field", "info", "series"] {
                assert_eq!(copy[role], draft[kind][role]);
            }
        }
        draft["dark"]["text"] = json!("invalid");
        assert!(create_copy(&dir, &draft).is_err());
        assert_eq!(library(&dir).entries.len(), 1);
    }

    #[test]
    fn applying_just_one_scheme_leaves_the_other_alone_and_rolls_back_on_failure() {
        let dir = data("editor-apply");
        let before = choice_of(&find_builtin("github").unwrap());
        save_choice(&dir, &before).unwrap();
        let mut draft = slots_of(&find_builtin("dracula").unwrap());
        draft["name"] = json!("Twilight");
        let applied = save_and_apply(&dir, &draft).unwrap();
        let after = chosen(&dir);
        assert_eq!(after.light, before.light);
        assert_eq!(after.dark.as_ref(), applied.variants.get("dark"));
        draft["dark"]["accent"] = json!("invalid");
        assert!(save_and_apply(&dir, &draft).is_err());
        assert_eq!(chosen(&dir), after);
        assert_eq!(library(&dir).entries.len(), 1);

        // Simulate a choice file that can't be replaced.
        let blocked = data("editor-blocked");
        std::fs::create_dir_all(blocked.join(catalog::CHOICE_FILE)).unwrap();
        draft["dark"]["accent"] = json!("#beeda0");
        assert!(save_and_apply(&blocked, &draft).is_err());
        assert!(library(&blocked).entries.is_empty());
    }

    #[test]
    fn a_saved_nia_draft_keeps_the_native_tokens_except_the_edits() {
        let dir = data("editor-defaults");
        let rig = Rig::new();
        let shared = rig.app.host.shared("themes.library", Value::Nil);
        shared.set(json_value(&catalog::describe_dir(&dir)));
        let mut draft = slots_of(&find_builtin("nia").unwrap());
        draft["name"] = json!("Still Nia");
        for kind in ["light", "dark"] {
            draft[kind]["id"] = json!("draft");
            draft[kind]["inheritNia"] = json!(true);
        }
        let saved = save_and_apply(&dir, &draft).unwrap();
        let listed = catalog::describe_dir(&dir);
        shared.set(json_value(&listed));
        for kind in ["light", "dark"] {
            let native = rig.wear(&json!({}), kind);
            let asked = &native["asked"];
            let listed = listed["list"].as_array().unwrap();
            let p = listed.iter().find(|p| p["id"] == saved.variants[kind]).unwrap();
            assert_eq!(p["inheritNia"], true);
            for (token, field) in [("nia.window", "background"), ("accent", "accent"), ("text.primary", "text")] {
                assert!(same(asked[token].as_str().unwrap(), p[field].as_str().unwrap()), "{kind}: {token}");
            }
            assert_eq!(rig.wear(&draft, kind)["asked"], *asked);
            assert_eq!(rig.wear(&json!({kind: p}), kind)["asked"], *asked);
            let mut edited = draft.clone();
            edited[kind]["accent"] = json!(if kind == "dark" { "#abdeff" } else { "#305060" });
            let recoloured = rig.wear(&edited, kind);
            assert_ne!(recoloured["asked"]["accent"], asked["accent"]);
            for role in ["nia.window", "glass.tint", "nia.composer.solid", "text.secondary", "nia.syntax.keyword"] {
                assert_eq!(recoloured["asked"][role], asked[role], "{kind}: {role}");
            }
        }
    }

    #[test]
    fn native_editor_script_updates_a_separate_owner_and_cancels_without_writing() {
        let owner = TestApp::new(|runtime| ScriptHost::new(runtime, ui().join("themes_fixture.luau")));
        owner.frames(5);
        let dir = data("two-hosts");
        owner.host.shared("themes.library", Value::Nil).set(json_value(&catalog::describe_dir(&dir)));
        assert!(owner.host.run_command("scheme_dark"));
        let read = || {
            owner.frames(6);
            assert!(owner.host.run_command("read"));
            owner.frames(2);
            owner.host.states().into_iter().find(|(key, _)| key == "worn").map(|(_, v)| text(&v)).unwrap()
        };
        let before = read();
        let slots = slots_of(&find_builtin("nia").unwrap());
        let seed = json!({
            "slots": slots, "defaults": slots, "kind": "dark", "locale": "en", "name": "My colours", "preset": false,
        });
        let preview = owner.host.shared("themes.preview", Value::Nil);
        let mut editor = TestApp::new(move |runtime| {
            let host = ScriptHost::new(runtime, ui().join("theme_editor.luau"));
            host.shared("themes.editor", json_value(&seed));
            let send = preview.clone();
            crate::plugins::app_action(&host, "themes.preview", move |v| { send.set(v); });
            crate::plugins::app_action(&host, "close", move |_| { preview.set(Value::Nil); });
            host
        });
        editor.ui.scene.borrow_mut().resize(532., 458.);
        editor.frames(10);
        assert_eq!(read(), before);
        assert!(editor.find("#theme-editor").is_some());
        editor.click("#editor-background");
        let field = "role:textbox \"Hex colour\"";
        editor.fill(field, "#183050");
        assert!(read().contains("theme-dark #183050"));
        editor.fill(field, "#12");
        assert!(read().contains("theme-dark #183050"));
        editor.click("role:radio \"Light\"");
        editor.fill(field, "#efeadd");
        assert!(read().contains("theme-light #efeadd"));
        editor.click("role:switch \"Live preview in main window\"");
        assert_eq!(read(), before);
        editor.click("role:switch \"Live preview in main window\"");
        assert!(read().contains("theme-light #efeadd"));
        editor.click("role:radio \"Smart palette\"");
        editor.frames(8);
        editor.click("#editor-background");
        editor.fill(field, "#dfedf5");
        assert!(read().contains("theme-light #dfedf5"));
        editor.click("role:button \"Undo palette\"");
        assert!(read().contains("theme-light #efeadd"));
        editor.keys("escape");
        assert_eq!(read(), before);
        assert!(library(&dir).entries.is_empty());
    }

    #[test]
    fn explicit_surfaces_and_chart_colours_reach_their_own_roles() {
        let rig = Rig::new();
        let mut slots = slots_of(&find_builtin("gruvbox").unwrap());
        for kind in ["dark", "light"] {
            let before = rig.wear(&slots, kind);
            let (pane, group, popup, field) = if kind == "light" {
                ("#e7eef7", "#fffaff", "#fdfcff", "#e6ecee")
            } else {
                ("#1f2b3b", "#29364a", "#314154", "#121c28")
            };
            let variant = &mut slots[kind];
            variant["pane"] = json!(pane);
            variant["group"] = json!(group);
            variant["popup"] = json!(popup);
            variant["field"] = json!(field);
            variant["series"] = json!(["#008482", "#a53c16", "#a43650", "#842eab", "#427b24", "#234cac"]);
            variant["info"] = json!("#21769a");
            let report = rig.wear(&slots, kind);
            let resolved = &report["resolved"];
            for (token, fill) in [
                ("nia.pane.solid", pane), ("nia.sidebar.solid", pane), ("nia.group.solid", group),
                ("nia.dialog.solid", popup), ("nia.menu.solid", popup), ("nia.palette.solid", popup),
                ("nia.field.bg", field), ("nia.field.control", field), ("nia.check.bg", field),
            ] {
                assert!(same(resolved[token].as_str().unwrap(), fill), "{kind}: {token}");
                assert!(color(&resolved["text.primary"]).contrast(color(&resolved[token])) >= 4.49);
            }
            assert!(color(&resolved["nia.dialog.tint"]).a > color(&resolved["nia.menu.tint"]).a);
            assert_ne!(resolved["nia.field.bg"], resolved["nia.field.hover"]);
            assert_ne!(resolved["nia.field.glass"], resolved["nia.field.glass_hover"]);
            assert_eq!(before["resolved"]["nia.window"], resolved["nia.window"]);
            assert_eq!(before["resolved"]["nia.composer.solid"], resolved["nia.composer.solid"]);
            let source = Palette::from_json(&slots[kind], kind).unwrap();
            for fix in legibility(&source, kind) {
                let role = fix.role.strip_suffix(" ink").map_or_else(|| fix.role.clone(), |tone| format!("nia.tone.{tone}.ink"));
                assert!(same(resolved[&role].as_str().unwrap(), &fix.to), "{kind}: {role}");
            }
            slots[kind]["ansi"] = json!(vec!["#ff6600"; 16]);
            let changed = rig.wear(&slots, kind);
            for role in ["info", "nia.tone.info.ink", "nia.visual.series.sky", "nia.visual.series.teal"] {
                assert_eq!(changed["resolved"][role], resolved[role], "{kind}: {role}");
            }
        }
    }

    #[test]
    fn a_custom_terminal_can_have_a_light_background_in_a_dark_window() {
        let mut slots = slots_of(&find_builtin("gruvbox").unwrap());
        slots["dark"]["terminal"] = json!("#ffffff");
        let report = Rig::new().wear(&slots, "dark");
        let resolved = &report["resolved"];
        let bg = color(&resolved["terminal.background"]);
        assert!(same(resolved["terminal.background"].as_str().unwrap(), "#ffffff"));
        assert_eq!(resolved["nia.terminal.pane"], resolved["terminal.background"]);
        assert!(color(&resolved["terminal.foreground"]).contrast(bg) >= 4.49);
        assert!(color(&resolved["terminal.cursor"]).contrast(bg) >= 2.99);
        let source = Palette::from_json(&slots["dark"], "dark").unwrap();
        for fix in legibility(&source, "dark").iter().filter(|f| f.role.starts_with("terminal.")) {
            assert!(same(resolved[&fix.role].as_str().unwrap(), &fix.to), "{}", fix.role);
        }
        for n in 0..16 {
            let min = if n == 0 || n == 8 { 2.99 } else { 4.49 };
            assert!(color(&resolved[format!("terminal.ansi.{n}")]).contrast(bg) >= min);
        }
    }

    #[test]
    fn every_theme_sets_every_role_and_reads() {
        let rig = Rig::new();
        let mut worn = 0;
        let mut fixes = Vec::new();
        let mut failures = Vec::new();
        for theme in builtin().into_iter().filter(|b| b.id != "nia") {
            let slots = slots_of(&theme);
            for v in &theme.variants {
                let kind = if v.appearance.is_dark() { "dark" } else { "light" };
                let report = rig.wear(&slots, kind);
                let what = format!("{} ({kind})", v.name);
                assert_eq!(report["current"], format!("theme-{kind}"), "{what}: {report}");
                worn += 1;
                let resolved = &report["resolved"];
                let written = report["written"].as_object().unwrap_or_else(|| panic!("{what}: nothing written: {report}"));
                // Every role the mapping promises, and every one it wrote,
                // resolved as written.
                for role in ROLES.iter().map(|r| r.to_string()).chain(SYNTAX_ROLES.iter().map(|s| format!("nia.syntax.{s}"))) {
                    if !written.contains_key(&role) {
                        failures.push(format!("{what}: {role} isn't set"));
                    }
                }
                for (role, value) in written {
                    let got = resolved[role].as_str().unwrap_or("");
                    if got.is_empty() {
                        failures.push(format!("{what}: {role} doesn't resolve"));
                    } else if let Some(hex) = value.as_str().filter(|s| s.starts_with('#'))
                        && !same(hex, got)
                    {
                        failures.push(format!("{what}: {role} wrote {hex}, resolves {got}"));
                    }
                }
                // What follows the accent follows it.
                let accent = color(&resolved["accent"]);
                let ring = color(&resolved["focus.ring"]);
                if (ring.r, ring.g, ring.b) != (accent.r, accent.g, accent.b) {
                    failures.push(format!("{what}: the focus ring isn't the accent's"));
                }
                // Legible: on the window and on a menu.
                let window = color(&resolved["nia.window"]);
                let menu = color(&resolved["nia.menu.solid"]);
                assert_eq!(resolved["nia.diff.sticky.solid"], resolved["nia.window"]);
                assert_eq!(resolved["nia.status.woke"], resolved["nia.tone.warning.ink"]);
                if kind == "light" {
                    assert_eq!(resolved["nia.solid.secondary"], resolved["text.secondary"]);
                    assert_eq!(resolved["nia.solid.tertiary"], resolved["text.tertiary"]);
                }
                let mut check = |role: &str, on: Color, min: f32| {
                    let c = color(&resolved[role]).contrast(on);
                    if c < min - 0.01 {
                        failures.push(format!("{what}: {role} reads {c:.2}:1 (wants {min})"));
                    }
                };
                for under in [window, menu] {
                    check("text.primary", under, 4.5);
                    check("text.secondary", under, 4.5);
                    check("text.tertiary", under, 3.0);
                }
                check("accent", window, 3.0);
                for role in [
                    "nia.diff.added", "nia.diff.removed", "nia.git.modified", "nia.git.added", "nia.git.deleted",
                    "nia.pr.open", "nia.pr.merged", "nia.status.approval", "nia.status.failed", "nia.status.dot.done",
                    "nia.tone.accent.ink", "nia.tone.danger.ink", "nia.tone.success.ink", "nia.tone.warning.ink", "nia.tone.info.ink",
                ] {
                    check(role, window, 4.5);
                }
                for s in SYNTAX_ROLES {
                    check(&format!("nia.syntax.{s}"), window, if QUIET.contains(s) { 3.0 } else { 4.5 });
                }
                check("nia.primary.text", color(&resolved["nia.primary.bg"]), 4.5);
                check("accent.text", accent, 3.0);
                check("nia.destructive.text", color(&resolved["nia.destructive.bg"]), 3.0);
                // The terminal: its text, and its sixteen ANSI colours on the
                // window and a menu (the two of the background's own shade at
                // 3:1, the rest as text). A light theme's white is never
                // white on white.
                for under in [window, menu] {
                    check("terminal.foreground", under, 4.5);
                    for n in 0..16 {
                        let dim = if kind == "dark" { n == 0 || n == 8 } else { n == 7 || n == 15 };
                        check(&format!("terminal.ansi.{n}"), under, if dim { 3.0 } else { 4.5 });
                    }
                }
                // What the window moved is what the engine's tools say it moves.
                let said: std::collections::BTreeSet<String> = legibility(&Palette::of(v), kind).iter().map(|f| format!("{} {} → {}", f.role, f.from, f.to)).collect();
                let moved: std::collections::BTreeSet<String> = report["fixes"].as_array().into_iter().flatten().map(|f| format!("{} {} → {}", f["role"].as_str().unwrap_or(""), f["from"].as_str().unwrap_or(""), f["to"].as_str().unwrap_or(""))).collect();
                if said != moved {
                    failures.push(format!("{what}: the window moved {moved:?}, catalog::legibility says {said:?}"));
                }
                for fix in report["fixes"].as_array().into_iter().flatten() {
                    fixes.push(format!("{what}: {} {} → {} (to {}:1)", fix["role"].as_str().unwrap_or(""), fix["from"].as_str().unwrap_or(""), fix["to"].as_str().unwrap_or(""), fix["min"]));
                }
            }
        }
        let variants: usize = builtin().iter().filter(|b| b.id != "nia").map(|b| b.variants.len()).sum();
        assert_eq!(worn, variants);
        // What was moved from the source to stay legible (the deviations).
        eprintln!("{} inks moved to stay legible:\n{}", fixes.len(), fixes.join("\n"));
        if let Some(path) = std::env::var_os("ZGX_THEME_FIXES") {
            let _ = std::fs::write(path, fixes.join("\n"));
        }
        assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
    }

    #[test]
    fn each_scheme_wears_its_own_slot_and_an_empty_one_is_nia_s() {
        let rig = Rig::new();
        let nia = rig.wear(&json!({}), "dark");
        assert_eq!(nia["names"], json!({ "dark": "theme-dark", "light": "theme-light" }), "the names never change");
        // Gruvbox for light, Tokyo Night for dark: each scheme its own.
        let slots = json!({ "light": palette(find_builtin("gruvbox").unwrap().variant(false).unwrap(), "gruvbox"),
                            "dark": palette(find_builtin("tokyo-night").unwrap().variant(true).unwrap(), "tokyo-night") });
        let light = rig.wear(&slots, "light");
        assert!(same(light["resolved"]["nia.window"].as_str().unwrap(), "#fbf1c7"), "{}", light["resolved"]["nia.window"]);
        let dark = rig.wear(&slots, "dark");
        assert!(same(dark["resolved"]["nia.window"].as_str().unwrap(), "#1a1b26"));
        // One with only a dark theme: light is Nia's, every role as it was.
        let dracula = rig.wear(&slots_of(&find_builtin("dracula").unwrap()), "light");
        assert_eq!(dracula["current"], "theme-light");
        let own_light = rig.wear(&json!({}), "light");
        assert_eq!(dracula["asked"], own_light["asked"], "an empty slot is Nia's");
        assert_ne!(rig.wear(&slots_of(&find_builtin("dracula").unwrap()), "dark")["asked"], nia["asked"]);
    }

    /// The terminal's colours zgx gives a terminal shown in the window, as
    /// hex (each `None` left the user's Ghostty colour).
    fn terminal_colors(rig: &Rig) -> (Option<String>, Vec<Option<String>>) {
        let colors = zgx::terminal::TerminalColors::of(rig.app.ui.theme().root());
        let hex = |c: Option<zgx::scene::Color>| c.map(|zgx::scene::Color(r, g, b, _)| format!("#{r:02x}{g:02x}{b:02x}"));
        (hex(colors.foreground), colors.ansi.iter().map(|c| hex(*c)).collect())
    }

    #[test]
    fn nia_s_own_themes_give_the_terminal_their_colours_dark_light_dark() {
        // Nothing chosen: each scheme wears Nia's own, and the terminal
        // takes Nia's palette's colours (the host's list), never the
        // user's Ghostty ones: a light window's terminal text dark, its
        // whites legible on white.
        let rig = Rig::new();
        let nia = builtin().into_iter().find(|b| b.id == "nia").expect("Nia's own themes");
        let list: Vec<Json> = nia.variants.iter().map(|v| palette(v, "nia")).collect();
        rig.app
            .host
            .shared("themes.library", Value::Nil)
            .set(json_value(&json!({ "state": "ready", "list": list, "entries": [], "chosen": {} })));
        let mut seen = Vec::new();
        for kind in ["dark", "light", "dark"] {
            let report = rig.wear(&json!({}), kind);
            assert_eq!(report["current"], format!("theme-{kind}"));
            let v = nia.variant(kind == "dark").unwrap();
            let window = v.colors.background;
            let (foreground, ansi) = terminal_colors(&rig);
            let foreground = foreground.unwrap_or_else(|| panic!("{kind}: no terminal text colour"));
            assert!(same(&foreground, &v.colors.text.to_string()), "{kind}: the terminal's text is the theme's: {foreground}");
            for (n, c) in ansi.iter().enumerate() {
                let c = c.as_ref().unwrap_or_else(|| panic!("{kind}: terminal.ansi.{n} unset"));
                let dim = if kind == "dark" { n == 0 || n == 8 } else { n == 7 || n == 15 };
                let reads = color(&json!(c)).contrast(window);
                assert!(reads >= if dim { 2.99 } else { 4.49 }, "{kind}: terminal.ansi.{n} {c} reads {reads:.2}:1 on {window}");
            }
            seen.push(foreground);
        }
        assert_ne!(seen[0], seen[1], "light's terminal text isn't dark's");
        assert_eq!(seen[0], seen[2], "back in dark, dark's again");
    }

    #[test]
    fn wearing_a_theme_and_going_back_restores_nia_s_colours() {
        let rig = Rig::new();
        for kind in ["dark", "light"] {
            let before = rig.wear(&json!({}), kind);
            let theme = rig.wear(&slots_of(&find_builtin("github").unwrap()), kind);
            assert_ne!(theme["asked"]["text.primary"], before["asked"]["text.primary"], "GitHub's text isn't Nia's");
            assert_ne!(theme["asked"]["nia.syntax.keyword"], before["asked"]["nia.syntax.keyword"]);
            let after = rig.wear(&json!({}), kind);
            assert_eq!(after["asked"], before["asked"], "every role back as Nia's ({kind})");
        }
    }

    /// A field or a select on dark glass (Settings' search, its selects):
    /// a light wash the glass shows through, as Nia's settings select
    /// (settings/widgets.rs `select_fill`, wash 0.06, 0.10 under the
    /// pointer), lifting under the pointer: never the composer's
    /// near-solid `input_glass_bg` (#343438b8 drew a grey box on blue
    /// glass). Nia's own and every palette. Light keeps its white.
    #[test]
    fn a_field_on_dark_glass_is_a_wash_the_glass_shows_through() {
        let rig = Rig::new();
        let mut worn = vec![("Nia".to_string(), rig.wear(&json!({}), "dark"))];
        for theme in builtin().into_iter().filter(|b| b.id != "nia") {
            if let Some(v) = theme.variant(true) {
                worn.push((v.name.clone(), rig.wear(&slots_of(&theme), "dark")));
            }
        }
        for (what, report) in &worn {
            let rest = color(&report["asked"]["nia.field.glass"]);
            let hover = color(&report["asked"]["nia.field.glass_hover"]);
            for (state, c) in [("rest", rest), ("hover", hover)] {
                assert!(c.a <= 0x20, "{what}: a field on glass ({state}) is a wash, not a slab: {c}");
                let ink = (c.r as u32 + c.g as u32 + c.b as u32) / 3;
                assert!(ink >= 0x80, "{what}: a field on glass ({state}) is a wash of the light ink: {c}");
            }
            assert!(hover.a > rest.a, "{what}: it lifts under the pointer: {rest} → {hover}");
        }
        assert!(same(&color(&worn[0].1["asked"]["nia.field.glass"]).to_string(), "#ebebeb0f"));
        let light = rig.wear(&json!({}), "light");
        assert!(same(&color(&light["asked"]["nia.field.glass"]).to_string(), "#ffffff59"), "light's field on glass as it was");
        assert!(same(&color(&light["asked"]["nia.field.glass_hover"]).to_string(), "#ffffffcc"));
    }
}
