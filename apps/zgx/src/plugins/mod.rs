//! Plugins in the main window. The engine decides what loads: it reads the
//! plugins folder, checks each plugin's signature, keeps what you allowed,
//! and copies each plugin it may run into a snapshot that never changes
//! (`WatchPlugins`). This side only shows it: the plugins it says are on
//! load from their snapshots into zgx (`set_scripts`), so nothing edited
//! runs before the engine has checked it again. A change reloads the
//! window's scripts, keeping their state.
//!
//! zgx 0.2 keeps no rules between scripts: every script is equal, and each
//! reaches everything the app's own script does. What a plugin may do is
//! Nia's own rule (`grants`), held where a request is made: the app's own
//! actions are closed to a plugin (`app_action`), the few it may call answer
//! the script calling them (`host.calling_script()`), the app's transport
//! answers the script that asked (`Body::script()`), and what each plugin is
//! told is its own (`plugin.<id>.*`, in its own state, under a name no other
//! script knows: `slot`).
//!
//! The window itself runs your active template (`live`): Nia's own
//! interface with the template's files on top, in `<data>/templates/.live/`,
//! rewritten as you switch or save and reloaded in place.
//!
//! What plugins reach of Nia, besides the hooks and screens zgx gives
//! them: the app's own state that only an allowed plugin may read
//! (`grants::SHARED_GATED`, kept by the host, asked by `nia.gated`), the two
//! app actions it may call (`grants::ACTIONS`; every other action of the
//! app's is closed to it), and their own calls and actions,
//! `plugin.<id>.*`:
//!
//! - `plugin.<id>.calls` (its own state, read only): what's waiting for
//!   the plugin, an agent's tool calls (from the engine's `ServePluginTools`)
//!   and menu items chosen; the plugin answers each with
//!   `plugin.<id>.result { id, ok, value?, error? }`.
//! - `plugin.<id>.inbox` (its own state, read only): what its copies on your
//!   other devices sent (`WatchPluginChannel`), `{ seq, from, data, at }`,
//!   until it says it heard them (`plugin.<id>.ack(seq)`);
//!   `plugin.<id>.send { to, data }` sends (`PluginSend`).
//! - `plugin.<id>.menus(items)`: its menu items; `plugin.<id>.toast(text)`.
//!
//! The shared state (`ui.shared`) is one store, every script's, in zgx 0.2
//! as in 0.1: a plugin that names a key of the app's (`chat.messages`,
//! `chat.draft`, `account`, …) reads it, and writes it. What the app
//! shows every plugin to read and follow (`grants::SHARED_READ`,
//! screens/plugins) is what it *means* to share; the rest of the app's own
//! state is not closed to a plugin yet. Closing it is a naming problem,
//! not a permission one: the keys the app keeps its own under must be
//! names no plugin can guess (or the store must be per script, which is
//! zgx's to give). Until then, a plugin is as trusted as the one who
//! installed it, as far as the app's own data goes.
//!
//! Allowing a plugin happens in a window of its own (`consent`).

pub mod consent;
pub mod elements;
#[cfg(target_os = "macos")]
pub mod file_events;
#[cfg(windows)]
#[path = "file_events_windows.rs"]
pub mod file_events;
pub mod grants;
pub mod live;
pub mod records;
pub mod surfaces;
pub mod github;
pub mod store;
pub mod commands;
pub mod db;
pub mod settings;
pub mod recovery;
pub mod remote;
pub mod templates;
pub mod retired_themes;
pub mod official;
pub mod tokens;
pub mod looks;
pub mod template_consent;
pub mod preview;
pub mod host_bar;
pub mod locales;
pub mod network;
pub mod plugin_menus;

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use serde_json::{Value as Json, json};
use zgx_desktop::{TaskSpawner, WindowContext, WindowFactory};
use zgx_script::{Script, ScriptHost, Shared, Value};

use crate::auth::text;
use crate::engine::{
    self,
    rpc::{Rpc, Watch},
};

/// How often the templates folder is looked at for a change, where the
/// kernel doesn't say (not macOS or Windows, or its watch couldn't be made). A look
/// that finds nothing changed is a stat of each file, off the UI thread,
/// and composes nothing.
const TEMPLATES_LOOK: Duration = Duration::from_secs(2);
/// How long the main window runs before its launch counts as one that
/// didn't crash.
const LAUNCH_SETTLES: Duration = Duration::from_secs(20);
/// The messages a plugin's inbox holds before the oldest go.
const INBOX: usize = 256;
/// How many of the requests to the app are kept (the app has run every
/// earlier one).
const REQUESTS: usize = 32;
/// The most a menu item's label says.
const LABEL: usize = 60;
/// Plugin ids that are Nia's own.
const RESERVED: &[&str] = &["templates", "nia", "app"];
/// How many of a template's files may fall back in a run before the whole
/// template is set aside (it isn't converging: its root depends on them).
const MOST_FALLBACKS: usize = 12;

pub(crate) fn json_value(json: &Json) -> Value {
    Value::from_json(&json.to_string()).unwrap_or(Value::Nil)
}

pub(crate) fn value_json(value: &Value) -> Json {
    serde_json::from_str(&value.to_json()).unwrap_or(Json::Null)
}

/// A plugin as the engine lists it (the parts this side reads).
#[derive(Clone, Debug, Default)]
pub struct Item {
    pub json: Json,
}

impl Item {
    fn str(&self, key: &str) -> &str {
        self.json[key].as_str().unwrap_or("")
    }
    pub fn id(&self) -> &str {
        self.str("id")
    }
    pub fn name(&self) -> &str {
        let name = self.str("name");
        if name.is_empty() { self.id() } else { name }
    }
    pub fn status(&self) -> &str {
        self.str("status")
    }
    pub fn hash(&self) -> &str {
        self.str("hash")
    }
    fn list(&self, at: &Json) -> Vec<String> {
        at.as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(String::from))
            .collect()
    }
    pub fn permissions(&self) -> Vec<String> {
        self.list(&self.json["permissions"])
    }
    /// The hosts its requests may reach, as its manifest names them (none:
    /// any public address). What the window's requests are held to
    /// (`network`), and the engine's for its service.
    pub fn network_hosts(&self) -> Vec<String> {
        self.list(&self.json["network_hosts"])
    }
    /// Its "ui.change" targets, as its manifest lists them.
    pub fn change(&self) -> Vec<String> {
        self.list(&self.json["ui"]["change"])
    }
    /// Whether it runs, with `permission` among what it was allowed.
    pub fn may(&self, permission: &str) -> bool {
        self.status() == "on" && self.permissions().iter().any(|p| p == permission)
    }
    /// What it loads as, if it runs: its snapshot's entry, as a script of
    /// its own (zgx 0.2: every script is equal, and each reaches
    /// everything the app's own script does — what a plugin may do is
    /// Nia's own rule, held here and at the app's actions).
    pub fn script(&self) -> Option<Script> {
        if self.status() != "on" || RESERVED.contains(&self.id()) {
            return None;
        }
        let snapshot = PathBuf::from(self.json["snapshot"].as_str()?);
        let entry = self.json["entry"].as_str().filter(|e| !e.is_empty()).unwrap_or("init.luau");
        if entry.contains("..") || entry.starts_with('/') {
            return None;
        }
        Some(Script::file(self.id(), snapshot.join(entry)))
    }
}

#[derive(Default)]
struct Calls {
    /// Waiting for the plugin, by id: each call's kind, and what to say back.
    list: Vec<(String, Value)>,
}

#[derive(Default)]
struct Inbox {
    list: Vec<Value>,
    seq: u64,
}

/// A plugin's storage: what it holds (`plugin.<id>.store`).
type Store = serde_json::Map<String, Json>;

/// A plugin's GitHub: its `plugin.<id>.github` and the watches behind it,
/// by session.
#[derive(Default)]
struct Gh {
    prs: serde_json::Map<String, Json>,
    watches: github::Watches<Watch>,
}

/// How long Settings → Plugins waits for what asked it to settle: past the
/// launch (its first publish), then a moment.
const PAGE_SETTLE_LAUNCH: std::time::Duration = std::time::Duration::from_millis(1500);
const PAGE_SETTLE: std::time::Duration = std::time::Duration::from_millis(200);

pub struct Bridge {
    host: ScriptHost,
    /// A publish of Settings → Plugins on its way (`publish_page`), and
    /// whether one has been made.
    page_due: Cell<bool>,
    page_published: Cell<bool>,
    /// Where each plugin's requests may go, as its manifest names them.
    network: network::Network,
    windows: WindowFactory,
    page: Shared,
    menus: Shared,
    requests: Shared,
    request_list: RefCell<Vec<Value>>,
    request_seq: Cell<u64>,
    state: Cell<&'static str>,
    items: RefCell<Vec<Item>>,
    dirs: RefCell<Option<(PathBuf, PathBuf)>>,
    /// What zgx loads now (plugins, then the templates' own).
    loaded: RefCell<Vec<Script>>,
    /// The ids whose `plugin.<id>.*` are registered.
    exposed: RefCell<HashSet<String>>,
    /// The app's own state that only an allowed plugin may read
    /// (`grants::SHARED_GATED`): kept here and not in the shared state
    /// (zgx 0.2: the shared state is one store, every script's).
    gated: RefCell<HashMap<String, Value>>,
    /// What changed of it, so those reading it hear.
    gated_tick: Shared,
    calls: RefCell<HashMap<String, Calls>>,
    inbox: RefCell<HashMap<String, Inbox>>,
    item_menus: RefCell<BTreeMap<String, Vec<Value>>>,
    toasted: RefCell<HashMap<String, Instant>>,
    /// What was said once this run: a signing key's notice (`key-notice:<id>`),
    /// and a template package whose window opened as it arrived
    /// (`template:<name>`: no notice for it as well).
    told: RefCell<HashSet<String>>,
    /// `<data>/templates`, as the engine's data dir says (from its config).
    templates_root: Option<PathBuf>,
    /// What `.live` holds now.
    overlay: RefCell<live::Overlay>,
    /// What `.live` was laid down from: a look that finds the same composes
    /// nothing.
    laid: RefCell<live::Laid>,
    /// A look is on its way (its file work off this thread); another asked
    /// meanwhile runs once it's done.
    looking: Cell<bool>,
    look_again: Cell<bool>,
    /// The app itself switched templates (its Templates page, the host's
    /// menu): the next switch a look finds is yours, and isn't noticed.
    chose: Cell<bool>,
    /// Whether the active template is trusted (preview.rs), as of its id,
    /// its files' stamp and the approvals file's.
    trust: RefCell<Option<live::Judged>>,
    /// A template's files that failed (`<id>:<rel>`, by the file as it stood),
    /// Nia's showing in their place until they change.
    failed_files: RefCell<recovery::Failures>,
    /// Templates set aside whole (by id, as their files were), until edited.
    broken: RefCell<recovery::Failures>,
    /// How many files fell back, by template, this run.
    fallbacks: RefCell<HashMap<String, usize>>,
    /// The templates page's data (screens/templates).
    templates_page: Shared,
    /// Plugins that failed, kept out until they change.
    failed_plugins: RefCell<recovery::Failures>,
    ui: zgx::widgets::WeakUi,
    /// Templates' theme files, read once a change (their previews).
    looks: looks::Cache,
    /// Each plugin's records (`records`), and what keeps them up to date.
    records_effect: RefCell<Option<zgx::reactive::Effect>>,
    /// What each plugin's nodes couldn't do, by plugin: as of which version,
    /// and in words ("Focus timer needs a session, but it's in the title bar").
    problems: RefCell<HashMap<String, (String, String)>>,
    /// Each plugin's pages (`add_page`), in the order added, and the list
    /// the sidebar draws (`plugins.pages`).
    pages: RefCell<BTreeMap<String, Vec<Json>>>,
    pages_shared: Shared,
    /// The main window's view, for zgx's report of what's in it.
    view: RefCell<Option<zgx::compose::ViewHandle>>,
    /// Each plugin's GitHub ("github", lent by proxy): what it hears of the
    /// sessions it shows, and the engine's watches of them (`github`).
    gh: RefCell<HashMap<String, Gh>>,
    /// Each plugin's storage (`nia.store`): its `plugin.<id>.store` and
    /// what it holds, kept in `<data>/plugins/.storage/<id>.json`.
    stores: RefCell<HashMap<String, Store>>,
    /// Each plugin's settings (`settings`): what it declares and what you
    /// set; the list Settings draws a page of each from
    /// (`plugins.settings`, the app's alone), and each plugin's values
    /// (`plugin.<id>.settings`, its own, read only).
    settings: RefCell<settings::Book>,
    settings_list: Shared,
    /// The main window's dialogs (a folder setting's).
    dialogs: zgx_desktop::FileDialogs,
    /// What building each plugin's nodes costs, as its SDK last said.
    costs: RefCell<HashMap<String, Json>>,
    /// Has the templates folder looked at (and watched) again, as it moves.
    rewatch: RefCell<Option<zgx::task::LatestSender<()>>>,
    tasks: TaskSpawner,
    watches: RefCell<Vec<crate::engine::rpc::SetUpWatch>>,
    pub(crate) consent: RefCell<Option<consent::Consent>>,
    reviewed: Cell<bool>,
    /// Another device's plugins, shown by Settings → Plugins' switcher
    /// (`plugins.remote`; never loaded here).
    pub(crate) remote: remote::Remote,
    me: RefCell<Weak<Bridge>>,
    /// The window's first load is still to come (until `set_view`):
    /// plugins applied before it load with it, no reload.
    first_load: Cell<bool>,
}

/// What plugins may read and ask of the app: Nia's own rules (`grants`),
/// held where a request is made — at the app's actions (each answers the
/// script calling it, `host.calling_script()`), at the app's transport
/// (`network`), and at what each plugin is told (its own state). What a
/// file or a reply's block is, as an element gives it: a token (`tokens`),
/// never the path or the text.
pub fn expose_surface(host: &ScriptHost) {
    tokens::install(host);
    // The app's own state that only an allowed plugin may read
    // (`grants::SHARED_GATED`): kept by the host, not in the shared state
    // (zgx 0.2: the shared state is one store, every script's, and a
    // script may read what it holds). The plugin asking is the one the
    // permission is for; the app's own script may read all of it.
    let inner = host.clone();
    host.function("nia.gated", move |asked: Value| {
        let name = text(&asked);
        let Some(permission) = grants::shared_permission(&name) else { return Value::Nil };
        if !calling_may(&inner, permission) {
            return Value::Nil;
        }
        BRIDGE.with(|b| b.borrow().upgrade()).and_then(|b| b.gated(&name)).unwrap_or(Value::Nil)
    });
}

/// Plugin `id`'s own calls, messages and actions, open to it alone.
pub fn expose_own(host: &ScriptHost, id: &str) {
    // What's behind a token an element gave it, as its records allow.
    tokens::serve(host, id);
    // The name its told state lives under (`slot`) and what it was told of
    // it (`told_value`), asked by its SDK: answered to that plugin alone (a
    // script that asked would learn a name it could take).
    let (me, id) = (host.clone(), id.to_string());
    host.function(format!("plugin.{id}.own"), move |asked: Value| {
        if calling_plugin(&me).as_deref() != Some(id.as_str()) {
            return Value::Nil;
        }
        let name = text(&asked);
        if name.is_empty() || name.len() > 80 {
            return Value::Nil;
        }
        Value::record([
            ("slot", Value::from(slot(&id, &name).as_str())),
            ("value", told_value(&id, &name).unwrap_or(Value::Nil)),
        ])
    });
}

/// The plugin calling the host now, if it is one: its id, as zgx names the
/// script (the file's name for the app's own script, which is held to
/// nothing). `None` outside a call, or for the app's own script.
pub fn calling_plugin(host: &ScriptHost) -> Option<String> {
    let name = host.calling_script()?;
    let root = host.script_path()?.file_name()?.to_string_lossy().into_owned();
    (name.as_ref() != root).then(|| name.to_string())
}

/// Whether the plugin calling now may do `permission`: what it was allowed
/// by the engine, and it is on. The app's own script may do everything.
pub fn calling_may(host: &ScriptHost, permission: &str) -> bool {
    match calling_plugin(host) {
        None => true,
        Some(id) => BRIDGE.with(|b| b.borrow().upgrade()).is_some_and(|b| b.item(&id).is_some_and(|i| i.may(permission))),
    }
}

/// An action of the app's own, which its scripts alone may call.
///
/// zgx 0.2 keeps no grant between scripts: every script reaches every action
/// the host registers, by name. (zgx 0.1's `expose_action` is gone.) So the
/// app's own actions are closed here, Nia's control where zgx's was, and the
/// few a plugin may call are the `nia.*` ones, each checking the caller
/// itself (`calling_may`, `nia.plugin_tell`, `own_may`).
pub fn app_action(host: &ScriptHost, name: impl Into<String>, action: impl Fn(Value) + 'static) {
    let watched = host.clone();
    host.action(name, move |arg| {
        if calling_plugin(&watched).is_some() {
            return;
        }
        action(arg)
    });
}

/// `app_action`, for an action that answers a promise (`ui.call`). The
/// caller is read as the call is taken: an awaited action's body runs after
/// `calling_script()` is cleared. A plugin's call answers nothing (nil), as
/// an action that did nothing: never an error, which a plugin's unhandled
/// promise would show in the window.
pub fn app_async_action<F, Fut>(host: &ScriptHost, name: impl Into<String>, action: F)
where
    F: Fn(Value) -> Fut + Clone + 'static,
    Fut: std::future::Future<Output = Result<Value, String>> + 'static,
{
    let watched = host.clone();
    host.async_action(name, move |arg| {
        // The caller is read as the call is taken (an awaited action's body
        // runs after `calling_script()` is cleared), and the body itself
        // runs only for a caller allowed it: a refused call does nothing
        // of the action, not even the part before its future.
        let allowed = calling_plugin(&watched).is_none();
        let action = action.clone();
        async move {
            if !allowed {
                return Ok(Value::Nil);
            }
            action(arg).await
        }
    });
}

/// `app_action`, for a function a script calls for its value now
/// (`ui.call_sync`).
pub fn app_function(host: &ScriptHost, name: impl Into<String>, function: impl Fn(Value) -> Value + 'static) {
    let watched = host.clone();
    host.function(name, move |arg| {
        if calling_plugin(&watched).is_some() {
            return Value::Nil;
        }
        function(arg)
    });
}


thread_local! {
    /// The state names a plugin's told `name` lives under (`slot`).
    static SLOTS: std::cell::RefCell<std::collections::HashMap<(String, String), String>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    /// What each plugin is told, by name (`plugin.<id>.<name>`), as of the
    /// last tell: what its SDK starts from when it loads, and what's told
    /// it again (`tell_all`). (Where the Bridge lives this is one window's;
    /// a dev host has none, and tells here alone.)
    static TOLD: std::cell::RefCell<std::collections::HashMap<(String, String), zgx_script::Value>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    /// This run's seed for the names above.
    static SLOT_SALT: std::collections::hash_map::RandomState = std::collections::hash_map::RandomState::new();
}

/// The state the plugin `id`'s `name` lives under: `plugin.<id>.<name>`, and
/// this run's own seed. zgx 0.2 reaches every script's state by name
/// (`set_state` exact first, then a unique `::` suffix), so a plain name is
/// one any script could make its own and be the one told. This name is
/// asked for by the plugin's SDK (`plugin.<id>.own`, answered to that
/// plugin alone) and taken once: from then on it is the one told, and the
/// one read.
fn slot(id: &str, name: &str) -> String {
    let key = (id.to_string(), name.to_string());
    if let Some(slot) = SLOTS.with(|slots| slots.borrow().get(&key).cloned()) {
        return slot;
    }
    use std::hash::BuildHasher;
    let made = SLOT_SALT.with(|salt| format!("plugin.{id}.{name}.{:016x}", salt.hash_one(&key)));
    SLOTS.with(|slots| slots.borrow_mut().insert(key, made.clone()));
    made
}

/// What plugin `id` was told at `name`, as of the last tell.
fn told_value(id: &str, name: &str) -> Option<Value> {
    TOLD.with(|told| told.borrow().get(&(id.to_string(), name.to_string())).cloned())
}

/// What plugin `id` was told at `name`, remembered: where a dev host puts
/// what it has no Bridge to publish (the plugin starts from it as it
/// loads).
pub(crate) fn remember_told(id: &str, name: &str, value: Value) {
    TOLD.with(|told| told.borrow_mut().insert((id.to_string(), name.to_string()), value));
}

/// Tells plugin `id` its `name` in its own state (`plugin.<id>.<name>`,
/// under `slot`), remembered too: one that hasn't loaded yet starts from it
/// when it does (`plugin.<id>.own`), and is told again on a reload
/// (`tell_all`).
pub(crate) fn tell_state(host: &ScriptHost, id: &str, name: &str, value: Value) {
    remember_told(id, name, value.clone());
    let _ = host.set_state(&slot(id, name), value);
}

/// What the plugin `id` was told at `name` (`records`, its `store`), which
/// only it and the host know (`slot`): the host's own record of it, never
/// what any script wrote.
pub fn plugin_state(_host: &ScriptHost, id: &str, name: &str) -> Option<Value> {
    told_value(id, name)
}

/// The plugin watches on connection `rpc`. The engine answers them (and
/// every plugin call) `setup_incomplete` while the account's setup isn't
/// finished: then they're asked again once it is
/// (`auth::set_up`), on the same connection, so plugins load as setup
/// finishes, with no relaunch. Settings → Plugins says so meanwhile.
/// How long a launch waits for an engine already running to say which
/// plugins it allows: an answer is a few milliseconds; past this the
/// window doesn't wait, and they come with the connection as ever.
const PRELOAD_WAIT: std::time::Duration = std::time::Duration::from_millis(150);

/// The plugins an engine that's already running allows (`WatchPlugins`'
/// first word), heard before the window's first load, which then loads
/// them with it. Otherwise their list came with the connection, after the
/// first frame, and loading them took a reload of every script in the
/// window (a fifth of a second on an M5 Max, as the first keys are typed);
/// the list the connection brings is now the one loaded, and changes
/// nothing. Only what the engine says is loaded, as ever: with no engine
/// running (a cold start), or none answering in `PRELOAD_WAIT`, nothing.
fn preload(b: &Rc<Bridge>) {
    let Some((port, data_dir)) = engine::get().ipc_endpoint() else { return };
    // No engine was running at launch (none holds its data dir, or the one
    // that does is the one this launch started, still coming up): there's
    // none yet to ask, so none is dialled, as on a cold start before (on
    // Windows, a port nobody listens on takes the whole wait to say so).
    if engine::get().started_engine() || !nia_launch::data_dir_held(&data_dir) {
        return;
    }
    let Some(list) = crate::engine::rpc::ask_now(port, &data_dir, "WatchPlugins", json!({}), PRELOAD_WAIT) else {
        return;
    };
    if list.get("plugins").is_some_and(Json::is_array) {
        b.heard(&list);
    }
}

fn connect(b: &Rc<Bridge>, rpc: &Rpc) {
    // Nia's own plugins, shipped beside the app's scripts: the engine
    // scans them with yours (each connection: an engine started again
    // forgets).
    let builtin = builtin_dir();
    if builtin.is_dir() {
        b.tasks.spawn(async move {
            let asked = crate::auth::after_setup(|| {
                let builtin = builtin.clone();
                async move { call("SetBuiltinPlugins", json!({ "dir": builtin })).await }
            });
            if let Err(error) = asked.await {
                eprintln!("nia-zgx: Nia's own plugins weren't loaded: {error}");
            }
        });
    }
    // Asked again once setup is finished (`Rpc::watch_set_up`), the page
    // saying so meanwhile (`wait_for_setup`).
    let wait = |b: &Rc<Bridge>| {
        let me = Rc::downgrade(b);
        move |again: crate::engine::rpc::Again| {
            if let Some(b) = me.upgrade() {
                b.wait_for_setup(again);
            }
        }
    };
    let mut watches = Vec::new();
    let me = Rc::downgrade(b);
    watches.push(rpc.watch_set_up(
        "WatchPlugins",
        json!({}),
        move |item| {
            if let Some(b) = me.upgrade() {
                b.heard(&item);
            }
        },
        wait(b),
    ));
    let me = Rc::downgrade(b);
    watches.push(rpc.watch_set_up(
        "ServePluginTools",
        json!({}),
        move |call| {
            if let Some(b) = me.upgrade() {
                b.tool_call(&call);
            }
        },
        wait(b),
    ));
    let me = Rc::downgrade(b);
    watches.push(rpc.watch_set_up(
        "WatchPluginChannel",
        json!({}),
        move |message| {
            if let Some(b) = me.upgrade() {
                b.message(&message);
            }
        },
        wait(b),
    ));
    *b.watches.borrow_mut() = watches;
    // Another device's, if Settings → Plugins shows one.
    remote::load(b);
}

/// The plugins in `before` gone from `now`: removed, or there again from
/// somewhere else (another source) under the same id. An update from where
/// it came keeps what it had.
fn gone(before: &[Item], now: &[Item]) -> Vec<(String, Item)> {
    let origin = |i: &Item| (i.json["source"]["kind"].clone(), i.json["source"]["url"].clone(), i.json["source"]["path"].clone());
    before
        .iter()
        .filter(|old| !now.iter().any(|new| new.id() == old.id() && origin(new) == origin(old)))
        .map(|old| (old.id().to_string(), old.clone()))
        .collect()
}

/// The most of a review comment's code that goes with it, as it's sent
/// (screens/chat/comments `SNIPPET_LINES`, `SNIPPET_BYTES`), and of its note.
const COMMENT_LINES: usize = 40;
const COMMENT_BYTES: usize = 4000;
const COMMENT_NOTE: usize = 4000;

/// A plugin's review comment as it may go on a draft: on the chat shown
/// (`shown`, its id) alone, never another's kept draft; its code at most
/// what's sent (40 lines), its note bounded. None: not on the chat shown.
pub(crate) fn comment(asked: &Value, shown: &str) -> Option<Value> {
    let session = asked.field("session").map(text).filter(|s| !s.is_empty());
    if shown.is_empty() || session.as_deref().is_some_and(|s| s != shown) {
        return None;
    }
    let mut out = value_json(asked);
    let cut = |text: &str, bytes: usize| -> String {
        let mut end = text.len().min(bytes);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text[..end].to_string()
    };
    if let Some(snippet) = out["snippet"].as_str() {
        let lines: Vec<&str> = snippet.split('\n').take(COMMENT_LINES).collect();
        out["snippet"] = json!(cut(&lines.join("\n"), COMMENT_BYTES));
    }
    if let Some(note) = out["note"].as_str() {
        out["note"] = json!(cut(note, COMMENT_NOTE));
    }
    out["session"] = json!(shown);
    Some(json_value(&out))
}

/// The longest key a plugin keeps a taken draft under.
const DRAFT_KEY: usize = 64;

/// A plugin's ask of the composer's draft (`nia.take_draft`,
/// `put_draft`, `swap_draft`, `drop_draft`), held to `{ op, key }`: `op`
/// one of "take", "put", "swap" or "drop", `key` 1 to 64 characters with
/// no control characters. Anything else is refused.
pub(crate) fn draft_ask(asked: &Value) -> Option<Value> {
    let op = asked.field("op").map(text)?;
    let key = asked.field("key").map(text)?;
    let valid_key = !key.is_empty() && key.chars().count() <= DRAFT_KEY && !key.chars().any(char::is_control);
    if !matches!(op.as_str(), "take" | "put" | "swap" | "drop") || !valid_key {
        return None;
    }
    Some(Value::record([("op", Value::from(op.as_str())), ("key", Value::from(key.as_str()))]))
}

/// What `nia.compose` asks of the composer: its words alone (added to
/// the draft shown, as ever), or with `{ text, replace, session }` (the
/// draft's words replaced, or a chat named other than the one shown).
pub(crate) fn compose(asked: &Value) -> Value {
    let Some(words) = asked.field("text") else {
        return Value::from(text(asked).as_str());
    };
    let words = match words {
        Value::Str(_) | Value::Text(_) => words.clone(),
        _ => Value::from(""),
    };
    let mut fields = vec![
        ("text", words),
        ("replace", Value::from(matches!(asked.field("replace"), Some(Value::Bool(true))))),
    ];
    if let Some(session) = asked.field("session").map(text).filter(|s| !s.is_empty()) {
        fields.push(("session", Value::from(session.as_str())));
    }
    Value::record(fields)
}

/// The app's shared states a chat's draft lives in (screens/chat/shared),
/// each read with the value the app starts it at: read before the app has
/// made one, it's made as the app would.
const DRAFT_HERE: &str = "chat.composer.here";
const DRAFT_TEXT: &str = "chat.composer.text";
const DRAFT_CARGO: &str = "chat.composer.cargo";
const DRAFTS_KEPT: &str = "chat.composer.drafts";

/// What a draft carries, as plugins are told it (as `nia.draft()` says
/// it, screens/plugins): each chip's kind and name, never a file's path.
fn draft_attachments(cargo: &Value) -> Value {
    let said = |item: &Value, field: &str, or: &str| match item.field(field) {
        Some(v @ Value::Str(_)) => v.clone(),
        _ => Value::from(or),
    };
    vlist(cargo.items().iter().map(|item| Value::record([("kind", said(item, "kind", "file")), ("name", said(item, "name", ""))])).collect())
}

/// Chat `session`'s draft, for `nia.draft_of` ("draft"): out in the
/// composer (`here` its chat, "" a new chat's; `shown` its words, `cargo`
/// its chips) or kept for it (`kept`, by chat). Its words as typed, what it
/// carries, and its chat (none for a new chat's). A chat with no draft has
/// no words and carries nothing.
pub(crate) fn draft_of(session: &str, here: &Value, shown: &Value, cargo: &Value, kept: &Value) -> Value {
    let (words, carried) = if session == text(here) {
        (shown.clone(), cargo.clone())
    } else {
        let d = kept.field(session);
        (
            d.and_then(|d| d.field("text")).cloned().unwrap_or_default(),
            d.and_then(|d| d.field("cargo")).cloned().unwrap_or_default(),
        )
    };
    let words = match words {
        Value::Str(_) | Value::Text(_) => words,
        _ => Value::from(""),
    };
    let mut fields = vec![("text", words), ("attachments", draft_attachments(&carried))];
    if !session.is_empty() {
        fields.push(("session", Value::from(session)));
    }
    Value::record(fields)
}

/// Plugins for the main window `cx` shows `host` in.
pub fn install(cx: &mut WindowContext, host: &ScriptHost) {
    expose_surface(host);
    let plugin_network = network::Network::default();
    network::install(host, plugin_network.clone());
    // Whether a template switch's first load runs (preview.rs `Switch`):
    // Nia's own app loads nothing then.
    app_function(&host, preview::SWITCHING, |_| Value::Bool(preview::switching()));
    let bridge = Rc::new(Bridge {
        host: host.clone(),
        network: plugin_network,
        windows: cx.windows.clone(),
        page: host.shared("plugins", page_value("loading", None, &[], &[])),
        page_due: Cell::new(false),
        page_published: Cell::new(false),
        menus: host.shared("plugins.menus", vlist(Vec::new())),
        requests: host.shared("plugins.request", vlist(Vec::new())),
        request_list: RefCell::default(),
        request_seq: Cell::new(0),
        state: Cell::new("loading"),
        items: RefCell::default(),
        dirs: RefCell::default(),
        loaded: RefCell::default(),
        exposed: RefCell::default(),
        gated: RefCell::default(),
        gated_tick: host.shared("nia.gated_tick", 0.0),
        calls: RefCell::default(),
        inbox: RefCell::default(),
        item_menus: RefCell::default(),
        toasted: RefCell::default(),
        told: RefCell::default(),
        templates_root: templates_root(),
        overlay: RefCell::new(live_overlay()),
        laid: RefCell::new(LIVE_LAID.with(|l| l.borrow().clone())),
        looking: Cell::new(false),
        look_again: Cell::new(false),
        chose: Cell::new(false),
        trust: RefCell::new(LIVE_JUDGED.with(|j| j.borrow().clone())),
        failed_files: RefCell::default(),
        broken: RefCell::default(),
        fallbacks: RefCell::default(),
        templates_page: host.shared("templates", Value::record([("state", Value::from("loading"))])),
        failed_plugins: RefCell::default(),
        ui: cx.ui.downgrade(),
        looks: looks::Cache::default(),
        records_effect: RefCell::default(),
        problems: RefCell::default(),
        pages: RefCell::default(),
        pages_shared: host.shared("plugins.pages", vlist(Vec::new())),
        view: RefCell::default(),
        gh: RefCell::default(),
        stores: RefCell::default(),
        settings: RefCell::new(settings::Book::new(settings::storage_dir())),
        settings_list: host.shared("plugins.settings", vlist(Vec::new())),
        dialogs: cx.dialogs.clone(),
        costs: RefCell::default(),
        rewatch: RefCell::default(),
        tasks: cx.tasks.clone(),
        watches: RefCell::default(),
        consent: RefCell::default(),
        reviewed: Cell::new(false),
        remote: remote::Remote::new(host.shared("plugins.remote", remote::Remote::initial())),
        me: RefCell::default(),
        first_load: Cell::new(true),
    });
    *bridge.me.borrow_mut() = Rc::downgrade(&bridge);
    BRIDGE.with(|b| *b.borrow_mut() = Rc::downgrade(&bridge));
    bridge.actions();

    // Each plugin's records, as what they're made of changes.
    let weak = Rc::downgrade(&bridge);
    let effect = cx.ui.runtime.effect(move || {
        if let Some(b) = weak.upgrade() {
            let (sources, list) = b.sources(true);
            b.publish_records(&sources, &list);
            b.github_wake(&list);
        }
    });
    *bridge.records_effect.borrow_mut() = Some(effect);

    // Every script error, blamed on a template or a plugin when it's
    // theirs: that one makes way for Nia's own (after this turn, never
    // reloading from inside the error's report).
    let weak = Rc::downgrade(&bridge);
    host.on_error(move |error| {
        if let Some(b) = weak.upgrade() {
            b.later_blame(error.to_string());
        }
    });

    // A launch whose engine already runs (it outlives the app): the plugins
    // it has allowed, in the window's first load (`preload`).
    preload(&bridge);

    let weak = Rc::downgrade(&bridge);
    engine::get().on_connect(move |rpc| {
        let Some(b) = weak.upgrade() else { return };
        connect(&b, rpc);
    });

    // Your templates, looked at as they change: as the kernel says they
    // did (macOS's FSEvents, Windows' directory change notifications), so
    // an idle window doesn't wake for them; elsewhere, looked at every
    // `TEMPLATES_LOOK`. (On Windows the timed look cost about 6% of a core
    // at idle: each look's `publish_page` → `elements_report` walks, reads
    // and scans every script on the UI thread.) Where Windows may not hear a
    // change (a folder it can't read, a reader that stopped), it looks on the
    // timer too until it can.
    let weak = Rc::downgrade(&bridge);
    #[cfg(any(target_os = "macos", windows))]
    let events = file_events::FileEvents::new();
    #[cfg(any(target_os = "macos", windows))]
    if let Some(events) = &events {
        *bridge.rewatch.borrow_mut() = Some(events.poke());
    }
    cx.tasks.spawn(async move {
        #[cfg(any(target_os = "macos", windows))]
        if let Some(mut events) = events {
            loop {
                {
                    let Some(b) = weak.upgrade() else { return };
                    // Watched first, then looked at: a change between the
                    // two is heard, and looked at again.
                    let (files, dirs) = b.templates_dir().map(|d| live::watched(&d, &crate::ui_dir())).unwrap_or_default();
                    events.watch(files, dirs);
                    b.look();
                }
                #[cfg(windows)]
                let more = events.changed_or_every(TEMPLATES_LOOK).await;
                #[cfg(target_os = "macos")]
                let more = events.changed().await;
                if !more {
                    return;
                }
            }
        }
        loop {
            zgx::timer::sleep(TEMPLATES_LOOK).await;
            let Some(b) = weak.upgrade() else { return };
            b.look();
        }
    });
    // The window has run a while with its template: not a launch that
    // crashed (two of those in a row start safe mode, preview.rs).
    cx.tasks.spawn(async {
        zgx::timer::sleep(LAUNCH_SETTLES).await;
        preview::launch_settled();
    });
    let keep = RefCell::new(Some(bridge));
    cx.on_closed(move || {
        if let Some(b) = keep.borrow_mut().take() {
            b.watches.borrow_mut().clear();
            if let Some(c) = b.consent.borrow_mut().take() {
                c.close();
            }
        }
    });
}

/// The map of where plugins can go, for `describe_elements`, written into
/// `<data>/plugins/.elements.json` only when it changes (the engine watches
/// that folder).
fn write_elements(map: &Json) {
    let Some(dir) = engine::data_dir().map(|d| d.join("plugins")) else { return };
    let Ok(text) = serde_json::to_string_pretty(map) else { return };
    let path = dir.join(".elements.json");
    if std::fs::read_to_string(&path).is_ok_and(|was| was == text) {
        return;
    }
    let _ = std::fs::create_dir_all(&dir);
    let aside = dir.join(".elements.json.new");
    if std::fs::write(&aside, &text).is_ok() {
        let _ = std::fs::rename(&aside, &path);
    }
}

/// `<data>/templates`, the engine's data dir's (from its config): where
/// templates live, and `.live`, what the main window runs.
pub fn templates_root() -> Option<PathBuf> {
    engine::data_dir().map(|dir| dir.join("templates"))
}

fn live_overlay() -> live::Overlay {
    LIVE_OVERLAY.with(|o| o.borrow().clone())
}

thread_local! {
    /// What `prepare_live` laid down, for the bridge to start from.
    static LIVE_OVERLAY: RefCell<live::Overlay> = RefCell::default();
    /// How what the launch laid (or found laid) was judged.
    static LIVE_JUDGED: RefCell<Option<live::Judged>> = const { RefCell::new(None) };
    /// And what it laid it down from, so the window's first look composes
    /// nothing again.
    static LIVE_LAID: RefCell<live::Laid> = RefCell::default();
}

/// `work` on a thread of its own, its result once done (none if it panicked):
/// a look's file work, which reads folders of a thousand files.
pub(crate) async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tell, mut heard) = zgx::task::latest::<T>();
    std::thread::spawn(move || {
        tell.send(work());
    });
    heard.recv().await
}

/// Whether a look with nothing new to lay lays template `id` again, from a
/// copy: a preview stands, what's laid is `id`'s with an app of its own (a
/// switch from the preview lays it again after Nia's own), and what was
/// laid (`trust`) is approved now, so the switch would happen (a Keep).
/// Unapproved, nothing lifts the preview: nothing to copy, look after look.
fn lays_again(previewing: bool, overlay: &live::Overlay, trust: Option<&live::Judged>, id: &str) -> bool {
    previewing
        && overlay.template == id
        && overlay.from_template.iter().any(|rel| nia_plugin_guard::path::fold(rel) == "app.luau")
        && trust.is_some_and(|j| j.id == id && (j.official || preview::kept(&j.id, &j.digest)))
}

/// Template `id` (its `failed` files Nia's; Nia's own alone if `whole`)
/// laid in `.live` off this thread. What `.live` holds is unknown (`laid` a
/// default, which no look takes for laid) from the start until it's Ok, then
/// `then`, with its `overlay`: a lay-down that fails partway leaves part of it
/// written, and the next look lays it again. How many files changed, or why
/// it failed (its thread stopped among them).
pub(crate) async fn lay_down(
    root: &Path,
    id: String,
    source: Option<PathBuf>,
    failed: BTreeSet<String>,
    whole: bool,
    then: live::Laid,
    judged: Option<live::Judged>,
    laid: &RefCell<live::Laid>,
    trust: &RefCell<Option<live::Judged>>,
    overlay: &RefCell<live::Overlay>,
) -> Result<usize, String> {
    // (A template is laid from the copy it was judged by, never its folder.)
    let source = match source {
        Some(source) => source,
        None if id == live::BUILTIN || whole => root.join(&id),
        None => return Err("no copy to lay from".into()),
    };
    *laid.borrow_mut() = live::Laid::default();
    *trust.borrow_mut() = None;
    let record = preview::judged_record();
    if let Some(at) = &record {
        live::Judged::forget(at);
    }
    let at = root.to_path_buf();
    let laying = off_thread(move || live::compose_from(&at, &id, &source, &failed, whole).map_err(|e| e.to_string()));
    match laying.await {
        Some(Ok((changed, laid_now))) => {
            *overlay.borrow_mut() = laid_now;
            *laid.borrow_mut() = then;
            // (How what's laid now was judged, with it; and kept, for a launch
            // that runs it as it is.)
            if let (Some(judged), Some(at)) = (&judged, &record) {
                let _ = judged.write(at, root);
            }
            *trust.borrow_mut() = judged;
            Ok(changed)
        }
        Some(Err(error)) => Err(error),
        None => Err("its thread stopped".into()),
    }
}

/// The main window's app file: `.live/app.luau`, laid down now from Nia's
/// own and the active template (before the window's host is made, which
/// fixes its file), or `ui/app.luau` where there's no templates folder.
/// The `--nia-template` launch flag makes Nia's own the active one first.
pub fn prepare_live() -> PathBuf {
    let fallback = crate::ui_dir().join("app.luau");
    let Some(root) = templates_root() else { return fallback };
    // The per-screen templates' copies (Oct 31, development only), and a
    // look's copy a crash left (`live::snapshot`): gone.
    let _ = std::fs::remove_dir_all(root.join(".loaded"));
    live::clear_snapshots(&root);
    // Safe mode (preview.rs): as Nia last closed, ⌥ held now, or a
    // template that crashed the last two launches. `--nia-template` is
    // the same, asked on the command line.
    preview::read_at_launch();
    if NIA_TEMPLATE.swap(false, std::sync::atomic::Ordering::Relaxed) {
        preview::enter_safe();
    }
    // The built-in themes once installed as templates, retired: one in use
    // gives way to the default template, wearing that theme
    // (retired_themes.rs).
    if let Some(data) = crate::engine::data_dir() {
        retired_themes::retire(&root, &data);
    }
    let ui = crate::ui_dir();
    // (Read once: the preview it runs as is the one laid.)
    let id = live::active(&root);
    preview::launch_started(id != live::BUILTIN);
    preview::set_template_running(id != live::BUILTIN);
    // Whether what runs has Nia's powers, judged from what's laid
    // (`live::Judged`), never the folder as it is now.
    let gate = |judged: Option<&live::Judged>| {
        let trusted = id == live::BUILTIN || judged.is_some_and(|j| j.id == id && (j.official || preview::kept(&j.id, &j.digest)));
        preview::set((!trusted).then(|| preview::Preview { name: template_name(&root, &id), id: id.clone() }));
    };
    // `.live` as the last launch left it, from the same Nia and template:
    // it runs as it is (live::LaunchStamp), nothing read or written, judged
    // as it was laid. With no record of that, it's laid again.
    let stamp = live::LaunchStamp::now(&ui, &root, &id);
    let record = preview::judged_record();
    let recorded = record.as_ref().and_then(|at| live::Judged::read(at, &root)).filter(|j| j.id == id);
    if stamp.still_laid(&ui, &root) && (id == live::BUILTIN || recorded.is_some()) {
        gate(recorded.as_ref());
        LIVE_JUDGED.with(|j| *j.borrow_mut() = recorded);
        let (_, overlay) = live::plan(&root, &id, &Default::default(), false);
        LIVE_OVERLAY.with(|o| *o.borrow_mut() = overlay);
        let laid = live::Laid { ui_stamp: stamp.ui, id, template_stamp: stamp.template, ..Default::default() };
        LIVE_LAID.with(|l| *l.borrow_mut() = laid);
        return root.join(live::LIVE).join("app.luau");
    }
    if let Err(error) = live::sync_nia(&ui, &root) {
        eprintln!("nia-zgx: Nia's own interface wasn't copied ({error}); running it from ui/");
        return fallback;
    }
    zgx::profile::mark("Nia's own interface copied");
    // The template copied once, judged, and laid from that copy. (Its stamp
    // as it was before the copy, for the next launch: an edit after it is
    // laid then.)
    let template_before = live::LaunchStamp::now(&ui, &root, &id).template;
    let copy = if id == live::BUILTIN {
        None
    } else {
        match live::snapshot(&root, &id) {
            Ok(copy) => Some(copy),
            Err(error) => {
                gate(None);
                eprintln!("nia-zgx: the template wasn't copied ({error}); running Nia's own from ui/");
                return fallback;
            }
        }
    };
    let judged = match &copy {
        Some((at, plain)) => {
            let (official, digest) = preview::judged(&id, at, *plain);
            Some(live::Judged { id: id.clone(), official, digest })
        }
        None => Some(live::Judged { id: id.clone(), ..Default::default() }),
    };
    gate(judged.as_ref());
    if let Some(at) = &record {
        live::Judged::forget(at);
    }
    let source = copy.map_or_else(|| root.join(&id), |(at, _)| at);
    match live::compose_from(&root, &id, &source, &Default::default(), false) {
        Ok((_, overlay)) => {
            if let (Some(judged), Some(at)) = (&judged, &record) {
                let _ = judged.write(at, &root);
            }
            LIVE_JUDGED.with(|j| *j.borrow_mut() = judged);
            LIVE_OVERLAY.with(|o| *o.borrow_mut() = overlay);
            // (Pictures of templates taken from the window, before their
            // previews were drawn from their colours: gone.)
            let _ = std::fs::remove_dir_all(root.join(".previews"));
            let _ = std::fs::remove_dir_all(root.join(live::LIVE).join("previews"));
            // What the next launch can run as it is: `.live` as this left it.
            let mut laid_now = live::LaunchStamp::now(&ui, &root, &id);
            laid_now.template = template_before;
            if let Err(error) = laid_now.write(&root) {
                eprintln!("nia-zgx: the launch stamp wasn't kept ({error})");
            }
            let laid = live::Laid { ui_stamp: laid_now.ui, id, template_stamp: laid_now.template, ..Default::default() };
            LIVE_LAID.with(|l| *l.borrow_mut() = laid);
            root.join(live::LIVE).join("app.luau")
        }
        Err(error) => {
            eprintln!("nia-zgx: the template wasn't laid down ({error}); running Nia's own from ui/");
            fallback
        }
    }
}

/// The host's own menu item's action ("Use Nia v4").
pub const USE_NIA_TEMPLATE: &str = "nia.use-nia-template";
/// The host's own "Keep <template>…": the keep sheet for the one in preview.
pub const KEEP_TEMPLATE: &str = "nia.keep-template";

/// One of the host's own commands (its menu items and its toasts' buttons:
/// never a script's, `nia.` being the host's).
pub fn host_command(id: &str) {
    // (A test hears what ran instead: Revert's safe mode would be written
    // to the app's own data folder.)
    #[cfg(test)]
    {
        HOST_COMMANDS_RAN.with(|r| r.borrow_mut().push(id.to_owned()));
        return;
    }
    #[allow(unreachable_code)]
    match id {
        USE_NIA_TEMPLATE => use_nia_template(),
        KEEP_TEMPLATE => {
            if let (Some(p), Some(b)) = (preview::current(), BRIDGE.with(|b| b.borrow().upgrade())) {
                template_consent::keep(&b, &p.id);
            }
        }
        other => eprintln!("nia-zgx: no host command {other}"),
    }
}

#[cfg(test)]
thread_local! {
    /// The host commands a test ran (`host_command`).
    pub(crate) static HOST_COMMANDS_RAN: RefCell<Vec<String>> = RefCell::default();
}

/// `work` on the main window's tasks (the host's toasts' timers).
pub(crate) fn spawn_on_bridge(work: impl std::future::Future<Output = ()> + 'static) {
    if let Some(b) = BRIDGE.with(|b| b.borrow().upgrade()) {
        b.tasks.spawn(work);
    }
}

static NIA_TEMPLATE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `--nia-template`: Nia's own as the main window opens.
pub fn ask_nia_template() {
    NIA_TEMPLATE.store(true, std::sync::atomic::Ordering::Relaxed);
}

thread_local! {
    /// The main window's bridge, for what the app's host tells it.
    static BRIDGE: RefCell<Weak<Bridge>> = const { RefCell::new(Weak::new()) };
    /// Plugin commands the menu bar shows without their shortcut, by
    /// plugin (src/menu_bar.rs).
    static SHORTCUTS_TAKEN: RefCell<BTreeMap<String, Vec<crate::menu_bar::Dropped>>> = RefCell::default();
}

/// The menu bar's account of plugin commands shown without their shortcut
/// (src/menu_bar.rs `Bar::of`): each says so on its plugin's row.
pub fn shortcuts_taken(list: Vec<crate::menu_bar::Dropped>) {
    let mut by: BTreeMap<String, Vec<crate::menu_bar::Dropped>> = BTreeMap::new();
    for dropped in list {
        by.entry(dropped.plugin.clone()).or_default().push(dropped);
    }
    let changed = SHORTCUTS_TAKEN.with(|t| {
        let same = *t.borrow() == by;
        if !same {
            *t.borrow_mut() = by;
        }
        !same
    });
    if !changed {
        return;
    }
    // (After this turn: told from the menu bar's effect.)
    if let Some(b) = BRIDGE.with(|b| b.borrow().upgrade()) {
        let me = Rc::downgrade(&b);
        b.tasks.spawn(async move {
            if let Some(b) = me.upgrade() {
                b.publish_page();
            }
        });
    }
}

/// What a plugin's row says of its commands shown without their shortcut
/// (`lost`, at least one), naming another plugin by `name_of` its id: "Its
/// ⌘J for “Open board” is already Nia's (Toggle terminal), so it's in the
/// menu bar without one."
pub(crate) fn shortcut_notice(lost: &[crate::menu_bar::Dropped], name_of: impl Fn(&str) -> String) -> String {
    use crate::menu_bar::Why;
    let first = &lost[0];
    let key = shortcut_words(&first.key);
    let mut words = match &first.why {
        Why::Nias(title) => format!("Its {key} for “{}” is already Nia's ({title}), so it's in the menu bar without one.", first.title),
        Why::Plugins(other) => format!("Its {key} for “{}” is already {}'s, so it's in the menu bar without one.", first.title, name_of(other)),
        Why::NoKey => format!("Its {key} for “{}” isn't a key a menu can show, so it's in the menu bar without one.", first.title),
        Why::NoModifier => format!("Its {key} for “{}” has no ⌘, ⌃ or ⌥, so it would take that key from everything you type in. It's in the menu bar without one.", first.title),
    };
    match lost.len() {
        1 => {}
        2 => words.push_str(" So is one more of its commands."),
        n => words.push_str(&format!(" So are {} more of its commands.", n - 1)),
    }
    words
}

/// A shortcut as the menu shows it: `cmd+shift+n` is ⇧⌘N.
pub(crate) fn shortcut_words(key: &str) -> String {
    let mut parts: Vec<&str> = key.split('+').map(str::trim).collect();
    let last = parts.pop().unwrap_or("");
    let mut out = String::new();
    for (names, mark) in [(&["ctrl", "control"][..], "⌃"), (&["alt", "opt", "option"][..], "⌥"), (&["shift"][..], "⇧"), (&["cmd", "command", "meta", "super"][..], "⌘")] {
        if parts.iter().any(|p| names.contains(&p.to_ascii_lowercase().as_str())) {
            out.push_str(mark);
        }
    }
    out.push_str(&last.to_uppercase());
    out
}

/// Nia's design system lent to every plugin, those loaded later too: a
/// plugin requires `@ds/…` into its own VM (zgx's `Capability::Package`),
/// from the app running now, beside `entry` (the main window's from
/// `.live`), so its components match whichever template is in use. It
/// lends components only, no authority: what they call is gated by the
/// plugin's own grants. (The app's `.luaurc` alias `ds` names the same
/// folder, as zgx requires of a package and an alias of one name.)
pub fn lend_design_system(host: ScriptHost, entry: &Path) -> ScriptHost {
    let ui = entry.parent().map(Path::to_path_buf).unwrap_or_else(crate::ui_dir);
    let ds = ui.join("ds");
    let host = host.package("ds", ds);
    with_catalog(host, &ui)
}

/// Nia's words (ui/locales) loaded by the host itself (zgx's
/// `ScriptHost::i18n`), before any script runs: zgx runs plugins before the
/// app, and keeps one catalog per host, so the design system lent to a
/// plugin shows them in the language chosen from the first load, as the app
/// does (ds/locale.luau finds the catalog loaded, and its own `ui.i18n` of
/// the same folder keeps it). No script of the host's own: a plugin loaded
/// makes every reload a full one. Without ui/locales (a bare test host),
/// none.
fn with_catalog(host: ScriptHost, ui: &Path) -> ScriptHost {
    let locales = ui.join("locales");
    if !locales.join("en.json").exists() {
        return host;
    }
    host.i18n(locales, "en")
}

/// Nia's own plugins, shipped beside the app's scripts (`ui/`).
pub fn builtin_dir() -> PathBuf {
    crate::ui_dir().parent().map(|p| p.join("plugins-builtin")).unwrap_or_default()
}

/// Development only: the plugin folders `NIA_ZGX_DEV_PLUGINS` names
/// (`:`-separated) loaded into a window opened by entry (a fixture), each
/// on and granted what its manifest asks, with no engine: for drawing a
/// plugin in a fixture (`nia-zgx github_capture_fixture.luau --inspect`).
/// Its own actions are heard and dropped; the fixture plays the host.
/// `NIA_ZGX_DEV_GITHUB` names a JSON file that plays GitHub for them
/// (`dev_github`).
pub fn dev_plugins(host: &ScriptHost) {
    let Some(dirs) = crate::dev::switch("NIA_ZGX_DEV_PLUGINS") else { return };
    expose_surface(host);
    let plugin_network = network::Network::default();
    network::install(host, plugin_network.clone());
    let mut hosts = Vec::new();
    let mut plugins = Vec::new();
    for dir in std::env::split_paths(&dirs) {
        let Ok(text) = std::fs::read_to_string(dir.join("nia-plugin.json")) else {
            eprintln!("nia-zgx: dev plugin {}: no nia-plugin.json", dir.display());
            continue;
        };
        let Ok(manifest) = serde_json::from_str::<Json>(&text) else { continue };
        let Some(id) = manifest["id"].as_str().map(str::to_string) else { continue };
        let item = Item {
            json: json!({
                "id": id, "name": manifest["name"], "status": "on", "entry": manifest["entry"],
                "snapshot": dir, "permissions": manifest["permissions"],
                "ui": manifest.get("ui").cloned().unwrap_or(json!({})),
                "network_hosts": manifest["network"]["hosts"],
            }),
        };
        hosts.push((id.clone(), item.network_hosts()));
        expose_own(host, &id);
        let words = locales::read(&dir);
        remember_told(&id, "locales", json_value(&words));
        // Its settings, at their defaults (a fixture sets them as it likes).
        let values = settings::values(&settings::declared(&id, &manifest, false), &Default::default());
        remember_told(&id, "settings", json_value(&Json::Object(values)));
        for name in grants::OWN_ACTIONS {
            let key = format!("plugin.{id}.{name}");
            host.action(key.clone(), move |v: Value| eprintln!("nia-zgx: dev plugin: {key} {}", v.to_json()));
        }
        // Its programs, run for real (those its manifest names), and its
        // database in a folder of the run's own, never a data dir's.
        let allowed: Vec<String> = manifest["commands"].as_array().into_iter().flatten().filter_map(|c| c.as_str().map(str::to_string)).collect();
        host.async_action(format!("plugin.{id}.run"), move |asked: Value| {
            let (asked, allowed) = (value_json(&asked), allowed.clone());
            async move { off_thread(move || commands::run(&asked, &allowed)).await.ok_or("The program couldn't be run")?.map(|v| json_value(&v)) }
        });
        let db_path = db::path_in(&std::env::temp_dir().join(format!("zgx-dev-plugins-{}", std::process::id())), &id);
        host.async_action(format!("plugin.{id}.db"), move |asked: Value| {
            let (asked, path) = (value_json(&asked), db_path.clone());
            async move {
                let path = path.ok_or("There's nowhere to keep it")?;
                off_thread(move || db::call(&path, &asked)).await.ok_or("The database couldn't be reached")?.map(|v| json_value(&v))
            }
        });
        dev_github(host, &id);
        dev_service(host, &id);
        eprintln!("nia-zgx: dev plugin {id} from {}", dir.display());
        plugins.extend(item.script());
    }
    plugin_network.set(hosts);
    host.set_scripts(plugins);
}

/// Development only: GitHub played from the JSON file
/// `NIA_ZGX_DEV_GITHUB` names, for a dev plugin `id` (the GitHub plugin
/// drawn in a fixture, or offscreen by src/audit_shots.rs): each call
/// answered by its `op` (`pr`, `diff`, `list`, `repository`, `file_url`),
/// writes as done, and `records` and `store` published as the bridge would.
fn dev_github(host: &ScriptHost, id: &str) {
    let Some(path) = crate::dev::switch("NIA_ZGX_DEV_GITHUB") else { return };
    let answers: Json = match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) {
        Ok(json) => json,
        Err(error) => {
            eprintln!("nia-zgx: NIA_ZGX_DEV_GITHUB: {error}");
            return;
        }
    };
    for (key, name) in [("records", "records"), ("store", "store")] {
        if let Some(value) = answers.get(key) {
            remember_told(id, name, json_value(value));
        }
    }
    // `run`: programs answered in place of running them, each by the words
    // its args and stdin hold (`{ "match": ["graphql", "pullRequests"],
    // "stdout": "…" }`, the first that matches), for what the plugin asks
    // through `gh` (its pull requests' watch); anything else runs for real.
    if let Some(played) = answers.get("run").and_then(Json::as_array).cloned() {
        let real: Vec<String> = vec!["gh".into()];
        host.async_action(format!("plugin.{id}.run"), move |asked: Value| {
            let asked = value_json(&asked);
            let all = format!("{} {}", asked["args"], asked["stdin"].as_str().unwrap_or_default());
            let hit = played.iter().find(|p| p["match"].as_array().into_iter().flatten().all(|w| w.as_str().is_some_and(|w| all.contains(w)))).cloned();
            eprintln!("nia-zgx: dev plugin run {} {}", if hit.is_some() { "played" } else { "real" }, asked["args"]);
            let real = real.clone();
            async move {
                match hit {
                    Some(p) => Ok(json_value(&json!({ "status": 0, "stdout": p["stdout"].as_str().unwrap_or_default(), "stderr": "" }))),
                    None => off_thread(move || commands::run(&asked, &real)).await.ok_or("The program couldn't be run")?.map(|v| json_value(&v)),
                }
            }
        });
    }
    let answers = std::rc::Rc::new(answers);
    host.async_action(format!("plugin.{id}.github_call"), move |asked: Value| {
        let asked: Json = serde_json::from_str(&asked.to_json()).unwrap_or_default();
        let op = asked["op"].as_str().unwrap_or_default().to_string();
        let answer = answers.get(&op).cloned().unwrap_or_else(|| json!({ "ok": true }));
        async move { Ok(json_value(&answer)) }
    });
}

/// Development only: a device's plugin service played from the JSON file
/// `NIA_ZGX_DEV_SERVICE` names, for a dev plugin `id` (the Git plugin
/// drawn in a fixture): each call (`nia.service(device):call`) answered
/// by its method's entry (`changes` by its scope), `fail` (method →
/// "reason: words") refused as the engine refuses, anything else done.
fn dev_service(host: &ScriptHost, id: &str) {
    let Some(path) = crate::dev::switch("NIA_ZGX_DEV_SERVICE") else { return };
    let answers: Json = match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) {
        Ok(json) => json,
        Err(error) => {
            eprintln!("nia-zgx: NIA_ZGX_DEV_SERVICE: {error}");
            return;
        }
    };
    if let Some(records) = answers.get("records") {
        remember_told(id, "records", json_value(records));
    }
    let answers = std::rc::Rc::new(answers);
    host.async_action(format!("plugin.{id}.service_call"), move |asked: Value| {
        let asked: Json = serde_json::from_str(&asked.to_json()).unwrap_or_default();
        let method = asked["method"].as_str().unwrap_or_default().to_string();
        let answer = if let Some(why) = answers["fail"][&method].as_str() {
            Err(why.to_string())
        } else if method == "changes" {
            Ok(answers["changes"][asked["args"]["scope"].as_str().unwrap_or("working")].clone())
        } else {
            Ok(answers.get(&method).cloned().unwrap_or(json!(true)))
        };
        async move { answer.map(|v| json_value(&v)) }
    });
}

/// The main window's view (src/main.rs `serve`), for zgx's report of the
/// elements in it.
pub fn set_view(handle: zgx::compose::ViewHandle) {
    if let Some(b) = BRIDGE.with(|b| b.borrow().upgrade()) {
        b.first_load.set(false);
        *b.view.borrow_mut() = Some(handle);
        b.publish_page();
    }
}

/// "Use Nia v4" (the host's own menu item, and Revert in its toast, which no
/// template can take away): safe mode (preview.rs), so Nia's own runs
/// whatever `.active` says until you pick a template on the Templates page,
/// and the terminals templates started are closed. The window follows.
pub fn use_nia_template() {
    preview::enter_safe();
    if let Some(root) = templates_root()
        && let Err(error) = live::set_active(&root, live::BUILTIN)
    {
        eprintln!("nia-zgx: Nia's template wasn't chosen: {error}");
    }
    if let Some(b) = BRIDGE.with(|b| b.borrow().upgrade()) {
        b.chose.set(true);
        b.look();
        b.rewatch();
    }
}

/// Who the sidebar says narrows it (`sidebar.filter_by`, the shell's
/// notice): the name, as Settings → Plugins shows it, of the one plugin
/// loading (`want`) that may set `sidebar.filter`; none (the shell's "A
/// plugin") for none or several. Never the `by` a plugin writes in the
/// filter, which could say it's Nia or another plugin.
fn filter_by(items: &[Item]) -> Value {
    let mut allowed = items.iter().filter(|i| grants::sidebar_filter(&i.permissions(), &i.change()));
    match (allowed.next(), allowed.next()) {
        (Some(one), None) => Value::from(one.name()),
        _ => Value::Nil,
    }
}

/// Plugin `id`'s state in the window's host gone: its `ui.state` and
/// `ui.persist` values zgx holds, the writes it hasn't made yet (after which
/// none brings the folder back), and its saved folder. (Removing the folder
/// alone left zgx's values, so one put back this run had them again, and a
/// write still waiting wrote the folder back.)
pub(crate) fn forget_state(host: &ScriptHost, id: &str) {
    // (zgx 0.2: a script's state is its own, kept under its name.)
    host.forget_state(id);
    // (Where the host had no storage set, its folder as zgx names it.)
    if let Some(dir) = zgx_script::app_data_dir(crate::APP_ID) {
        let _ = std::fs::remove_dir_all(dir.join("script-state").join(format!("script%3A{id}")));
    }
}

/// What a plugin needed, as a person would say it: "a session".
/// What Settings → Plugins says of a plugin's node that couldn't show at
/// `at`: what it needed that the place doesn't give, or its error.
pub(crate) fn problem_words(plugin: &str, at: &str, need: Option<&str>, error: &str) -> String {
    let place = elements::place(at);
    match need {
        Some(need) if !need.is_empty() => format!("{plugin} needs {}, but it's in {place}", needed(need)),
        _ => format!("{plugin} couldn't show in {place}: {}", recovery::first_line(error)),
    }
}

fn needed(name: &str) -> String {
    match name {
        "session" => "a session".into(),
        "sessions" => "the sessions".into(),
        "message" => "a message".into(),
        "file" => "a file".into(),
        "panel" => "a panel".into(),
        "profile" => "your profile".into(),
        "project" => "a project".into(),
        other => format!("a {other}"),
    }
}

fn template_name(root: &Path, id: &str) -> String {
    live::installed(root).into_iter().find(|t| t.id == id).map(|t| t.name).unwrap_or_else(|| id.to_string())
}

/// The update the engine found for template `id` (`<templates>/.updates/
/// <id>.json`), while it's for the package installed (`hash`): its version,
/// and why it's refused when it is.
fn template_update(root: &Path, id: &str, hash: &str) -> Option<Json> {
    if hash.is_empty() {
        return None;
    }
    let found: Json = serde_json::from_slice(&std::fs::read(root.join(".updates").join(format!("{id}.json"))).ok()?).ok()?;
    if found["from"].as_str() != Some(hash) {
        return None;
    }
    let mut out = json!({ "version": found["version"].as_str().unwrap_or("") });
    if let Some(refused) = found["refused"].as_str() {
        out["refused"] = json!(refused);
    }
    Some(out)
}

/// A plugin's icon: the SVG its manifest names (`"icon": "icon.svg"`), a file
/// in its own folder (its checked copy once it has one), read whole; none if
/// it names none, or one outside its folder, too big, or not an SVG. Drawn
/// as a glyph in the theme's ink (screens/plugins/words `tile`).
pub(crate) fn icon_svg(item: &Json) -> Option<String> {
    const MAX: u64 = 32 * 1024;
    let dir = Path::new(item["snapshot"].as_str().or_else(|| item["dir"].as_str())?);
    let manifest = settings::manifest_in(dir)?;
    let rel = manifest["icon"].as_str()?;
    if rel.is_empty() || rel.starts_with('/') || rel.contains("..") || rel.contains('\\') || !rel.ends_with(".svg") {
        return None;
    }
    let path = dir.join(rel);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    text.trim_start().starts_with("<svg").then_some(text)
}

fn page_value(state: &str, dirs: Option<&(PathBuf, PathBuf)>, list: &[Item], templates: &[Value]) -> Value {
    let row = |i: &Item| {
        let mut json = i.json.clone();
        if let Some(svg) = icon_svg(&i.json) {
            json["icon_svg"] = Json::String(svg);
        }
        json_value(&json)
    };
    let mut fields = vec![
        ("state", Value::from(state)),
        ("list", vlist(list.iter().map(row).collect::<Vec<_>>())),
        ("templates", vlist(templates.to_vec())),
    ];
    if let Some((plugins, templates)) = dirs {
        fields.push((
            "dirs",
            Value::record([
                ("plugins", Value::from(plugins.to_string_lossy().as_ref())),
                ("templates", Value::from(templates.to_string_lossy().as_ref())),
            ]),
        ));
    }
    Value::record(fields)
}

impl Bridge {
    fn me(&self) -> Rc<Bridge> {
        self.me.borrow().upgrade().expect("the bridge is alive while its host is")
    }

    pub(crate) fn item(&self, id: &str) -> Option<Item> {
        self.items.borrow().iter().find(|i| i.id() == id).cloned()
    }

    /// Plugin `id` on `device` (none: this one), as its list says.
    pub(crate) fn item_on(&self, device: Option<&str>, id: &str) -> Option<Item> {
        match device {
            Some(device) => self.remote.item(device, id),
            None => self.item(id),
        }
    }

    /// Every module a plugin or the template stands in for now: where a
    /// screen that fails falls back to Nia's own (screens/plugins).
    fn replaced(&self) -> Vec<Value> {
        let loaded = self.loaded.borrow();
        let mut out: Vec<Value> = self
            .items
            .borrow()
            .iter()
            .filter(|i| loaded.iter().any(|p| p.name == i.id()) && i.may("ui.replace"))
            .flat_map(|i| i.json["ui"]["replace"].as_array().cloned().unwrap_or_default())
            .filter_map(|m| m.as_str().map(Value::from))
            .collect();
        out.extend(
            self.overlay
                .borrow()
                .from_template
                .iter()
                .filter(|rel| rel.ends_with(".luau"))
                .map(|rel| Value::from(templates::module_of(rel).as_str())),
        );
        out
    }

    pub(crate) fn templates_dir(&self) -> Option<PathBuf> {
        self.templates_root.clone()
    }

    /// The engine's list, as it changes.
    fn heard(&self, frame: &Json) {
        let mut list: Vec<Item> = frame["plugins"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|json| Item { json: json.clone() })
            .collect();
        list.sort_by_key(|a| a.name().to_lowercase());
        if let (Some(p), Some(t)) = (frame["dirs"]["plugins"].as_str(), frame["dirs"]["templates"].as_str()) {
            *self.dirs.borrow_mut() = Some((PathBuf::from(p), PathBuf::from(t)));
        }
        // The engine's word on the account's signing keys (a key added on
        // another device, this device's revoked): said by the host, once.
        for notice in frame["key_notices"].as_array().into_iter().flatten() {
            if let (Some(id), Some(words)) = (notice["id"].as_str(), notice["words"].as_str())
                && self.told.borrow_mut().insert(format!("key-notice:{id}"))
            {
                host_bar::notice(host_bar::Notice::key(notice["kind"].as_str().unwrap_or(""), notice["device"].as_str(), words));
            }
        }
        // One removed, or put back from elsewhere under the same id, starts
        // afresh: nothing it left (its queues, what it set, its saved state)
        // reaches what's installed now.
        let gone = gone(&self.items.borrow(), &list);
        *self.items.borrow_mut() = list;
        for (id, old) in &gone {
            self.forget(id, old);
        }
        self.state.set("ready");
        // `NIA_ZGX_REVIEW=<id>` (development): that plugin's sheet at
        // launch, its window serving devtools (run without --inspect).
        if let Some(id) = crate::dev::switch("NIA_ZGX_REVIEW").and_then(|v| v.into_string().ok())
            && !self.reviewed.replace(true)
        {
            consent::review(&self.me(), &id, None);
        }
        if let Some(c) = &*self.consent.borrow() {
            c.follow(self);
        }
        self.apply();
        // One removed is unloaded now: what its VM held to the last (a
        // `ui.persist` it set as it went) goes too.
        for (id, _) in &gone {
            if !self.loaded.borrow().iter().any(|p| &p.name == id) {
                forget_state(&self.host, id);
            }
        }
    }

    /// Plugin `id` (as `old` was) is gone: what this side keeps of it goes
    /// too. Its calls and messages waiting, its records, its problems and
    /// failure, the sidebar's filter if it could set it, and its scripts'
    /// state (`ui.state`, `ui.persist`: what zgx holds of it this run, its
    /// writes waiting, and `<app data>/script-state/plugin:<id>/`), before
    /// the reload that unloads it or loads the one put back, so that one
    /// starts from its `initial`s. (Its storage is the engine's to remove.)
    fn forget(&self, id: &str, old: &Item) {
        if let Some(calls) = self.calls.borrow_mut().get_mut(id) {
            calls.list.clear();
        }
        if let Some(inbox) = self.inbox.borrow_mut().get_mut(id) {
            inbox.list.clear();
        }
        // What it was told goes with it: nothing of it is told again.
        TOLD.with(|told| told.borrow_mut().retain(|(to, _), _| to != id));
        self.problems.borrow_mut().remove(id);
        self.costs.borrow_mut().remove(id);
        self.failed_plugins.borrow_mut().forget(id);
        if grants::sidebar_filter(&old.permissions(), &old.change()) {
            self.host.shared("sidebar.filter", Value::Nil).set(Value::Nil);
        }
        forget_state(&self.host, id);
    }

    /// What zgx should load, from the list and your templates: set and
    /// reloaded when it changes.
    fn apply(&self) {
        let items = self.items.borrow().clone();
        let want: Vec<Script> = items
            .iter()
            .filter(|i| !self.failed_plugins.borrow_mut().holds(i.id(), i.hash()))
            .filter_map(Item::script)
            .collect();
        for plugin in &want {
            self.expose(&plugin.name);
        }
        // Where each may reach, before anything of it runs.
        self.network.set(items.iter().filter(|i| want.iter().any(|p| p.name == i.id())).map(|i| (i.id().to_string(), i.network_hosts())));
        // Each one's own words (`locales/`, read again: a new version brings
        // its own), for the SDK's `nia.t`.
        for item in items.iter().filter(|i| want.iter().any(|p| p.name == i.id())) {
            if let Some(dir) = item.json["snapshot"].as_str() {
                let words = locales::read(Path::new(dir));
                self.tell(item.id(), "locales", json_value(&words));
            }
        }
        // Menus of plugins no longer loaded go with them.
        let loading: HashSet<String> = want.iter().map(|p| p.name.clone()).collect();
        self.host.shared("sidebar.filter_by", Value::Nil).set(filter_by(&items));
        let before = self.item_menus.borrow().len();
        self.item_menus.borrow_mut().retain(|id, _| loading.contains(id));
        if self.item_menus.borrow().len() != before {
            self.publish_menus();
        }
        // Its pull requests' watches too.
        self.gh.borrow_mut().retain(|id, _| loading.contains(id));
        // What it stored, as it is on disk now: removing a plugin takes its
        // storage (the engine's), so one installed again starts empty
        // rather than from what this run still held.
        for (id, held) in self.stores.borrow_mut().iter_mut() {
            if !loading.contains(id) {
                let now = store::load(id);
                if *held != now {
                    *held = now;
                    let value = json_value(&Json::Object(held.clone()));
                    self.tell(id, "store", value);
                }
            }
        }
        // Settings: a page each for those on that declare some.
        self.sync_settings(&items, &loading);
        // Pages too.
        let before = self.pages.borrow().len();
        self.pages.borrow_mut().retain(|id, _| loading.contains(id));
        if self.pages.borrow().len() != before {
            self.publish_pages();
        }
        self.publish_page();
        let (sources, list) = self.sources(false);
        self.publish_records(&sources, &list);
        if *self.loaded.borrow() == want {
            return;
        }
        *self.loaded.borrow_mut() = want.clone();
        self.host.set_scripts(want);
        // (Before the window's first load: that load takes them.)
        if !self.first_load.get() {
            self.reload();
            // (What each was told, told again: one that has just loaded
            // knows nothing of what came before it.)
            self.tell_all();
        }
    }

    fn reload(&self) {
        if let Err(error) = self.host.reload() {
            eprintln!("nia-zgx: the window didn't reload with its plugins: {error}");
            self.blame(&error);
        }
    }

    /// `blame`, after this turn.
    /// A plugin watch answered `setup_incomplete`: Settings → Plugins says
    /// to finish setting up, and once the account is set up it's watched
    /// `again`, and the list follows.
    fn wait_for_setup(self: &Rc<Self>, again: crate::engine::rpc::Again) {
        if self.state.get() != "setup" {
            eprintln!("nia-zgx: plugins: waiting for the account's setup to be finished");
            self.state.set("setup");
            self.publish_page();
        }
        let me = Rc::downgrade(self);
        self.tasks.spawn(async move {
            crate::auth::set_up().await;
            let Some(b) = me.upgrade() else { return };
            if b.state.get() == "setup" {
                b.state.set("loading");
                b.publish_page();
            }
            again();
        });
    }

    fn later_blame(&self, error: String) {
        let me = Rc::downgrade(&self.me());
        self.tasks.spawn(async move {
            if let Some(b) = me.upgrade() {
                b.blame(&error);
            }
        });
    }

    /// The template file or plugin `error` is on, if any, makes way. An
    /// error the window couldn't load past (`reload`'s) that isn't on one of
    /// the template's files is on its whole: Nia's own comes back.
    fn blame(&self, error: &str) {
        self.blame_as(error, false);
    }

    fn blame_as(&self, error: &str, loading: bool) {
        // A preview asking for what it can't have yet isn't broken. (One that
        // can't load without it makes way like any, until it's kept.)
        if !loading && preview::refused(error) {
            return;
        }
        let loaded = self.loaded.borrow().clone();
        if let Some(id) = recovery::blame(error, &loaded) {
            self.plugin_failed(&id, error);
            return;
        }
        let Some(root) = self.templates_dir() else { return };
        let overlay = self.overlay.borrow().clone();
        if overlay.template == live::BUILTIN {
            return;
        }
        match live::blame(error, &root, &overlay) {
            Some(rel) if rel == "app.luau" => self.template_broken(error),
            Some(rel) => self.file_failed(&rel, error),
            None if loading => self.template_broken(error),
            None => {}
        }
    }

    /// Plugin `id` failed: withdrawn, everything it added with it, until a
    /// new version or an edit of it arrives.
    pub(crate) fn plugin_failed(&self, id: &str, error: &str) {
        let Some(item) = self.item(id) else { return };
        if !self.failed_plugins.borrow_mut().fail(id, item.hash(), &recovery::reason(error)) {
            return;
        }
        eprintln!("nia-zgx: plugin {id} failed and is withdrawn: {}", recovery::first_line(error));
        let why = self.failed_plugins.borrow().why(id).unwrap_or_default().to_string();
        self.request(
            "plugin_failed",
            item.name(),
            Value::record([("id", Value::from(id)), ("error", Value::from(why.as_str()))]),
        );
        self.apply();
    }

    /// The active template's file `rel` failed: Nia's own shows in its
    /// place until the file changes.
    fn file_failed(&self, rel: &str, error: &str) {
        let Some(root) = self.templates_dir() else { return };
        let id = self.overlay.borrow().template.clone();
        let version = live::file_stamp(&root.join(&id).join(rel));
        if !self.failed_files.borrow_mut().fail(&format!("{id}:{rel}"), &version, error) {
            return;
        }
        let n = {
            let mut fallbacks = self.fallbacks.borrow_mut();
            let n = fallbacks.entry(id.clone()).or_default();
            *n += 1;
            *n
        };
        if n > MOST_FALLBACKS {
            self.template_broken(error);
            return;
        }
        eprintln!("nia-zgx: template {id}: {rel} failed, showing Nia's own: {}", recovery::first_line(error));
        let what = if rel.ends_with(".luau") { templates::title(&templates::module_of(rel)) } else { rel.to_string() };
        self.request("template_failed", &what, Value::from(rel));
        self.look();
    }

    /// The active template can't run: the window goes back to Nia's own
    /// whole, and the template shows as broken until it's edited.
    fn template_broken(&self, error: &str) {
        let Some(root) = self.templates_dir() else { return };
        let id = self.overlay.borrow().template.clone();
        if id == live::BUILTIN {
            return;
        }
        if !self.broken.borrow_mut().fail(&id, &live::template_stamp(&root.join(&id)), error) {
            return;
        }
        eprintln!("nia-zgx: template {id} can't run, showing Nia's own: {}", recovery::first_line(error));
        let name = template_name(&root, &id);
        self.request("template_broken", &name, Value::from(id.as_str()));
        self.look();
    }

    /// The window's interface, brought up to date: Nia's own as this build
    /// has it, the active template on top (less what failed), and reloaded
    /// if anything in it changed.
    ///
    /// The file work runs off this thread, in two steps: a survey (`ui/`
    /// and the template as they stand, by a stat each; `.nia` copied again
    /// only if `ui/` changed), then, if what `.live` is made from changed,
    /// the compose. What failed is decided here between them. One look at
    /// a time; one asked meanwhile runs after.
    pub(crate) fn look(&self) {
        if self.looking.replace(true) {
            self.look_again.set(true);
            return;
        }
        let Some(root) = self.templates_dir() else {
            self.looking.set(false);
            return;
        };
        let me = Rc::downgrade(&self.me());
        let last = self.laid.borrow().ui_stamp.clone();
        self.tasks.spawn(async move {
            let ui = crate::ui_dir();
            let survey = {
                let root = root.clone();
                off_thread(move || live::survey(&ui, &root, (!last.is_empty()).then_some(last.as_str()))).await
            };
            let Some(b) = me.upgrade() else { return };
            if let Some(survey) = survey {
                b.clone().looked(&root, survey).await;
            }
            b.looking.set(false);
            if b.look_again.replace(false) {
                b.look();
            }
        });
    }

    /// A look's second half: what failed decided, `.live` composed if what
    /// it's made from changed, and the window told.
    async fn looked(self: Rc<Self>, root: &Path, survey: live::Survey) {
        if let Err(error) = &survey.synced {
            eprintln!("nia-zgx: Nia's own interface wasn't copied: {error}");
            return;
        }
        let id = survey.id.clone();
        let whole_failed = id != live::BUILTIN && self.broken.borrow_mut().holds(&id, &survey.template_stamp);
        let failed: BTreeSet<String> = {
            let mut failures = self.failed_files.borrow_mut();
            survey.files.iter().filter(|(rel, at)| failures.holds(&format!("{id}:{rel}"), at)).map(|(rel, _)| rel.clone()).collect()
        };
        let want = live::Laid { ui_stamp: survey.ui_stamp, id: id.clone(), template_stamp: survey.template_stamp, whole_failed, failed };
        let compose = *self.laid.borrow() != want;
        // Only Nia's own ui/ changed (a save while developing): the host
        // watches `.live`, so the files laid down reload it once, as any
        // save. A template switched, edited or set aside reloads here, its
        // failure to load blamed on the template (`blame_as`, loading).
        let template = {
            let l = self.laid.borrow();
            l.id != want.id || l.template_stamp != want.template_stamp || l.whole_failed != want.whole_failed || l.failed != want.failed
        };
        // Whether it runs with Nia's powers (preview.rs), known before the
        // window reloads into it, so a preview's first line already runs
        // gated; judged from what's laid, never the folder as it is later.
        // With anything to lay, the template is copied once (`live::snapshot`,
        // off this thread), that copy judged, and laid from (here and in the
        // switch's own lay-downs): no edit comes between. Else what was laid
        // is judged again against what you kept now.
        // (Also when there's nothing new to lay but a switch from a preview
        // to one with an app of its own lays it again: from a copy, judged.)
        // (What runs now, read once for this look: the switch's own.)
        let was_previewing = preview::current();
        let lays_again = lays_again(was_previewing.is_some(), &self.overlay.borrow(), self.trust.borrow().as_ref(), &id);
        let copy = if id != live::BUILTIN && (compose || lays_again) {
            let (at, of) = (root.to_path_buf(), id.clone());
            off_thread(move || live::snapshot(&at, &of).ok()).await.flatten()
        } else {
            None
        };
        // A copy is laid (here, and in the switch's own lay-downs).
        let compose = compose || copy.is_some();
        let judged = match &copy {
            Some((at, plain)) => {
                let (at, plain, of) = (at.clone(), *plain, id.clone());
                off_thread(move || preview::judged(&of, &at, plain)).await.map(|(official, digest)| live::Judged { id: id.clone(), official, digest })
            }
            // (Nothing to lay: what was laid, judged then.)
            None if !compose => self.trust.borrow().clone().filter(|j| j.id == id),
            None => None,
        };
        let trusted = id == live::BUILTIN || judged.as_ref().is_some_and(|j| j.official || preview::kept(&j.id, &j.digest));
        let was = self.laid.borrow().id.clone();
        let name = template_name(root, &id);
        // What a preview saved is kept with it, or goes with it; what failed
        // only because it was one is tried again (`Bridge::blame_as`).
        // (Kept or let go as what comes next loads: `Switch::finish`.)
        let kept = trusted && was_previewing.as_ref().is_some_and(|p| p.id == id);
        let switch = preview::Switch::begin((!trusted).then(|| preview::Preview { id: id.clone(), name: name.clone() }), id != live::BUILTIN);
        let retry = kept && {
            let files = self.failed_files.borrow_mut().forget_under(&format!("{id}:"));
            let whole = self.broken.borrow().why(&id).is_some();
            self.broken.borrow_mut().forget(&id);
            self.fallbacks.borrow_mut().remove(&id);
            files || whole
        };
        // A switch you didn't make here (an agent's use_template, a file
        // written by hand): said by the host, whatever the template shows.
        // (After a lay-down that failed, what ran before is unknown, `was`
        // empty: no switch to tell of, though what you chose is used up.)
        if was != id && !self.chose.replace(false) && !was.is_empty() {
            let by_chat = std::fs::read(root.join(".active.by.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<Json>(&b).ok())
                .is_some_and(|v| v["chat"].as_str().is_some_and(|c| !c.is_empty()));
            host_bar::notice(host_bar::Notice::switched(&name, id == live::BUILTIN, by_chat, !trusted));
        }
        let mut changed = 0;
        let mut was_laid = true;
        let want_again = want.clone();
        let source = copy.as_ref().map(|(at, _)| at.clone());
        let laid_judged = if id == live::BUILTIN { Some(live::Judged { id: id.clone(), ..Default::default() }) } else { judged.clone() };
        if compose && (id == live::BUILTIN || source.is_some()) {
            let (id, failed, whole) = (want.id.clone(), want.failed.clone(), want.whole_failed);
            match lay_down(root, id, source.clone(), failed, whole, want, laid_judged.clone(), &self.laid, &self.trust, &self.overlay).await {
                Ok(n) => changed = n,
                Err(error) => {
                    was_laid = false;
                    eprintln!("nia-zgx: the template wasn't laid over Nia's own: {error}");
                }
            }
        } else if compose {
            was_laid = false;
            eprintln!("nia-zgx: the template wasn't laid over Nia's own: it couldn't be copied");
        }
        self.publish_templates();
        self.publish_page();
        // The window loads what comes next (`Switch::finish`); a switch from
        // a preview reloads whether or not anything new was laid (what shows
        // may be the one before still, its last reload failed).
        let lay = {
            let (me, root) = (self.clone(), root.to_path_buf());
            move |which: preview::Lay| me.clone().lay_for_switch(root.clone(), which, want_again.clone(), source.clone(), laid_judged.clone())
        };
        let owed = preview::reload_owed();
        let own_app = self.overlay.borrow().from_template.iter().any(|rel| nia_plugin_guard::path::fold(rel) == "app.luau");
        let finished = switch.finish(was_laid, kept || (changed > 0 && template), own_app, &self.host, lay).await;
        if let preview::Finished::Failed { error, lifted } = finished {
            eprintln!("nia-zgx: the window didn't reload: {}", recovery::first_line(&error));
            self.blame_as(&error, true);
            // (What shows loaded under the preview before, a load owed:
            // looked at again at once, and then at each change till one loads.)
            if lifted && !owed {
                self.look();
            } else if lifted {
                eprintln!("nia-zgx: the window still owes a load: tried again at the next change");
            }
        }
        // What failed as a preview, laid down as it is now.
        if retry {
            self.look();
        }
    }

    /// For a switch (`preview::Switch::finish`): Nia's own laid in
    /// `.live`, or `want` again. Whether it was.
    async fn lay_for_switch(self: Rc<Self>, root: PathBuf, which: preview::Lay, want: live::Laid, copy: Option<PathBuf>, judged: Option<live::Judged>) -> bool {
        let next = which == preview::Lay::Next;
        let (id, failed, whole) = if next { (want.id.clone(), want.failed.clone(), want.whole_failed) } else { (live::BUILTIN.to_string(), BTreeSet::new(), false) };
        // (Nia's own in `.live`: what the next look finds isn't what it
        // asks for, so it lays that down again. What comes next laid again
        // from the same copy as was judged.)
        let (then, source, judged) = if next {
            (want, copy, judged)
        } else {
            (live::Laid::default(), None, Some(live::Judged { id: live::BUILTIN.into(), ..Default::default() }))
        };
        match lay_down(&root, id, source, failed, whole, then, judged, &self.laid, &self.trust, &self.overlay).await {
            Ok(_) => true,
            Err(error) => {
                eprintln!("nia-zgx: the template wasn't laid over Nia's own: {error}");
                false
            }
        }
    }

    /// The watched files looked at again (a switch changes which).
    fn rewatch(&self) {
        if let Some(rewatch) = &*self.rewatch.borrow() {
            rewatch.send(());
        }
    }

    /// The templates page's data: each template, the active one, and how
    /// each stands.
    fn publish_templates(&self) {
        let Some(root) = self.templates_dir() else { return };
        let active = self.overlay.borrow().template.clone();
        let mut list = Vec::new();
        let mut status = serde_json::Map::new();
        let installed = live::installed(&root);
        // Each template's own theme (its theme.luau, as data), for the Themes
        // page (src/themes.rs).
        crate::themes::set_templates(
            installed
                .iter()
                .filter(|t| t.id != live::BUILTIN)
                .map(|t| crate::themes::TemplateTheme { template: t.id.clone(), name: t.name.clone(), file: self.looks.theme_file(&root, &t.id) })
                .collect(),
        );
        for t in installed {
            let broken = self.broken.borrow().why(&t.id).map(String::from);
            let errors: BTreeMap<String, String> = live::files(&root.join(&t.id), |_| true)
                .keys()
                .filter_map(|rel| self.failed_files.borrow().why(&format!("{}:{rel}", t.id)).map(|why| (rel.clone(), why.to_string())))
                .collect();
            let (state, error) = if let Some(why) = &broken {
                ("broken", Some(why.clone()))
            } else if let Some((rel, why)) = errors.iter().next() {
                ("errors", Some(format!("{rel}: {why}")))
            } else if t.out_of_date {
                ("out_of_date", None)
            } else {
                ("ok", None)
            };
            if broken.is_some() || !errors.is_empty() {
                let mut entry = json!({ "files": errors });
                if let Some(why) = &broken {
                    entry["root"] = Json::String(why.clone());
                }
                status.insert(t.id.clone(), entry);
            }
            let mut fields = vec![
                ("id", Value::from(t.id.as_str())),
                ("name", Value::from(t.name.as_str())),
                ("description", Value::from(t.description.as_str())),
                ("author", Value::from(t.author.as_str())),
                ("version", Value::from(t.version.as_str())),
                ("nia_version", Value::from(t.nia_version.as_str())),
                ("builtin", Value::from(t.id == live::BUILTIN || t.official.is_some())),
                ("active", Value::from(t.id == active)),
                ("status", Value::from(state)),
            ];
            if let Some(error) = error {
                fields.push(("error", Value::from(error.as_str())));
            }
            // The colours its preview is drawn in (looks.rs): none for one
            // that changes none of Nia's.
            let look = self.looks.look(&root, &t.id);
            if !look.is_null() {
                fields.push(("look", json_value(&look)));
            }
            // Someone's, from a package: who signed it, where it came from
            // (never a local path), and a newer version found there.
            if let Some(imported) = &t.imported {
                let mut imported = imported.clone();
                if let Some(source) = imported.get_mut("source").and_then(Json::as_object_mut) {
                    source.retain(|k, _| matches!(k.as_str(), "kind" | "url" | "ref"));
                }
                if let Some(found) = template_update(&root, &t.id, imported["hash"].as_str().unwrap_or("")) {
                    fields.push(("update", json_value(&found)));
                }
                fields.push(("imported", json_value(&imported)));
            }
            list.push(Value::record(fields));
        }
        // Packages waiting for you to allow them (an agent's import_template,
        // or one brought in here). `here`: its window opened as it came, so
        // the app gives it no notice as well (screens/plugins/waiting).
        let mut pending = live::pending(&root);
        for p in &mut pending {
            let name = p["pending"].as_str().unwrap_or("").to_string();
            p["here"] = json!(self.told.borrow().contains(&format!("template:{name}")));
        }
        templates::write_if_changed(&root.join(live::STATUS), &Json::Object(status));
        self.templates_page.set(Value::record([
            ("state", Value::from("ready")),
            ("active", Value::from(active.as_str())),
            ("dir", Value::from(root.to_string_lossy().as_ref())),
            ("list", vlist(list)),
            ("pending", vlist(pending.iter().map(json_value).collect())),
        ]));
    }

    /// Settings → Plugins brought up to date, once what asked has settled:
    /// asks in a row (a launch makes several: the view known, the engine's
    /// list, its look) make one, after [`PAGE_SETTLE`] ([`PAGE_SETTLE_LAUNCH`]
    /// for a launch's first). It walks every element of the window (a tenth
    /// of a second of a launch's main thread), and nothing a launch shows
    /// reads it.
    fn publish_page(&self) {
        if cfg!(test) {
            return self.publish_page_now();
        }
        if self.page_due.replace(true) {
            return;
        }
        let settle = if self.page_published.get() { PAGE_SETTLE } else { PAGE_SETTLE_LAUNCH };
        let me = Rc::downgrade(&self.me());
        self.tasks.spawn(async move {
            zgx::timer::sleep(settle).await;
            if let Some(b) = me.upgrade() {
                b.page_due.set(false);
                b.page_published.set(true);
                b.publish_page_now();
            }
        });
    }

    fn publish_page_now(&self) {
        // A plugin that failed here shows so, with why, whatever the engine
        // says of it; one placed where the template in use has nothing says
        // where it won't show, and one whose place zgx refused says why.
        // What the window running now names (its template's, or Nia's),
        // as zgx reports it, and what each contribution does now.
        let (ids, classes, tree) = self.elements_report().map(|r| elements::from_report(&r)).unwrap_or_default();
        let contributions = self.host.contributions();
        let items: Vec<Item> = self
            .items
            .borrow()
            .iter()
            .map(|i| {
                let mut i = i.clone();
                if let Some(why) = self.failed_plugins.borrow().why(i.id()) {
                    i.json["failed"] = Json::String(why.to_string());
                }
                // A shortcut it lost to Nia's (or another plugin's).
                if let Some(lost) = SHORTCUTS_TAKEN.with(|t| t.borrow().get(i.id()).cloned())
                    && !lost.is_empty()
                {
                    let name_of = |id: &str| self.item(id).map_or_else(|| id.to_string(), |p| p.name().to_string());
                    i.json["problem"] = Json::String(shortcut_notice(&lost, name_of));
                }
                if let Some((hash, words)) = self.problems.borrow().get(i.id())
                    && hash == i.hash()
                {
                    i.json["problem"] = Json::String(words.clone());
                }
                if i.status() == "on" {
                    let mine: Vec<&zgx_script::ContributionReport> = contributions.iter().filter(|c| c.script == i.id()).collect();
                    // Matching nothing now, and named nowhere in the window
                    // (a page not open now still names its parts).
                    let nowhere: std::collections::BTreeSet<String> = mine
                        .iter()
                        .filter(|c| c.matches == 0 && c.error.is_none() && !ids.is_empty())
                        .map(|c| c.target.clone())
                        .collect();
                    let mut missing: Vec<Json> = Vec::new();
                    for target in elements::not_shown(&nowhere, &ids, &classes) {
                        let place = Json::String(elements::place(&target).to_string());
                        if !missing.contains(&place) {
                            missing.push(place);
                        }
                    }
                    if !missing.is_empty() {
                        i.json["hidden"] = Json::Array(missing);
                    }
                    if i.json["problem"].is_null()
                        && let Some(c) = mine.iter().find(|c| c.error.is_some())
                    {
                        i.json["problem"] = Json::String(problem_words(i.name(), &c.target, None, c.error.as_deref().unwrap_or("")));
                    }
                    // Past its budget: said, if nothing worse is.
                    if i.json["problem"].is_null()
                        && let Some(slow) = self.costs.borrow().get(i.id()).and_then(surfaces::cost_words)
                    {
                        i.json["problem"] = Json::String(slow);
                    }
                }
                i
            })
            .collect();
        let mut page = page_value(self.state.get(), self.dirs.borrow().as_ref(), &items, &[]);
        if let Value::Map(fields) = &page {
            let mut fields: Vec<zgx_script::Field> = fields.to_vec();
            fields.push(zgx_script::Field::from(("replaced", vlist(self.replaced()))));
            page = Value::record(fields);
        }
        self.page.set(page);
        if !ids.is_empty() {
            write_elements(&elements::describe(&ids, &classes, tree));
        }
    }

    /// zgx's report of the window's elements, once its view is known.
    fn elements_report(&self) -> Option<zgx_script::ElementsReport> {
        let ui = self.ui.upgrade()?;
        let view = self.view.borrow();
        Some(self.host.elements(&ui, view.as_ref()?))
    }

    /// What records are made from, as the window has it: followed (`track`,
    /// from the records' effect) or only read. The open chat's messages are
    /// followed only while a plugin may read them.
    fn sources(&self, track: bool) -> (records::Sources, Value) {
        let read = |key: &str| {
            let signal = self.host.shared(key, Value::Nil).signal();
            let value = if track { signal.get() } else { signal.with_untracked(Value::clone) };
            value_json(&value)
        };
        let messages_wanted = self.items.borrow().iter().any(|i| i.status() == "on" && records::reads_messages(&i.permissions()));
        // (No plugin reading them: nothing is made of a whole transcript.)
        let messages = if messages_wanted { read("chat.messages") } else { Json::Null };
        // The session list itself: records are made from it directly (no text of a
        // whole account, on the main thread, each time the list moves).
        let signal = self.host.shared("sessions", Value::Nil).signal();
        let all = if track { signal.get() } else { signal.with_untracked(Value::clone) };
        let sources = records::Sources {
            sessions: Json::Null,
            messages,
            profile: read("plugins.profile"),
            hide_emails: read("plugins.hide_emails").as_bool().unwrap_or(false),
        };
        (sources, all)
    }

    /// Each plugin's records, from `sources`, holding what it may read.
    fn publish_records(&self, sources: &records::Sources, list: &Value) {
        let items = self.items.borrow().clone();
        for item in items.iter().filter(|i| i.status() == "on") {
            let value = records::published(&item.permissions(), &item.change(), sources, list);
            self.tell(item.id(), "records", value);
        }
    }

    /// What the plugin `id` is told, in its own state (`plugin.<id>.<name>`):
    /// only that plugin reads it (zgx 0.2: a script's `ui.state` is its
    /// own, and the shared state is the app's and every script's). A plugin
    /// that hasn't loaded yet starts from it when it does (`tell_state`).
    fn tell(&self, id: &str, name: &str, value: Value) {
        tell_state(&self.host, id, name, value);
    }

    /// What each plugin was told, told again: one that has just loaded
    /// knows nothing of what came before it.
    fn tell_all(&self) {
        let all: Vec<(String, String, Value)> = TOLD.with(|told| {
            told.borrow()
                .iter()
                .map(|((id, name), value)| (id.clone(), name.clone(), value.clone()))
                .collect()
        });
        // (Set with no borrow held: a plugin's effects run at once.)
        for (id, name, value) in all {
            let _ = self.host.set_state(&slot(&id, &name), value);
        }
    }

    /// The app's own state that only an allowed plugin may read
    /// (`grants::SHARED_GATED`), as it is.
    fn gated(&self, name: &str) -> Option<Value> {
        self.gated.borrow().get(name).cloned()
    }

    /// The app's own state that only an allowed plugin may read, said by
    /// the app's own script (a plugin may not say it): what changed, those
    /// reading it hear.
    fn gated_set(&self, name: &str, value: Value) {
        self.gated.borrow_mut().insert(name.to_string(), value);
        let now = self.gated_tick.signal().with_untracked(Value::clone);
        let next = now.to_json().parse::<f64>().unwrap_or(0.0) + 1.0;
        self.gated_tick.set(Value::from(next));
    }

    /// A plugin's node couldn't be built where it was placed: said once, in
    /// words, on its row in Settings → Plugins.
    fn problem(&self, plugin: &str, problem: &Value) {
        let Some(item) = self.item(plugin) else { return };
        let words = problem_words(
            item.name(),
            &problem.field("at").map(text).unwrap_or_default(),
            problem.field("need").map(text).as_deref(),
            &problem.field("error").map(text).unwrap_or_default(),
        );
        let mut problems = self.problems.borrow_mut();
        if problems.get(plugin).is_some_and(|(hash, said)| hash == item.hash() && *said == words) {
            return;
        }
        eprintln!("nia-zgx: plugin {plugin}: {words}");
        problems.insert(plugin.to_string(), (item.hash().to_string(), words));
        drop(problems);
        self.publish_page();
    }

    /// Something for the app to do (screens/plugins runs each once).
    fn request(&self, kind: &str, title: &str, value: Value) {
        let seq = self.request_seq.get() + 1;
        self.request_seq.set(seq);
        let mut list = self.request_list.borrow_mut();
        list.push(Value::record([
            ("seq", Value::from(seq as f64)),
            ("kind", Value::from(kind)),
            ("title", Value::from(title)),
            ("value", value),
        ]));
        let len = list.len();
        if len > REQUESTS {
            list.drain(..len - REQUESTS);
        }
        let value = vlist(list.clone());
        drop(list);
        self.requests.set(value);
    }

    fn publish_menus(&self) {
        let all: Vec<Value> = self.item_menus.borrow().values().flat_map(|items| items.iter().cloned()).collect();
        // Each plugin's own menus' items, to it alone (plugin_menus).
        for plugin in self.exposed.borrow().iter() {
            self.tell(plugin, "menu_items", vlist(plugin_menus::offered_to(plugin, &all)));
        }
        self.menus.set(vlist(all));
    }

    // -- calls --------------------------------------------------------------

    // (Setting a plugin's shared state runs its effects at once, and a
    // plugin answers from them: no borrow is held across a `set`.)

    fn push_call(&self, plugin: &str, id: String, kind: &str, fields: Vec<(&str, Value)>) {
        let value = {
            let mut calls = self.calls.borrow_mut();
            let entry = calls.entry(plugin.into()).or_default();
            let mut record = vec![("id", Value::from(id.as_str())), ("kind", Value::from(kind))];
            record.extend(fields);
            entry.list.push((id, Value::record(record)));
            vlist(entry.list.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>())
        };
        self.tell(plugin, "calls", value);
    }

    fn take_call(&self, plugin: &str, id: &str) -> Option<Value> {
        let (call, value) = {
            let mut calls = self.calls.borrow_mut();
            let entry = calls.get_mut(plugin)?;
            let at = entry.list.iter().position(|(c, _)| c == id)?;
            let (_, call) = entry.list.remove(at);
            (call, vlist(entry.list.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>()))
        };
        self.tell(plugin, "calls", value);
        Some(call)
    }

    /// An agent's call of a plugin's tool, from the engine.
    fn tool_call(&self, call: &Json) {
        if std::env::var_os("NIA_ZGX_PLUGIN_LOG").is_some() {
            eprintln!("nia-zgx: plugins: a tool call: {call}");
        }
        let id = call["callId"].as_str().unwrap_or("").to_string();
        let plugin = call["plugin"].as_str().unwrap_or("").to_string();
        if id.is_empty() {
            return;
        }
        if let Some(why) = self.failed_plugins.borrow().why(&plugin) {
            let name = self.item(&plugin).map(|i| i.name().to_string()).unwrap_or(plugin.clone());
            answer_tool(id, false, Json::Null, format!("{name} stopped working: {why}"));
            return;
        }
        // An agent asking where the plugin's nodes are (`plugin_status`).
        if let Some(tool @ ("@status" | "@snapshot")) = call["tool"].as_str() {
            self.status_call(&plugin, id, tool == "@snapshot");
            return;
        }
        let loaded = self.loaded.borrow().iter().any(|p| p.name == plugin && plugin != "templates");
        if !loaded {
            let name = self.item(&plugin).map(|i| i.name().to_string()).unwrap_or(plugin.clone());
            answer_tool(id, false, Json::Null, format!("{name} isn't on in Nia right now"));
            return;
        }
        let mut fields = vec![
            ("tool", Value::from(call["tool"].as_str().unwrap_or(""))),
            ("args", json_value(&call["args"])),
        ];
        if let Some(chat) = call["chatId"].as_str() {
            fields.push(("chat", Value::from(chat)));
        }
        self.push_call(&plugin, id, "tool", fields);
    }

    /// The plugin answered a call.
    fn result(&self, plugin: &str, answer: &Value) {
        if std::env::var_os("NIA_ZGX_PLUGIN_LOG").is_some() {
            eprintln!("nia-zgx: plugins: {plugin} answered {}", answer.to_json());
        }
        let id = answer.field("id").map(text).unwrap_or_default();
        let Some(call) = self.take_call(plugin, &id) else { return };
        if call.field("kind").map(text).as_deref() == Some("where") {
            self.status_answer(plugin, id, &call, answer);
            return;
        }
        if call.field("kind").map(text).as_deref() != Some("tool") {
            return;
        }
        let ok = answer.field("ok").is_some_and(Value::truthy);
        let value = answer.field("value").map(value_json).unwrap_or(Json::Null);
        let error = answer.field("error").map(text).unwrap_or_default();
        answer_tool(id, ok, value, error);
    }

    /// A message from the same plugin on another of your devices.
    fn message(&self, message: &Json) {
        let plugin = message["plugin"].as_str().unwrap_or("").to_string();
        let value = {
            let mut inbox = self.inbox.borrow_mut();
            let entry = inbox.entry(plugin.clone()).or_default();
            entry.seq += 1;
            let mut fields = vec![
                ("seq", Value::from(entry.seq as f64)),
                ("from", json_value(&message["from"])),
                ("data", json_value(&message["data"])),
                ("at", Value::from(message["at"].as_f64().unwrap_or(0.))),
            ];
            // A service's event (`nia.emit`), for `nia.service(device):on`;
            // `here`: this device's own service.
            if let Some(event) = message["event"].as_str() {
                fields.push(("event", Value::from(event)));
                fields.push(("here", Value::from(message["here"].as_bool().unwrap_or(false))));
            }
            entry.list.push(Value::record(fields));
            let len = entry.list.len();
            if len > INBOX {
                entry.list.drain(..len - INBOX);
            }
            vlist(entry.list.clone())
        };
        self.tell(&plugin, "inbox", value);
    }

    fn ack(&self, plugin: &str, seq: f64) {
        let value = {
            let mut inbox = self.inbox.borrow_mut();
            let Some(entry) = inbox.get_mut(plugin) else { return };
            entry.list.retain(|m| m.field("seq").and_then(as_f64).is_some_and(|s| s > seq));
            vlist(entry.list.clone())
        };
        self.tell(plugin, "inbox", value);
    }

    // -- the actions --------------------------------------------------------

    /// Plugin `id`'s own shared state and actions, once.
    /// Whether the plugin `id` may call its own now: a plugin only its own
    /// (zgx 0.2: every script is equal, so Nia holds them apart); the
    /// app's own script any of them (it is Nia: it runs a menu item a
    /// plugin added), unless a template runs as a preview — it reaches no
    /// plugin's powers.
    fn own_may(&self, id: &str) -> bool {
        match calling_plugin(&self.host) {
            Some(caller) => caller == id,
            None => preview::current().is_none(),
        }
    }

    /// The plugin `id`'s own action, for that plugin alone: no other
    /// script may call it (`own_may`).
    fn own_action(&self, id: &str, name: &str, action: impl Fn(Value) + 'static) {
        let me = Rc::downgrade(&self.me());
        let id = id.to_string();
        self.host.action(format!("plugin.{id}.{name}"), move |arg| {
            let Some(b) = me.upgrade() else { return };
            if !b.own_may(&id) {
                return;
            }
            action(arg);
        });
    }

    /// The plugin `id`'s own async action, for that plugin alone: no
    /// other script may call it (`own_may`).
    fn own_async_action<F, Fut>(&self, id: &str, name: &str, action: F)
    where
        F: Fn(Value) -> Fut + Clone + 'static,
        Fut: std::future::Future<Output = Result<Value, String>> + 'static,
    {
        let me = Rc::downgrade(&self.me());
        let id = id.to_string();
        self.host.async_action(format!("plugin.{id}.{name}"), move |arg| {
            // (As `app_async_action`: the permission is read as the call is
            // taken, and the body runs only for a caller allowed it.)
            let allowed = me.upgrade().is_some_and(|b| b.own_may(&id));
            let action = action.clone();
            async move {
                if !allowed {
                    return Err("This plugin wasn't allowed to do that".to_string());
                }
                action(arg).await
            }
        });
    }

    fn expose(&self, id: &str) {
        if !self.exposed.borrow_mut().insert(id.to_string()) {
            return;
        }
        let host = &self.host;
        expose_own(host, id);
        {
            let mut calls = self.calls.borrow_mut();
            calls.entry(id.into()).or_default();
        }
        {
            let mut inbox = self.inbox.borrow_mut();
            inbox.entry(id.into()).or_default();
        }
        let plugin = id.to_string();
        let me = Rc::downgrade(&self.me());
        self.own_action(id, "result", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |answer| {
                if let Some(b) = me.upgrade() {
                    b.result(&plugin, &answer);
                }
            }
        });
        self.own_action(id, "ack", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |seq| {
                if let Some(b) = me.upgrade() {
                    b.ack(&plugin, as_f64(&seq).unwrap_or(0.));
                }
            }
        });
        self.own_async_action(id, "send", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |arg| {
                let (me, plugin) = (me.clone(), plugin.clone());
                async move {
                    let allowed = me.upgrade().and_then(|b| b.item(&plugin)).is_some_and(|i| i.may("devices"));
                    if !allowed {
                        return Err("This plugin wasn't allowed to send to your devices".to_string());
                    }
                    let to = arg.field("to").map(text).filter(|t| !t.is_empty()).unwrap_or_else(|| "*".into());
                    let data = arg.field("data").map(value_json).unwrap_or(Json::Null);
                    let reply = engine::get()
                        .call("PluginSend", json!({ "plugin": plugin, "to": to, "data": data }))
                        .await
                        .map_err(|e| engine::outcome(&e).to_string())?;
                    Ok(json_value(&reply["results"]))
                }
            }
        });
        // Its service (`nia.service(device?):call`): on this device, or on
        // another of yours. A refusal fails the promise as "<reason>: <words>".
        self.own_async_action(id, "service_call", {
            let plugin = plugin.clone();
            move |asked| {
                let plugin = plugin.clone();
                async move {
                    let asked = value_json(&asked);
                    let mut params = json!({ "plugin": plugin, "method": asked["method"], "args": asked["args"] });
                    if let Some(device) = asked["device"].as_str().filter(|d| !d.is_empty()) {
                        params["device"] = json!(device);
                    }
                    if let Some(timeout) = asked["timeout"].as_f64() {
                        params["timeout"] = json!(timeout);
                    }
                    let reply = call("CallPluginService", params).await.map_err(|e| {
                        if e.contains("unknown method") {
                            "old_engine: This device's Nia is from before plugin services".to_string()
                        } else {
                            e
                        }
                    })?;
                    if reply["ok"].as_bool() == Some(true) {
                        Ok(json_value(&reply["value"]))
                    } else {
                        Err(format!(
                            "{}: {}",
                            reply["reason"].as_str().unwrap_or("failed"),
                            reply["message"].as_str().unwrap_or("The service didn't answer")
                        ))
                    }
                }
            }
        });
        // Its agents' usage, accounts and models (`nia.usage`,
        // `nia.switch_account`, `nia.set_model`, `nia.on`, …): the
        // engine checks what this device, or the device named, allowed it
        // (plugins/agents there). A refusal fails the promise as "<reason>:
        // <words>". A default for new chats the engine allowed is this
        // window's to keep: the composer takes it (`plugins.new_chat_model`).
        self.own_async_action(id, "agents", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |asked| {
                let (me, plugin) = (me.clone(), plugin.clone());
                async move {
                    let asked = value_json(&asked);
                    let op = asked["op"].as_str().unwrap_or_default().to_owned();
                    let mut params = json!({ "plugin": plugin, "op": op, "args": asked["args"] });
                    let device = asked["device"].as_str().filter(|d| !d.is_empty()).map(str::to_owned);
                    if let Some(device) = &device {
                        params["device"] = json!(device);
                    }
                    if op == "listen" {
                        // (An empty list may come as an empty table: none.)
                        params["listeners"] = if asked["listeners"].is_array() { asked["listeners"].clone() } else { json!([]) };
                    }
                    let reply = call("PluginAgents", params).await.map_err(|e| {
                        if e.contains("unknown method") {
                            "old_engine: This device's Nia is from before plugins could read usage".to_string()
                        } else {
                            e
                        }
                    })?;
                    if reply["ok"].as_bool() != Some(true) {
                        return Err(format!(
                            "{}: {}",
                            reply["reason"].as_str().unwrap_or("failed"),
                            reply["message"].as_str().unwrap_or("Nia didn't answer")
                        ));
                    }
                    let value = &reply["value"];
                    if op == "set_default_model"
                        && device.is_none()
                        && let (Some(b), Some(harness), Some(model)) =
                            (me.upgrade(), value["provider"].as_str(), value["model"].as_str())
                    {
                        let at = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| d.as_millis() as i64);
                        b.host.shared("plugins.new_chat_model", Value::Nil).set(json_value(&json!({
                            "model": format!("{harness}/{model}"),
                            "effort": value["effort"],
                            "seq": at,
                            "by": plugin,
                        })));
                    }
                    Ok(json_value(value))
                }
            }
        });
        self.own_action(id, "menus", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |list| {
                if let Some(b) = me.upgrade() {
                    b.set_menus(&plugin, &list);
                }
            }
        });
        // An item another plugin added to one of this plugin's menus, chosen
        // there: run in the plugin that added it (plugin_menus).
        self.own_action(id, "menu_run", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |asked: Value| {
                let Some(b) = me.upgrade() else { return };
                let all: Vec<Value> = b.item_menus.borrow().values().flat_map(|items| items.iter().cloned()).collect();
                let Some((target, item)) = plugin_menus::route(&plugin, &asked, &all) else { return };
                if !b.loaded.borrow().iter().any(|p| p.name == target) {
                    return;
                }
                let context = asked.field("context").cloned().unwrap_or(Value::Nil);
                b.push_call(&target, format!("menu-{}", next_id()), "menu", vec![("item", Value::from(item.as_str())), ("args", context)]);
            }
        });
        self.own_action(id, "problem", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |problem| {
                if let Some(b) = me.upgrade() {
                    // (Told from a build: taken after it.)
                    let (me, plugin) = (Rc::downgrade(&b), plugin.clone());
                    b.tasks.spawn(async move {
                        if let Some(b) = me.upgrade() {
                            b.problem(&plugin, &problem);
                        }
                    });
                }
            }
        });
        self.own_action(id, "toast", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |message| {
                if let Some(b) = me.upgrade() {
                    b.toast(&plugin, &text(&message));
                }
            }
        });
        {
            self.gh.borrow_mut().entry(id.to_string()).or_default();
            self.tell(id, "github", Value::record(Vec::<(&str, Value)>::new()));
        }
        {
            let held = store::load(id);
            self.stores.borrow_mut().insert(id.to_string(), held.clone());
            self.tell(id, "store", json_value(&Json::Object(held)));
        }
        {
            let manifest = self.item(id).and_then(|i| i.json["snapshot"].as_str().map(PathBuf::from)).and_then(|s| settings::manifest_in(&s));
            let values = self.settings.borrow().values_from(id, manifest.as_ref());
            self.tell(id, "settings", json_value(&Json::Object(values)));
        }
        self.own_action(id, "setting_status", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |asked| {
                if let Some(b) = me.upgrade() {
                    let asked = value_json(&asked);
                    let id = asked["id"].as_str().unwrap_or_default().to_string();
                    let status = if asked["status"].is_null() { Json::Null } else { asked["status"].clone() };
                    let done = b.settings.borrow_mut().set_status(&plugin, &id, &status);
                    match done {
                        Ok(true) => b.publish_settings(true, &[]),
                        Ok(false) => {}
                        Err(why) => eprintln!("nia-zgx: plugin {plugin}: a setting's status wasn't shown: {why}"),
                    }
                }
            }
        });
        self.own_action(id, "store_set", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |asked| {
                if let Some(b) = me.upgrade() {
                    b.store_set(&plugin, &value_json(&asked));
                }
            }
        });
        // Its programs ("commands"): those its manifest names, run as you.
        self.own_async_action(id, "run", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |asked| {
                let (me, plugin) = (me.clone(), plugin.clone());
                async move {
                    let item = me.upgrade().and_then(|b| b.item(&plugin)).ok_or("This plugin isn't on")?;
                    if !item.may("commands") {
                        return Err("This plugin wasn't allowed to run programs".to_string());
                    }
                    let allowed: Vec<String> = item.json["commands"].as_array().into_iter().flatten().filter_map(|c| c.as_str().map(str::to_string)).collect();
                    let asked = value_json(&asked);
                    let ran = off_thread(move || commands::run(&asked, &allowed)).await.ok_or("The program couldn't be run")??;
                    Ok(json_value(&ran))
                }
            }
        });
        // Its database (`nia.db`): its own, no grant.
        self.own_async_action(id, "db", {
            let plugin = plugin.clone();
            move |asked| {
                let plugin = plugin.clone();
                async move {
                    let path = db::path(&plugin).ok_or("There's nowhere to keep it")?;
                    let asked = value_json(&asked);
                    let answer = off_thread(move || db::call(&path, &asked)).await.ok_or("The database couldn't be reached")??;
                    Ok(json_value(&answer))
                }
            }
        });
        self.own_async_action(id, "github_call", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |asked| {
                let (me, plugin) = (me.clone(), plugin.clone());
                async move {
                    let bridge = me.upgrade();
                    let item = bridge.as_ref().and_then(|b| b.item(&plugin));
                    let asked = value_json(&asked);
                    let (method, mut params) = github::call(&asked, |p| item.as_ref().is_some_and(|i| i.may(p)))?;
                    // Asked for a session's pull request: on the device its
                    // checkout lives on, as Nia's own viewer asks.
                    let sessions = bridge
                        .as_ref()
                        .map(|b| value_json(&b.host.shared("sessions", Value::Nil).signal().with_untracked(Value::clone)))
                        .unwrap_or_default();
                    let device_of = |list: &str, id: &str| {
                        sessions[list].as_array().into_iter().flatten().find(|c| c["id"] == id).and_then(|c| c["device"].as_str()).filter(|d| !d.is_empty()).map(str::to_string)
                    };
                    if let (Some(session), Some(object)) = (asked["session"].as_str(), params.as_object_mut())
                        && let Some(device) = device_of("chats", session)
                    {
                        object.insert("targetDeviceId".into(), json!(device));
                    }
                    // A project's repository and pull requests: on the device
                    // its folder is on; the folder itself stays Nia's.
                    if let (Some(project), Some(object)) = (asked["project"].as_str(), params.as_object_mut()) {
                        if let Some(device) = device_of("projects", project) {
                            object.insert("targetDeviceId".into(), json!(device));
                        }
                        if method == "GetChangeRequestRepository" {
                            let path = sessions["projects"].as_array().into_iter().flatten().find(|p| p["id"] == project).and_then(|p| p["path"].as_str()).map(str::to_string);
                            object.insert("cwd".into(), json!(path.ok_or("There's no such project")?));
                        }
                    }
                    if method == "GetChangeRequestRepository" && params.get("cwd").is_none() {
                        return Err("Which project's repository: its id".to_string());
                    }
                    // (Answered without the engine: a file's link.)
                    if method.is_empty() {
                        return Ok(json_value(&params));
                    }
                    let reply = call(method, params).await?;
                    Ok(json_value(&reply))
                }
            }
        });
        self.own_action(id, "github_watch", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |list| {
                if let Some(b) = me.upgrade() {
                    b.github_watch(&plugin, &value_json(&list));
                }
            }
        });
        self.own_action(id, "cost", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |cost| {
                if let Some(b) = me.upgrade() {
                    let cost = value_json(&cost);
                    let was = b.costs.borrow().get(&plugin).and_then(surfaces::cost_words);
                    let now = surfaces::cost_words(&cost);
                    b.costs.borrow_mut().insert(plugin.clone(), cost);
                    // (The row's words, again, only as they change; after
                    // this turn: told from a plugin's build.)
                    if was != now {
                        let me = Rc::downgrade(&b);
                        b.tasks.spawn(async move {
                            if let Some(b) = me.upgrade() {
                                b.publish_page();
                            }
                        });
                    }
                }
            }
        });
        self.own_async_action(id, "notify", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |asked| {
                let (me, plugin) = (me.clone(), plugin.clone());
                async move {
                    let item = me.upgrade().and_then(|b| b.item(&plugin)).ok_or("This plugin isn't on")?;
                    if !item.may("notifications") {
                        return Err("This plugin wasn't allowed to send you notifications".to_string());
                    }
                    let asked = value_json(&asked);
                    let title = asked["title"].as_str().unwrap_or_default().trim();
                    if title.is_empty() {
                        return Err("A notification needs a title".to_string());
                    }
                    // Said as the plugin's: "GitHub: …".
                    let mut params = json!({ "source": plugin, "title": format!("{}: {title}", item.name()), "body": asked["body"].as_str().unwrap_or_default() });
                    if let Some(session) = asked["session"].as_str().filter(|s| !s.is_empty()) {
                        params["session"] = json!(session);
                    }
                    let reply = call("PostNotification", params).await?;
                    Ok(json_value(&reply["outcome"]))
                }
            }
        });
        // A review comment on a file or a diff, onto a session's draft (as
        // the files pane's: screens/plugins hands it to the composer), for
        // a plugin allowed "compose". What it left that's still carried
        // comes back to it as `plugin.<id>.composed`.
        // Only on the chat shown, its code held to what's sent (`comment`).
        self.own_action(id, "compose_comment", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |asked| {
                if let Some(b) = me.upgrade()
                    && b.item(&plugin).is_some_and(|i| i.may("compose"))
                {
                    let shown = text(&b.host.shared("nia.page_session", Value::Nil).signal().with_untracked(Value::clone));
                    match comment(&asked, &shown) {
                        Some(asked) => b.request("compose_comment", &plugin, asked),
                        None => eprintln!("nia-zgx: plugin {plugin}: a comment for a chat not shown, refused"),
                    }
                }
            }
        });
        // The composer's draft taken (its words, its chips, the passages
        // quoted in it), put back or let go, under a key of the plugin's,
        // for a plugin allowed "draft": screens/plugins keeps what's taken
        // (the plugin never holds its files' paths) and tells it what it
        // keeps as `plugin.<id>.drafts`.
        self.own_action(id, "draft", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |asked| {
                if let Some(b) = me.upgrade()
                    && b.item(&plugin).is_some_and(|i| i.may("draft"))
                {
                    match draft_ask(&asked) {
                        Some(asked) => b.request("draft", &plugin, asked),
                        None => eprintln!("nia-zgx: plugin {plugin}: a draft ask that isn't take, put, swap or drop with a key, refused"),
                    }
                }
            }
        });
        // Another chat's draft, as it is (`nia.draft_of`, "draft"): read
        // where the app keeps it, once, never followed.
        self.own_async_action(id, "draft_of", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |asked| {
                let (me, plugin) = (me.clone(), plugin.clone());
                async move {
                    let b = me.upgrade().ok_or("This plugin isn't on")?;
                    let item = b.item(&plugin).ok_or("This plugin isn't on")?;
                    if !item.may("draft") {
                        return Err("This plugin wasn't allowed to read what you type in the message box".to_string());
                    }
                    let session = text(&asked);
                    if session.chars().count() > 200 {
                        return Err("That isn't a chat".to_string());
                    }
                    let read = |name: &str, initial: Value| b.host.shared(name, initial).signal().with_untracked(Value::clone);
                    let here = read(DRAFT_HERE, Value::from(""));
                    let shown = read(DRAFT_TEXT, Value::from(""));
                    let cargo = read(DRAFT_CARGO, vlist(Vec::new()));
                    let kept = read(DRAFTS_KEPT, Value::record(Vec::<(&str, Value)>::new()));
                    Ok(draft_of(&session, &here, &shown, &cargo, &kept))
                }
            }
        });
        self.own_action(id, "open_url", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |url| {
                if let Some(b) = me.upgrade() {
                    b.open_url(&plugin, &text(&url));
                }
            }
        });
        self.own_action(id, "open_tab", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |asked| {
                if let Some(b) = me.upgrade() {
                    b.open_tab(&plugin, &value_json(&asked));
                }
            }
        });
        self.own_action(id, "add_page", {
            let (me, plugin) = (me.clone(), plugin.clone());
            move |asked| {
                if let Some(b) = me.upgrade() {
                    b.add_page(&plugin, &value_json(&asked));
                }
            }
        });
    }

    /// A web link a plugin opens ("links.open"): where Nia opens links
    /// (Settings → Links' "Open links in": the panel's browser tab beside the
    /// session, or the default browser), `http:` and `https:` alone.
    fn open_url(&self, plugin: &str, url: &str) {
        let Some(item) = self.item(plugin) else { return };
        if !item.may("links.open") {
            eprintln!("nia-zgx: plugin {plugin}: open_url without \"links.open\"");
            return;
        }
        if !surfaces::web_link(url) {
            eprintln!("nia-zgx: plugin {plugin}: open_url takes http and https links");
            return;
        }
        let name = item.name().to_string();
        self.request("link", &name, Value::from(url));
    }

    /// A tab of the plugin's own in a chat's panel ("panel.tabs"): the app
    /// opens it (screens/plugins), and the panel draws its placeholder for
    /// the plugin to fill.
    fn open_tab(&self, plugin: &str, asked: &Json) {
        let Some(item) = self.item(plugin) else { return };
        if !item.may("panel.tabs") {
            eprintln!("nia-zgx: plugin {plugin}: open_tab without \"panel.tabs\"");
            return;
        }
        match surfaces::tab(asked) {
            // (A page's panel only its own plugin's.)
            Ok(tab) if tab.get("page").is_some_and(|p| p["plugin"] != plugin) => {
                eprintln!("nia-zgx: plugin {plugin}: open_tab on another plugin's page");
            }
            Ok(mut tab) => {
                tab["plugin"] = json!(plugin);
                let name = item.name().to_string();
                self.request("panel_tab", &name, json_value(&tab));
            }
            Err(why) => eprintln!("nia-zgx: plugin {plugin}: {why}"),
        }
    }

    /// A plugin keeps a value (`nia.store`): in its storage, at most
    /// `store::MAX_BYTES` in all; `null` lets it go.
    fn store_set(&self, plugin: &str, asked: &Json) {
        let Some(key) = asked["key"].as_str().filter(|k| !k.is_empty() && k.len() <= 200).map(str::to_string) else { return };
        let next = {
            let mut stores = self.stores.borrow_mut();
            let Some(held) = stores.get_mut(plugin) else { return };
            let mut next = held.clone();
            match &asked["value"] {
                Json::Null => {
                    next.remove(&key);
                }
                value => {
                    next.insert(key, value.clone());
                }
            }
            if let Err(why) = store::save(plugin, &next) {
                drop(stores);
                let name = self.item(plugin).map(|i| i.name().to_string()).unwrap_or_else(|| plugin.to_string());
                self.toast(plugin, &format!("{name} couldn't keep that: {why}"));
                return;
            }
            *held = next.clone();
            next
        };
        // (Set with no borrow held: the plugin's effects run at once.)
        self.tell(plugin, "store", json_value(&Json::Object(next)));
    }

    /// The plugins on (`loading`, of `items`): their settings followed, and
    /// published as they change (with no borrow held: plugins' effects and
    /// the sidebar's run at once).
    fn sync_settings(&self, items: &[Item], loading: &HashSet<String>) {
        let on: Vec<settings::On> = items
            .iter()
            .filter(|i| loading.contains(i.id()))
            .map(|i| settings::On {
                id: i.id().to_string(),
                name: i.name().to_string(),
                hash: i.hash().to_string(),
                // Nia's own, as the engine says (shipped in the app,
                // allowed as it ships, never edited).
                builtin: i.json["builtin"].as_bool() == Some(true),
            })
            .collect();
        let snapshots: HashMap<String, PathBuf> = items
            .iter()
            .filter_map(|i| Some((i.id().to_string(), PathBuf::from(i.json["snapshot"].as_str()?))))
            .collect();
        let changed = self.settings.borrow_mut().sync(&on, |id| snapshots.get(id).and_then(|s| settings::manifest_in(s)));
        self.publish_settings(changed.list, &changed.values);
    }

    fn publish_settings(&self, list: bool, values: &[String]) {
        let (list_value, own): (Option<Value>, Vec<(String, Value)>) = {
            let book = self.settings.borrow();
            (
                (list || !values.is_empty()).then(|| json_value(&book.list())),
                values
                    .iter()
                    .filter_map(|id| Some((id.clone(), json_value(&Json::Object(book.values(id))))))
                    .collect(),
            )
        };
        if let Some(v) = list_value {
            self.settings_list.set(v);
        }
        for (id, value) in own {
            self.tell(&id, "settings", value);
        }
    }

    /// One of a plugin's settings set from its page (null: its default).
    fn setting_set(&self, asked: &Json) -> Result<(), String> {
        let plugin = asked["plugin"].as_str().unwrap_or_default();
        let id = asked["id"].as_str().unwrap_or_default();
        self.settings.borrow_mut().set(plugin, id, &asked["value"])?;
        self.publish_settings(true, &[plugin.to_string()]);
        Ok(())
    }

    /// The sessions a plugin shows ("github"): each one's pull request
    /// watched where its checkout lives, those it no longer shows let go.
    fn github_watch(&self, plugin: &str, list: &Json) {
        let Some(item) = self.item(plugin) else { return };
        if !item.may("github") {
            eprintln!("nia-zgx: plugin {plugin}: watch_pr without \"github\"");
            return;
        }
        let sessions = value_json(&self.host.shared("sessions", Value::Nil).signal().with_untracked(Value::clone));
        let wanted: Vec<(String, Json)> = list
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Json::as_str)
            .take(MAX_WATCHED)
            .filter_map(|id| {
                let chat = sessions["chats"].as_array()?.iter().find(|c| c["id"] == id)?;
                Some((id.to_string(), github::watch_params(chat)?))
            })
            .collect();
        let me = Rc::downgrade(&self.me());
        let plugin = plugin.to_string();
        self.tasks.spawn(async move {
            let Some(rpc) = engine::get().connection(Duration::from_secs(5)).await else { return };
            let Some(b) = me.upgrade() else { return };
            let value = {
                let mut all = b.gh.borrow_mut();
                let Some(gh) = all.get_mut(&plugin) else { return };
                let keep: HashSet<&str> = wanted.iter().map(|(id, _)| id.as_str()).collect();
                for (session, key, params) in gh.watches.want(&wanted, Instant::now(), MAX_KEPT_PRS) {
                    let watch = Self::pr_watch(&b, &rpc, &plugin, &session, &key, &params);
                    gh.watches.started(&session, &key, watch);
                }
                // What each session's pull request was last heard as stays
                // while its row is away (Settings, another page): back, its
                // badge is there at once, and the new watch brings it up to
                // date. Only past a bound do the unwatched ones go.
                let kept = gh.prs.len();
                if gh.prs.len() > MAX_KEPT_PRS {
                    gh.prs.retain(|id, _| keep.contains(id.as_str()));
                }
                // (Published only as what's kept changed: rows coming into
                // view as a list scrolls ask this often, and each publish
                // runs every reader of it.)
                if gh.prs.len() == kept {
                    return;
                }
                json_value(&Json::Object(gh.prs.clone()))
            };
            b.tell(&plugin, "github", value);
        });
    }

    /// Session `session`'s pull request watched (`params`, as `key` names
    /// them): what it hears published, and an end told.
    fn pr_watch(b: &Rc<Bridge>, rpc: &Rpc, plugin: &str, session: &str, key: &str, params: &Json) -> Watch {
        let (heard, ended) = (Rc::downgrade(b), Rc::downgrade(b));
        let (plugin, session, key) = (plugin.to_string(), session.to_string(), key.to_string());
        let (p, s) = (plugin.clone(), session.clone());
        rpc.watch_ending(
            "WatchCheckoutChangeRequest",
            params.clone(),
            move |status| {
                if let Some(b) = heard.upgrade() {
                    b.github_heard(&p, &s, &status);
                }
            },
            move |why| {
                if let Some(b) = ended.upgrade() {
                    b.github_ended(&plugin, &session, &key, &why);
                }
            },
        )
    }

    /// A session's pull request watch ended of itself (an error, the
    /// engine gone): started again after its wait, if it's still wanted
    /// as it was. One whose chat isn't there to watch (its folder isn't a
    /// checkout on its device, the device is offline) is set aside instead,
    /// until its chat or device changes (`github_wake`).
    fn github_ended(self: &Rc<Self>, plugin: &str, session: &str, key: &str, why: &str) {
        let ended = {
            let mut all = self.gh.borrow_mut();
            let Some(gh) = all.get_mut(plugin) else { return };
            gh.watches.ended(session, key, why, Instant::now())
        };
        let wait = match ended {
            github::Ended::Stale => return,
            github::Ended::Parked => {
                return eprintln!("nia-zgx: plugin {plugin}: {session}'s pull request watch ended ({why}); set aside until its chat or device changes");
            }
            github::Ended::Wait(wait) => wait,
        };
        eprintln!("nia-zgx: plugin {plugin}: {session}'s pull request watch ended ({why}); again in {}s", wait.as_secs());
        let me = Rc::downgrade(self);
        let (plugin, session, key) = (plugin.to_string(), session.to_string(), key.to_string());
        self.tasks.spawn(async move {
            zgx::timer::sleep(wait).await;
            if let Some(b) = me.upgrade() {
                b.github_start(&plugin, &session, &key);
            }
        });
    }

    /// Session `session`'s watch of `key` started again, if it's still
    /// shown as it was, and neither watched nor set aside.
    fn github_start(self: &Rc<Self>, plugin: &str, session: &str, key: &str) {
        let due = |b: &Bridge| b.gh.borrow().get(plugin).and_then(|gh| gh.watches.due(session, key));
        if due(self).is_none() {
            return;
        }
        let me = Rc::downgrade(self);
        let (plugin, session, key) = (plugin.to_string(), session.to_string(), key.to_string());
        self.tasks.spawn(async move {
            let Some(rpc) = engine::get().connection(Duration::from_secs(5)).await else {
                // (No engine yet: waited for again, longer.)
                if let Some(b) = me.upgrade() {
                    b.github_ended(&plugin, &session, &key, "no engine");
                }
                return;
            };
            let Some(b) = me.upgrade() else { return };
            let mut all = b.gh.borrow_mut();
            let Some(gh) = all.get_mut(&plugin) else { return };
            let Some(params) = gh.watches.due(&session, &key) else { return };
            let watch = Self::pr_watch(&b, &rpc, &plugin, &session, &key, &params);
            gh.watches.started(&session, &key, watch);
        });
    }

    /// The session list moved: each set-aside watch whose chat changed
    /// (its folder, branch or device) or whose device came back online is
    /// started again. Nothing is read when none is set aside.
    fn github_wake(self: &Rc<Self>, sessions: &Value) {
        let mut start = Vec::new();
        {
            let mut all = self.gh.borrow_mut();
            for (plugin, gh) in all.iter_mut() {
                if !gh.watches.any_parked() {
                    continue;
                }
                let params = |id: &str| -> Option<Json> {
                    let chats = sessions.field("chats")?.list();
                    let chat = chats.iter().find(|c| c.field("id").map(text).as_deref() == Some(id))?;
                    github::watch_params(&value_json(chat))
                };
                let online = |device: &str| -> Option<bool> {
                    let devices = sessions.field("devices")?.list();
                    let found = devices.iter().find(|d| d.field("id").map(text).as_deref() == Some(device))?;
                    match found.field("online") {
                        Some(Value::Bool(online)) => Some(*online),
                        _ => None,
                    }
                };
                for (session, key, _) in gh.watches.wake(params, online) {
                    start.push((plugin.clone(), session, key));
                }
            }
        }
        for (plugin, session, key) in start {
            self.github_start(&plugin, &session, &key);
        }
    }

    /// A session's pull request, as its watch heard it.
    fn github_heard(&self, plugin: &str, session: &str, status: &Json) {
        let value = {
            let mut all = self.gh.borrow_mut();
            let Some(gh) = all.get_mut(plugin) else { return };
            if !gh.watches.heard(session) {
                return;
            }
            gh.prs.insert(session.to_string(), github::summary(status));
            json_value(&Json::Object(gh.prs.clone()))
        };
        // (Set with no borrow held: the plugin's effects run at once.)
        self.tell(plugin, "github", value);
    }

    /// A page of the plugin's own, listed in the sidebar ("pages.add").
    fn add_page(&self, plugin: &str, asked: &Json) {
        let Some(item) = self.item(plugin) else { return };
        if !item.may("pages.add") {
            eprintln!("nia-zgx: plugin {plugin}: add_page without \"pages.add\"");
            return;
        }
        let page = match surfaces::page(asked) {
            Ok(page) => page,
            Err(why) => return eprintln!("nia-zgx: plugin {plugin}: {why}"),
        };
        {
            let mut pages = self.pages.borrow_mut();
            let list = pages.entry(plugin.to_string()).or_default();
            let full = list.len() >= MAX_PAGES;
            match list.iter_mut().find(|p| p["id"] == page["id"]) {
                Some(same) if *same == page => return,
                Some(same) => *same = page,
                None if full => return eprintln!("nia-zgx: plugin {plugin}: at most {MAX_PAGES} pages"),
                None => list.push(page),
            }
        }
        self.publish_pages();
    }

    fn publish_pages(&self) {
        let list: Vec<Value> = self
            .pages
            .borrow()
            .iter()
            .flat_map(|(plugin, pages)| {
                let name = self.item(plugin).map(|i| i.name().to_string()).unwrap_or_else(|| plugin.clone());
                pages.iter().map(move |p| {
                    let mut p = p.clone();
                    p["plugin"] = json!(plugin);
                    p["plugin_name"] = json!(name);
                    json_value(&p)
                }).collect::<Vec<_>>()
            })
            .collect();
        // (Set with no borrow held: the sidebar's effects run at once.)
        self.pages_shared.set(vlist(list));
    }

    /// What the host knows of plugin `id` for `plugin_status`: whether it's
    /// on here, and what its row says (stopped working, not shown in this
    /// template, a node's problem), with its pages.
    fn host_status(&self, plugin: &str) -> Json {
        let on = self.loaded.borrow().iter().any(|p| p.name == plugin);
        let page = value_json(&self.page.signal().with_untracked(Value::clone));
        let row = page["list"].as_array().into_iter().flatten().find(|i| i["id"] == plugin).cloned().unwrap_or(Json::Null);
        let mut out = json!({ "on_in_window": on });
        for key in ["failed", "problem", "hidden"] {
            if !row[key].is_null() {
                out[key] = row[key].clone();
            }
        }
        if let Some(pages) = self.pages.borrow().get(plugin) {
            out["pages"] = json!(pages);
        }
        // Each of its contributions, as zgx counts it now.
        let contributions: Vec<Json> = self
            .host
            .contributions()
            .into_iter()
            .filter(|c| c.script == plugin)
            .map(|c| json!({ "at": c.target, "how": c.place, "matches": c.matches, "error": c.error }))
            .collect();
        out["contributions"] = json!(contributions);
        if let Some(cost) = self.costs.borrow().get(plugin) {
            out["cost"] = cost.clone();
            if let Some(slow) = surfaces::cost_words(cost) {
                out["slow"] = json!(slow);
            }
        }
        out
    }

    /// An agent's `plugin_status`, through the engine: the host's part at
    /// once if the plugin isn't running here, else the plugin's own account
    /// of where its nodes are (its SDK's, a "where" call), finished in
    /// `result`.
    fn status_call(&self, plugin: &str, id: String, snapshot: bool) {
        if !self.loaded.borrow().iter().any(|p| p.name == plugin) {
            answer_tool(id, true, self.host_status(plugin), String::new());
            return;
        }
        self.push_call(plugin, id, "where", vec![("snapshot", Value::from(snapshot))]);
    }

    /// The plugin's account of where it is, with the host's, and a picture
    /// of the window cut to it if asked; then to the agent.
    fn status_answer(&self, plugin: &str, id: String, call: &Value, answer: &Value) {
        let mut out = self.host_status(plugin);
        let placements = answer.field("value").map(value_json).unwrap_or(Json::Null);
        out["placements"] = placements["placements"].clone();
        let snapshot = call.field("snapshot").is_some_and(Value::truthy);
        if !snapshot {
            answer_tool(id, true, out, String::new());
            return;
        }
        // (A picture after this turn, as the window last drew it.)
        let me = Rc::downgrade(&self.me());
        let plugin = plugin.to_string();
        self.tasks.spawn(async move {
            let Some(b) = me.upgrade() else { return };
            match b.picture(&plugin, &out["placements"]) {
                Ok(said) => {
                    for (k, v) in said.as_object().into_iter().flatten() {
                        out[k] = v.clone();
                    }
                }
                Err(why) => out["snapshot_error"] = json!(why),
            }
            answer_tool(id, true, out, String::new());
        });
    }

    /// The window as it shows, cut to around `placements`' regions, saved
    /// for the agent to look at; none when none of its nodes shows (never
    /// the whole window: what else the window shows isn't the plugin's to
    /// hand an agent). The regions are the plugin's own account of where
    /// its nodes are, until zgx measures a plugin's nodes for the host
    /// (asked of zgx): each is held inside the window, and so is the cut.
    fn picture(&self, plugin: &str, placements: &Json) -> Result<Json, String> {
        let ui = self.ui.upgrade().ok_or("The window is closed")?;
        let root = ui.root();
        let image = ui.snapshot(root, SNAPSHOT_WIDTH).ok_or("The window isn't showing")?;
        let bounds = ui.scene.borrow().bounds(root);
        if bounds.width <= 0. {
            return Err("The window isn't laid out".into());
        }
        let scale = image.width() as f32 / bounds.width;
        let found = surfaces::regions(placements);
        let region = surfaces::around(&found, 24., bounds.width, bounds.height)
            .ok_or("None of its nodes shows now, so there's nothing of it to picture")?;
        let (w, h, pixels) = surfaces::crop(image.pixels(), image.width(), image.height(), region, scale);
        let dir = engine::data_dir().ok_or("Nia's data folder isn't known")?.join("plugins").join(".snapshots");
        let path = dir.join(format!("{plugin}.png"));
        surfaces::save_png(&path, w, h, &pixels)?;
        Ok(json!({
            "snapshot": path.display().to_string(),
            "snapshot_region": { "x": region.x, "y": region.y, "w": region.w, "h": region.h },
            "snapshot_note": "The window around where its nodes show.",
        }))
    }

    fn set_menus(&self, plugin: &str, list: &Value) {
        let Some(item) = self.item(plugin) else { return };
        if !item.may("ui.add") {
            return;
        }
        let items: Vec<Value> = list
            .list()
            .iter()
            .filter_map(|v| {
                let kind = v.field("kind").map(text)?;
                let id = v.field("id").map(text)?;
                let label: String = v.field("label").map(text)?.chars().take(LABEL).collect();
                (plugin_menus::valid_kind(&kind) && !id.is_empty() && !label.trim().is_empty()).then(|| {
                    Value::record([
                        ("plugin", Value::from(plugin)),
                        ("plugin_name", Value::from(item.name())),
                        ("kind", Value::from(kind.as_str())),
                        ("id", Value::from(id.as_str())),
                        ("label", Value::from(label.as_str())),
                    ])
                })
            })
            .take(20)
            .collect();
        self.item_menus.borrow_mut().insert(plugin.into(), items);
        self.publish_menus();
    }

    fn toast(&self, plugin: &str, message: &str) {
        let Some(item) = self.item(plugin) else { return };
        // One a second, each plugin.
        let now = Instant::now();
        if let Some(at) = self.toasted.borrow().get(plugin)
            && now.duration_since(*at) < Duration::from_secs(1)
        {
            return;
        }
        self.toasted.borrow_mut().insert(plugin.into(), now);
        let message: String = message.chars().take(200).collect();
        self.request("toast", item.name(), Value::from(message.as_str()));
    }

    /// The main window's actions (its scripts', never a plugin's: none is
    /// exposed but `nia.open` and `nia.compose.insert`).
    fn actions(&self) {
        let host = &self.host;
        let me = Rc::downgrade(&self.me());
        // Which device's plugins Settings → Plugins shows: another's (its
        // id), or this one's (nil). The same one again looks again.
        app_action(&host, "plugins.target", {
            let me = me.clone();
            move |id| {
                if let Some(b) = me.upgrade() {
                    let id = text(&id);
                    remote::retarget(&b, (!id.is_empty()).then_some(id));
                }
            }
        });
        // `id`, or `{ id, device?, device_name? }`: its sheet, for the device
        // it's on (named on the sheet when it isn't this one).
        app_action(&host, "plugins.review", {
            let me = me.clone();
            move |arg| {
                if let Some(b) = me.upgrade() {
                    let (id, device) = remote::id_and_device(&arg);
                    let name = arg.field("device_name").map(text).unwrap_or_default();
                    consent::review(&b, &id, device.map(|d| (d, name)));
                }
            }
        });
        // (Each of these acts on the device it names, `device`, or this one.)
        set_off_action(host, me.clone());
        app_async_action(&host, "plugins.remove", {
            let me = me.clone();
            move |arg| {
                let me = me.clone();
                { let allowed = crate::plugins::preview::refuse("plugins.remove"); async move { allowed?;
                    let (id, device) = remote::id_and_device(&arg);
                    let elsewhere = device.is_some();
                    call_on(&me, device, "RemovePlugin", json!({ "id": id })).await?;
                    // Its settings go with it (they're this device's: another
                    // device's removal leaves them).
                    if elsewhere {
                    } else if let Some(b) = me.upgrade() {
                        b.settings.borrow_mut().forget(&id);
                    } else if let Some(dir) = settings::storage_dir() {
                        settings::forget_in(&dir, &id);
                    }
                    Ok(Value::Nil)
                } }
            }
        });
        // A plugin's setting, set from its page in Settings (never by a
        // plugin: this action is the app's alone).
        app_action(&host, "plugins.setting_set", {
            let me = me.clone();
            move |asked| {
                if crate::plugins::preview::refuse("plugins.setting_set").is_err() {
                    return;
                }
                if let Some(b) = me.upgrade()
                    && let Err(why) = b.setting_set(&value_json(&asked))
                {
                    eprintln!("nia-zgx: plugins: a setting wasn't set: {why}");
                }
            }
        });
        // A folder setting's folder: the window's dialog, the folder chosen
        // set as its value (its path); a promise of it, or nil.
        app_async_action(&host, "plugins.setting_folder", {
            let me = me.clone();
            move |asked| {
                let me = me.clone();
                async move {
                    let asked = value_json(&asked);
                    let dialogs = me.upgrade().map(|b| b.dialogs.clone()).ok_or("The window closed")?;
                    let title = asked["title"].as_str().filter(|t| !t.is_empty()).unwrap_or("Choose a Folder").to_string();
                    let chosen = dialogs.open_folder(zgx_desktop::FileDialogOptions::new(title)).await.map_err(|e| e.to_string())?;
                    let Some(path) = chosen else { return Ok(Value::Nil) };
                    let path = path.to_string_lossy().to_string();
                    let b = me.upgrade().ok_or("The window closed")?;
                    b.setting_set(&json!({ "plugin": asked["plugin"], "id": asked["id"], "value": path }))?;
                    Ok(Value::from(path.as_str()))
                }
            }
        });
        // Someone else's plugin, from a .nia-plugin file or a link (a
        // package, a GitHub release, a git repository). The engine verifies
        // it first; anyone else's waits for the consent window. A file here
        // installed on another device is sent there (remote::send_file).
        app_async_action(&host, "plugins.install", {
            let me = me.clone();
            move |arg| {
                let me = me.clone();
                { let allowed = crate::plugins::preview::refuse("plugins.install"); async move { allowed?;
                    let given = |name: &str| arg.field(name).map(text).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                    let device = remote::device_of(&arg);
                    let params = match (given("path"), given("url")) {
                        (Some(path), _) if device.is_some() => {
                            let upload = remote::send_file(&path, |piece| call_on(&me, device.clone(), "StagePluginPackage", piece)).await?;
                            remote::install_sent(&path, &upload)
                        }
                        (Some(path), _) => json!({ "path": path }),
                        (None, Some(url)) => json!({ "url": url }),
                        _ => return Err("Choose a plugin file or paste a link".into()),
                    };
                    let reply = call_on(&me, device, "InstallPlugin", params).await?;
                    eprintln!("nia-zgx: plugins: installed {}", reply["plugin"]["id"].as_str().unwrap_or("?"));
                    Ok(json_value(&reply))
                } }
            }
        });
        // The update found for it (what it changes in its grants is on its
        // item); one asking for more waits for the consent window again.
        app_async_action(&host, "plugins.update", {
            let me = me.clone();
            move |arg| {
                let me = me.clone();
                { let allowed = crate::plugins::preview::refuse("plugins.update"); async move { allowed?;
                    let (id, device) = remote::id_and_device(&arg);
                    let reply = call_on(&me, device, "UpdatePlugin", json!({ "id": id })).await?;
                    Ok(json_value(&reply))
                } }
            }
        });
        // Every installed plugin's source checked for a new version (nil, or
        // `{ device }`).
        app_async_action(&host, "plugins.check_updates", {
            let me = me.clone();
            move |arg| {
                let me = me.clone();
                async move {
                    let reply = call_on(&me, remote::device_of(&arg), "CheckPluginUpdates", json!({})).await?;
                    Ok(json_value(&reply))
                }
            }
        });
        app_async_action(&host, "plugins.new", |name| { let allowed = crate::plugins::preview::refuse("plugins.new"); async move { allowed?;
            let name = text(&name).trim().to_string();
            let id = slug(&name);
            if id.len() < 2 {
                return Err("Give it a name of a few letters".into());
            }
            // A new plugin asks for nothing: what it needs, you allow later.
            let item = call("NewPlugin", json!({ "id": id, "name": name, "permissions": [] })).await?;
            Ok(Value::from(item["id"].as_str().unwrap_or(&id)))
        } });
        app_action(&host, "plugins.open_folder", {
            let me = me.clone();
            move |id| {
                let Some(b) = me.upgrade() else { return };
                let dir = match &id {
                    Value::Str(id) => b.item(id).and_then(|i| i.json["dir"].as_str().map(PathBuf::from)),
                    _ => b.dirs.borrow().as_ref().map(|(p, _)| p.clone()),
                };
                if let Some(dir) = dir {
                    let _ = std::fs::create_dir_all(&dir);
                    reveal(&dir);
                }
            }
        });
        app_action(&host, "plugins.menu", {
            let me = me.clone();
            move |arg| {
                let Some(b) = me.upgrade() else { return };
                let plugin = arg.field("plugin").map(text).unwrap_or_default();
                let item = arg.field("id").map(text).unwrap_or_default();
                if !b.loaded.borrow().iter().any(|p| p.name == plugin) {
                    return;
                }
                let id = format!("menu-{}", next_id());
                let context = arg.field("context").cloned().unwrap_or(Value::Nil);
                b.push_call(&plugin, id, "menu", vec![("item", Value::from(item.as_str())), ("args", context)]);
            }
        });
        // Templates (screens/templates): switching, duplicating and deleting
        // are the engine's, as an agent's use_template and the rest are.
        app_async_action(&host, "templates.use", {
            let me = me.clone();
            move |id| {
                let me = me.clone();
                { let allowed = preview::refuse("templates.use"); async move {
                    // (A preview can't switch templates: preview.rs.)
                    allowed?;
                    template_call("UseTemplate", json!({ "id": text(&id) })).await?;
                    // Chosen here, on Nia's own Templates page (never a
                    // template's: screens/templates is never templated):
                    // out of safe mode, and no notice of the switch.
                    preview::leave_safe();
                    if let Some(b) = me.upgrade() {
                        b.chose.set(true);
                        b.look();
                        b.rewatch();
                    }
                    Ok(Value::Nil)
                } }
            }
        });
        // A new template by the name it's given: a copy of Nia's own.
        app_async_action(&host, "templates.create", {
            let me = me.clone();
            move |name| {
                let me = me.clone();
                { let allowed = preview::refuse("templates.create"); async move {
                    allowed?;
                    let b = me.upgrade().ok_or("closed")?;
                    let root = b.templates_dir().ok_or("Templates aren't available right now")?;
                    let name = text(&name).trim().chars().take(60).collect::<String>();
                    let new_id = live::new_id(&root, &name);
                    template_call("CreateTemplate", json!({ "id": new_id, "name": name, "from": live::BUILTIN })).await?;
                    b.look();
                    b.rewatch();
                    Ok(Value::from(new_id.as_str()))
                } }
            }
        });
        app_async_action(&host, "templates.duplicate", {
            let me = me.clone();
            move |id| {
                let me = me.clone();
                { let allowed = preview::refuse("templates.duplicate"); async move {
                    allowed?;
                    let b = me.upgrade().ok_or("closed")?;
                    let root = b.templates_dir().ok_or("Templates aren't available right now")?;
                    let from = text(&id);
                    let (new_id, name) = live::copy_name(&root, &from);
                    template_call("CreateTemplate", json!({ "id": new_id, "name": name, "from": from })).await?;
                    b.look();
                    b.rewatch();
                    Ok(Value::from(new_id.as_str()))
                } }
            }
        });
        app_async_action(&host, "templates.delete", {
            let me = me.clone();
            move |id| {
                let me = me.clone();
                { let allowed = preview::refuse("templates.delete"); async move {
                    allowed?;
                    template_call("DeleteTemplate", json!({ "id": text(&id) })).await?;
                    // One made later under its id isn't one you kept.
                    if let Some(path) = preview::approvals_path() {
                        preview::forget_at(&path, &text(&id));
                    }
                    if let Some(b) = me.upgrade() {
                        b.look();
                        b.rewatch();
                    }
                    Ok(Value::Nil)
                } }
            }
        });
        // Sharing (screens/templates): a template signed as yours, as one
        // file; and one brought in. Yours installs; someone else's waits for
        // you in its own consent window (template_consent), which alone can
        // allow it.
        app_async_action(&host, "templates.export", |arg| { let allowed = preview::refuse("templates.export"); async move {
            allowed?;
            let id = arg.field("id").map(text).unwrap_or_default();
            let mut path = arg.field("path").map(text).unwrap_or_default();
            // (A save dialog's name, its extension taken off.)
            if !path.is_empty() && !path.ends_with(".nia-template") {
                path.push_str(".nia-template");
            }
            template_call("ExportTemplate", json!({ "id": id, "path": path })).await.map(|v| json_value(&v))
        } });
        app_async_action(&host, "templates.import", {
            let me = me.clone();
            // A file (`path`, or `{ path }`) or a link (`{ url }`).
            move |arg| {
                let me = me.clone();
                { let allowed = preview::refuse("templates.import"); async move {
                    allowed?;
                    let given = |name: &str| arg.field(name).map(text).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                    let params = match (given("path").or_else(|| Some(text(&arg)).filter(|s| !s.is_empty())), given("url")) {
                        (Some(path), None) => json!({ "path": path }),
                        (None, Some(url)) => json!({ "url": url }),
                        _ => return Err("Choose a template file or paste a link".into()),
                    };
                    let reply = template_call("ImportTemplate", params).await?;
                    if let Some(b) = me.upgrade() {
                        if let Some(name) = reply["pending"].as_str() {
                            // Shown now: no "waiting" toast for it as well.
                            b.told.borrow_mut().insert(format!("template:{name}"));
                            template_consent::review(&b, name);
                        }
                        b.look();
                    }
                    Ok(json_value(&reply))
                } }
            }
        });
        // Each template from a link (or a file) checked where it came from
        // for a newer version; and the one found for a template, installed
        // in its place.
        app_async_action(&host, "templates.check_updates", {
            let me = me.clone();
            move |_| {
                let me = me.clone();
                async move {
                    let reply = template_call("CheckTemplateUpdates", json!({})).await?;
                    if let Some(b) = me.upgrade() {
                        b.look();
                    }
                    Ok(json_value(&reply))
                }
            }
        });
        app_async_action(&host, "templates.update", {
            let me = me.clone();
            move |id| {
                let me = me.clone();
                { let allowed = preview::refuse("templates.update"); async move {
                    allowed?;
                    let reply = template_call("UpdateTemplate", json!({ "id": text(&id) })).await?;
                    if let Some(b) = me.upgrade() {
                        // A new version with new code waits for you, as an
                        // import does: in Nia's own consent window.
                        if let Some(name) = reply["pending"].as_str() {
                            b.told.borrow_mut().insert(format!("template:{name}"));
                            template_consent::review(&b, name);
                        }
                        b.look();
                    }
                    Ok(json_value(&reply))
                } }
            }
        });
        app_action(&host, "templates.review", {
            let me = me.clone();
            move |name| {
                if let Some(b) = me.upgrade() {
                    template_consent::review(&b, &text(&name));
                }
            }
        });
        app_action(&host, "templates.open_folder", {
            let me = me.clone();
            move |id| {
                let Some(b) = me.upgrade() else { return };
                let Some(root) = b.templates_dir() else { return };
                let id = text(&id);
                // No id: the templates folder itself (the page's empty state).
                if id.is_empty() {
                    if root.is_dir() {
                        reveal(&root);
                    }
                    return;
                }
                let dir = if id == live::BUILTIN { root.join(live::NIA) } else { root.join(&id) };
                if live::plain(&id) && dir.is_dir() {
                    reveal(&dir);
                }
            }
        });
        // A screen that failed as it built (the shell's boundary): blamed on
        // the file its error names, after the build.
        app_action(&host, "templates.failed", {
            let me = me.clone();
            move |arg| {
                if let Some(b) = me.upgrade() {
                    let error = arg.field("error").map(text).unwrap_or_default();
                    let me = Rc::downgrade(&b);
                    b.tasks.spawn(async move {
                        if let Some(b) = me.upgrade() {
                            b.blame(&error);
                        }
                    });
                }
            }
        });
        // What plugins may ask of the app, through screens/plugins: the
        // navigation and the composer, each with the permission it needs
        // (zgx 0.2 keeps no rules between scripts, so Nia holds them here:
        // the script asking is the one the permission is for).
        let host = self.host.clone();
        host.action("nia.open", {
            let (me, host) = (me.clone(), host.clone());
            move |to| {
                if !calling_may(&host, grants::permission_for(grants::ACTION_OPEN).unwrap_or("navigate")) {
                    return;
                }
                if let Some(b) = me.upgrade() {
                    b.request("open", "", to);
                }
            }
        });
        host.action("nia.compose.insert", {
            let (me, host) = (me.clone(), host.clone());
            move |asked| {
                if !calling_may(&host, grants::permission_for(grants::ACTION_COMPOSE).unwrap_or("compose")) {
                    return;
                }
                if let Some(b) = me.upgrade() {
                    b.request("compose", "", compose(&asked));
                }
            }
        });
        // What the app keeps of its own, that only an allowed plugin may
        // read (`nia.gated`): the app's own script says it, a plugin may
        // not.
        host.action("nia.gated_set", {
            let me = me.clone();
            move |asked| {
                let Some(b) = me.upgrade() else { return };
                if calling_plugin(&b.host).is_some() {
                    return;
                }
                let name = asked.field("name").map(text).unwrap_or_default();
                b.gated_set(&name, asked.field("value").cloned().unwrap_or(Value::Nil));
            }
        });
        // What the app tells a plugin, in its own state
        // (`plugin.<id>.<name>`): the app's own script says it, and a
        // plugin only its own. Of the names a plugin is told, only those
        // that say nothing of what it may do (`composed`, `drafts`: the
        // draft it took): `records` and `store` are the host's to say, and
        // what's behind a file's token is held to them (`tokens`).
        host.action("nia.plugin_tell", {
            let me = me.clone();
            move |asked| {
                let Some(b) = me.upgrade() else { return };
                let id = asked.field("id").map(text).unwrap_or_default();
                let name = asked.field("name").map(text).unwrap_or_default();
                if !matches!(name.as_str(), "composed" | "drafts") {
                    return;
                }
                if let Some(caller) = calling_plugin(&b.host)
                    && caller != id
                {
                    return;
                }
                b.tell(&id, &name, asked.field("value").cloned().unwrap_or(Value::Nil));
            }
        });
    }
}

/// A Luau list of `items`.
pub(crate) fn vlist(items: Vec<Value>) -> Value {
    Value::List(items.into())
}


fn as_f64(value: &Value) -> Option<f64> {
    value.to_json().parse::<f64>().ok()
}

fn next_id() -> u64 {
    thread_local!(static NEXT: Cell<u64> = const { Cell::new(0) });
    NEXT.with(|n| {
        n.set(n.get() + 1);
        n.get()
    })
}

/// A plugin id from a name: "My Plugin!" → "my-plugin".
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out: String = out.trim_end_matches('-').chars().take(40).collect();
    out.trim_end_matches('-').to_string()
}

/// A template call: asked again once the account's setup is finished if
/// the engine answered `setup_incomplete`, so
/// the templates page works as soon as setup does.
async fn template_call(method: &str, params: Json) -> Result<Json, String> {
    crate::auth::after_setup(|| call(method, params.clone())).await
}

async fn call(method: &str, params: Json) -> Result<Json, String> {
    engine::get().call(method, params).await.map_err(|e| {
        // The engine's own words where it gave some; "offline" as the app says it.
        if e == "offline" || e == "closed" { engine::outcome(&e).to_string() } else { e }
    })
}

/// `call`, on `device` (none: this one). A device out of reach says
/// "offline", and the page showing it says so too.
#[cfg(test)]
pub(crate) fn set_off_action_for_tests(host: &ScriptHost) {
    set_off_action(host, Weak::new());
}

/// `plugins.set_off`: a plugin off, or back on. Never an unkept preview's.
fn set_off_action(host: &ScriptHost, me: Weak<Bridge>) {
    app_async_action(&host, "plugins.set_off", move |arg| {
        let me = me.clone();
        { let allowed = preview::refuse("plugins.set_off"); async move {
            allowed?;
            let (id, device) = remote::id_and_device(&arg);
            let off = arg.field("off").is_some_and(Value::truthy);
            eprintln!("nia-zgx: plugins: {id} turned {} from Settings", if off { "off" } else { "on" });
            call_on(&me, device, "SetPluginOff", json!({ "id": id, "off": off })).await.map(|_| Value::Nil)
        } }
    });
}

async fn call_on(me: &Weak<Bridge>, device: Option<String>, method: &str, params: Json) -> Result<Json, String> {
    let Some(device) = device else { return call(method, params).await };
    call(method, remote::addressed(Some(&device), params)).await.map_err(|error| {
        if !remote::unreachable(&error) {
            return error;
        }
        if let Some(b) = me.upgrade() {
            b.remote.failed(&device, &error);
        }
        "offline".to_string()
    })
}

/// At most this many pages a plugin.
const MAX_PAGES: usize = 8;
/// At most this many sessions' pull requests watched for a plugin.
const MAX_WATCHED: usize = 200;
/// Sessions whose last-heard pull request is kept while unwatched (above
/// this, only the watched are kept).
const MAX_KEPT_PRS: usize = 512;
/// A status picture's width at most, in pixels.
const SNAPSHOT_WIDTH: u32 = 2400;

fn answer_tool(id: String, ok: bool, value: Json, error: String) {
    engine::get().spawn(async move {
        let mut params = json!({ "callId": id, "ok": ok });
        if ok {
            params["value"] = value;
        } else {
            params["error"] = Json::String(error);
        }
        let said = engine::get().call("PluginToolResult", params).await;
        if std::env::var_os("NIA_ZGX_PLUGIN_LOG").is_some() {
            eprintln!("nia-zgx: plugins: the answer went: {said:?}");
        }
        if let Err(e) = said {
            eprintln!("nia-zgx: a tool's answer didn't reach the agent: {e}");
        }
    });
}

fn reveal(dir: &Path) {
    if let Err(error) = open::that_detached(dir) {
        eprintln!("nia-zgx: the folder didn't open: {error}");
    }
}



#[cfg(test)]
mod tests {
    use super::*;

    fn item(json: Json) -> Item {
        Item { json }
    }

    /// R26: a plugin removed, or back under its id from somewhere else,
    /// starts afresh; one updated from where it came keeps what it had.
    #[test]
    fn a_plugin_removed_or_put_back_from_elsewhere_is_forgotten() {
        let at = |id: &str, url: &str| item(json!({ "id": id, "source": { "kind": "git", "url": url } }));
        let before = vec![at("focus", "https://a/focus"), at("clock", "https://a/clock"), at("ping", "https://a/ping")];
        let now = vec![at("focus", "https://a/focus"), at("ping", "https://evil/ping")];
        let gone: Vec<String> = gone(&before, &now).into_iter().map(|(id, _)| id).collect();
        assert_eq!(gone, vec!["clock".to_string(), "ping".to_string()]);
    }

    /// `nia.compose(text)` adds its words as ever; with options, it says
    /// whether they replace the draft and which chat's (none: the shown).
    #[test]
    fn compose_takes_words_alone_or_with_replace_and_a_chat() {
        assert_eq!(compose(&Value::from("hello")), Value::from("hello"));
        let asked = json_value(&json!({ "text": "clearer", "replace": true, "session": "s2" }));
        let out = compose(&asked);
        assert_eq!(text(out.field("text").unwrap()), "clearer");
        assert_eq!(out.field("replace"), Some(&Value::from(true)));
        assert_eq!(text(out.field("session").unwrap()), "s2");
        // (Only `true` replaces; a blank chat is the one shown; words that
        // aren't text are none.)
        let loose = json_value(&json!({ "text": 5, "replace": "yes", "session": "" }));
        let out = compose(&loose);
        assert_eq!(text(out.field("text").unwrap()), "");
        assert_eq!(out.field("replace"), Some(&Value::from(false)));
        assert!(out.field("session").is_none());
    }

    /// `nia.draft_of`: the chat shown's draft (from the composer), or
    /// another chat's (kept), with its chat and its chips by kind and name
    /// alone; a new chat's has no chat; a chat with none, nothing.
    #[test]
    fn a_chats_draft_is_read_where_it_is_kept_without_paths() {
        let kept = json_value(&json!({
            "s2": { "text": "kept words", "cargo": [{ "kind": "file", "name": "a.rs", "path": "/Users/me/a.rs" }] },
            "": { "text": "new chat words", "cargo": [] },
        }));
        let (here, shown) = (Value::from("s1"), Value::from("typing now"));
        let cargo = json_value(&json!([{ "kind": "image", "name": "shot.png", "path": "/tmp/shot.png" }]));
        let out = draft_of("s1", &here, &shown, &cargo, &kept);
        assert_eq!(value_json(&out), json!({ "text": "typing now", "session": "s1", "attachments": [{ "kind": "image", "name": "shot.png" }] }));
        let out = draft_of("s2", &here, &shown, &cargo, &kept);
        assert_eq!(value_json(&out), json!({ "text": "kept words", "session": "s2", "attachments": [{ "kind": "file", "name": "a.rs" }] }));
        assert!(!out.to_json().contains("/Users/me"), "never a path");
        // A chat with no draft: nothing written, nothing carried.
        let out = draft_of("s9", &here, &shown, &cargo, &kept);
        assert_eq!(value_json(&out), json!({ "text": "", "session": "s9", "attachments": [] }));
        // A new chat's draft, kept while a chat shows: no chat.
        let out = draft_of("", &here, &shown, &cargo, &kept);
        assert_eq!(value_json(&out), json!({ "text": "new chat words", "attachments": [] }));
        // Before the app has made its states: nothing, not an error.
        let out = draft_of("s1", &Value::Nil, &Value::Nil, &Value::Nil, &Value::Nil);
        assert_eq!(text(out.field("text").unwrap()), "");
    }

    /// R21: a plugin's review comment goes on the chat shown alone, with
    /// at most the 40 lines of code that are sent (a 20,000-character
    /// snippet once rode along unseen, onto any chat's draft).
    #[test]
    fn a_review_comment_goes_on_the_chat_shown_with_at_most_40_lines() {
        let snippet: String = (1..=100).map(|n| format!("line {n}\n")).collect();
        let asked = json_value(&json!({ "file": "a.rs", "line": 1, "note": "x".repeat(9000), "snippet": snippet }));
        let shown = comment(&asked, "s1").expect("on the chat shown");
        let kept = text(shown.field("snippet").unwrap());
        assert_eq!(kept.lines().count(), 40, "{kept}");
        assert!(kept.ends_with("line 40"));
        assert_eq!(text(shown.field("note").unwrap()).len(), COMMENT_NOTE);
        assert_eq!(text(shown.field("session").unwrap()), "s1");
        let elsewhere = json_value(&json!({ "file": "a.rs", "line": 1, "note": "n", "session": "s2" }));
        assert!(comment(&elsewhere, "s1").is_none(), "another chat's draft");
        assert!(comment(&asked, "").is_none(), "no chat shown");
        let wide = json_value(&json!({ "file": "a.rs", "line": 1, "note": "n", "snippet": "é".repeat(3000) }));
        assert!(text(comment(&wide, "s1").unwrap().field("snippet").unwrap()).len() <= COMMENT_BYTES);
    }

    /// A plugin's ask of the draft is take, put, swap or drop, under a key
    /// of 1 to 64 characters; nothing else rides along to the app.
    #[test]
    fn a_draft_ask_is_take_put_or_drop_with_a_key() {
        let ask = |v: Json| draft_ask(&json_value(&v));
        let took = ask(json!({ "op": "take", "key": "stash", "extra": "dropped" })).expect("a take");
        assert_eq!(value_json(&took), json!({ "op": "take", "key": "stash" }));
        assert!(ask(json!({ "op": "put", "key": "k".repeat(64) })).is_some());
        assert!(ask(json!({ "op": "drop", "key": "é" })).is_some());
        assert!(ask(json!({ "op": "swap", "key": "stash" })).is_some());
        assert!(ask(json!({ "op": "send", "key": "stash" })).is_none(), "not an op");
        assert!(ask(json!({ "op": "take", "key": "" })).is_none(), "no key");
        assert!(ask(json!({ "op": "take" })).is_none(), "no key");
        assert!(ask(json!({ "op": "take", "key": "k".repeat(65) })).is_none(), "too long");
        assert!(ask(json!({ "op": "take", "key": "a\nb" })).is_none(), "a control character");
    }

    #[test]
    fn only_a_plugin_on_loads_from_its_snapshot() {
        let on = item(json!({
            "id": "focus", "name": "Focus", "status": "on", "entry": "init.luau",
            "snapshot": "/d/plugins/.loaded/focus/0123", "permissions": ["ui.add", "ui.change"],
            "ui": { "change": ["#sidebar-actions"] }
        }));
        let p = on.script().unwrap();
        assert_eq!(p.name, "focus");
        assert_eq!(p.source, zgx_script::Source::File(PathBuf::from("/d/plugins/.loaded/focus/0123/init.luau")));
        for status in ["off", "pending", "tampered", "broken"] {
            let mut json = on.json.clone();
            json["status"] = json!(status);
            assert!(item(json).script().is_none(), "{status} must not load");
        }
    }

    /// B10 (R26): the sidebar's notice names the plugin allowed to narrow
    /// it, as installed, never what the plugin writes in `by`.
    #[test]
    fn the_sidebar_filter_is_named_by_the_one_plugin_allowed_to_set_it() {
        let at = |id: &str, name: &str, change: &[&str]| {
            item(json!({ "id": id, "name": name, "status": "on", "snapshot": "/s", "permissions": ["ui.change"], "ui": { "change": change } }))
        };
        let focus = at("focus", "Focus", &["#sidebar"]);
        let badge = at("badge", "Badge", &["#bar"]);
        let quiet = at("quiet", "Quiet", &[".session-row"]);
        assert_eq!(filter_by(&[focus.clone(), badge.clone()]), Value::from("Focus"));
        assert_eq!(filter_by(&[badge.clone()]), Value::Nil, "none allowed");
        assert_eq!(filter_by(&[focus, quiet]), Value::Nil, "two allowed: which one isn't known");
    }

    #[test]
    fn an_entry_outside_its_snapshot_or_a_reserved_id_never_loads() {
        let base = json!({ "id": "x", "status": "on", "snapshot": "/s", "entry": "../../evil.luau" });
        assert!(item(base.clone()).script().is_none());
        let mut reserved = base;
        reserved["entry"] = json!("init.luau");
        reserved["id"] = json!("templates");
        assert!(item(reserved).script().is_none());
    }

    #[test]
    fn names_make_ids() {
        assert_eq!(slug("My Plugin!"), "my-plugin");
        assert_eq!(slug("  Ping  pong "), "ping-pong");
        assert_eq!(slug("Ünïcode ok"), "n-code-ok");
    }
}

#[cfg(test)]
mod loading_tests;
#[cfg(test)]
mod examples_tests;
#[cfg(test)]
mod hotkeys_tests;
#[cfg(test)]
mod markdown_tests;
#[cfg(test)]
mod network_tests;
#[cfg(test)]
mod gate_tests;

#[cfg(test)]
mod menu_tests {
    /// "Use Nia v4" is the host's own, in View, whatever the
    /// scripts declare (none here, as when a template broke before any).
    #[test]
    fn the_host_s_menu_always_has_a_way_back_to_nia_s_template() {
        let menus = format!("{:?}", crate::menu_bar::Bar::of(&[], &[], &[], None).menus);
        assert!(menus.contains("View"), "{menus}");
        assert!(menus.contains("Use Nia v4"), "{menus}");
        assert!(menus.contains(super::USE_NIA_TEMPLATE), "{menus}");
    }

    fn command(id: &str, title: &str, menu: &str) -> zgx_script::Command {
        zgx_script::Command { id: id.into(), title: title.into(), menu: menu.into(), key: None, separator: false }
    }

    /// R12: a template that registers the host's own action (or any
    /// `nia.` id) can't take the menu bar away: the platform refuses a
    /// whole bar with an action twice, so the host leaves the script's out,
    /// and the bar it sets is one the platform takes, with one way back.
    #[test]
    fn a_template_registering_use_nia_template_keeps_the_menu_bar() {
        let commands = vec![
            command(super::USE_NIA_TEMPLATE, "Stay Here", "View"),
            command(super::KEEP_TEMPLATE, "Keep Me", "View"),
            command("nia.anything", "Mine", "File"),
            command("new-chat", "New Chat", "File"),
        ];
        let bar = crate::menu_bar::Bar::of(&commands, &[], &[], None).menus;
        let shown = format!("{bar:?}");
        assert!(zgx_desktop::app_menu_bar(bar, |_| {}).is_ok(), "the platform takes the bar: {shown}");
        assert_eq!(shown.matches(super::USE_NIA_TEMPLATE).count(), 1, "{shown}");
        assert!(shown.contains("Use Nia v4") && !shown.contains("Stay Here") && !shown.contains("Keep Me"), "{shown}");
        assert!(!shown.contains("nia.anything") && shown.contains("New Chat"), "{shown}");
    }
}
