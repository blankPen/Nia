//! Bots (`ui/screens/bots`): the Bot list, each Bot's tickets and the inbox
//! of what waits on a person. The engine owns all of it — its ledger, the
//! folders, the workers — and this carries its answers and streams.
//!
//! What scripts see, `bots`, `bot_tickets`, `bot_inbox` and `bot_tasks`:
//!
//!   bots          { state = "waiting" | "ready", bots = { { id, name,
//!                   folder, harness, model?, soulSummary, projectCount,
//!                   runningTickets, todoTickets, paused } } }
//!   bot_tickets   { state, tickets = { { id, botId, number, title, status,
//!                   alias, needKind?, pullRequest?, pullRequestState?,
//!                   updatedAt } } }
//!   bot_inbox     { state, items = { { ticketId, botId, botName, number,
//!                   title, need, updatedAt } } }
//!   bot_tasks     { state, tasks = { { id, botId, number, title, status,
//!                   project?, chatId?, resultSummary, updatedAt } } }
//!
//!   bots.call({ method, params })  one of the engine's Bot methods
//!                                  (BOT_METHODS), its answer
//!
//! The four lists are watched once a connection (`WatchBots`,
//! `WatchTickets`, `WatchBotInbox`, `WatchBotTasks`) and kept as the engine
//! sends them. A ticket that names a GitHub pull request also carries its
//! state (`pullRequestState`: "open" | "merged" | "closed" | "draft"),
//! read from the engine's `GetChangeRequest` and cached here so the Issues
//! list and a ticket's details show the same thing.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use serde_json::{Value as Json, json};
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Shared, Value};

use crate::auth::text;
use crate::engine::{self, rpc::Watch};
use crate::plugins::{json_value, value_json};

/// The engine's methods the Bots screens may call. Everything the ledger
/// holds goes through here; nothing else of the engine's does.
const BOT_METHODS: &[&str] = &[
    "ListBranches",
    "ListBots",
    "GetBot",
    "ListBotProjects",
    "CreateBot",
    "UpdateBot",
    "DeleteBot",
    "ListTickets",
    "GetTicket",
    "CreateTicket",
    "UpdateTicket",
    "CancelTicket",
    "RetryTicket",
    "SetTicketStatus",
    "ArchiveTicket",
    "DeleteTicket",
    "ControlOutcome",
    "ListBotInbox",
    "ListBotTasks",
    "GetBotTask",
    "CancelBotTask",
    "RotateBotHomeChat",
    "ListBotChannels",
    "UpsertBotChannel",
    "DeleteBotChannel",
    "SetBotChannelEnabled",
    "DismissBotChannelHealth",
    "TestBotChannel",
    "GetLarkCliStatus",
    "DetectFrontDeskProviders",
    "ApplyFrontDeskProvider",
    "ListFrontDeskModels",
    "SaveFrontDeskCredential",
    "GetFrontDeskUsage",
    "ListBotMemory",
    "EditBotMemory",
    "DeleteBotMemory",
    "ConsolidateBotMemory",
    "ReviewBotMemory",
    "ListScheduledTasks",
    "GetScheduledTask",
    "CreateScheduledTask",
    "UpdateScheduledTask",
    "DeleteScheduledTask",
    "SetScheduledTaskEnabled",
    "RunScheduledTask",
    "ListScheduledTaskRuns",
    "CancelScheduledTaskRun",
];

/// How long a pull request's state stays fresh before the host asks the
/// engine again (the engine caches its own read for five minutes too).
const PR_STATE_TTL: Duration = Duration::from_secs(300);
/// How long a failed read waits before trying again, so a refresh loop
/// doesn't hammer an engine without `gh` or a network.
const PR_STATE_RETRY: Duration = Duration::from_secs(60);

struct PrStateEntry {
    state: Option<String>,
    checked: Option<Instant>,
    pending: bool,
    ok: bool,
}

impl PrStateEntry {
    fn new() -> Self {
        Self { state: None, checked: None, pending: false, ok: false }
    }
}

struct Bots {
    shared_bots: RefCell<Vec<Shared>>,
    shared_tickets: RefCell<Vec<Shared>>,
    shared_inbox: RefCell<Vec<Shared>>,
    shared_tasks: RefCell<Vec<Shared>>,
    shared_scheduled: RefCell<Vec<Shared>>,
    bots: RefCell<Vec<Json>>,
    tickets: RefCell<Vec<Json>>,
    inbox: RefCell<Vec<Json>>,
    tasks: RefCell<Vec<Json>>,
    scheduled: RefCell<Vec<Json>>,
    /// A pull request's state by its canonical GitHub URL, as last read.
    pr_states: RefCell<HashMap<String, PrStateEntry>>,
    /// Anything heard yet: before that, "waiting" (the screens show it as
    /// loading rather than as a Bot-less account).
    heard: Cell<bool>,
    watching: Cell<bool>,
    watches: RefCell<Vec<Watch>>,
}

thread_local! {
    static BOTS: Rc<Bots> = Rc::new(Bots {
        shared_bots: RefCell::default(),
        shared_tickets: RefCell::default(),
        shared_inbox: RefCell::default(),
        shared_tasks: RefCell::default(),
        shared_scheduled: RefCell::default(),
        bots: RefCell::default(),
        tickets: RefCell::default(),
        inbox: RefCell::default(),
        tasks: RefCell::default(),
        scheduled: RefCell::default(),
        pr_states: RefCell::default(),
        heard: Cell::new(false),
        watching: Cell::new(false),
        watches: RefCell::default(),
    });
}

pub fn install(_cx: &mut WindowContext, host: &ScriptHost) {
    let bots = BOTS.with(Rc::clone);
    bots.shared_bots
        .borrow_mut()
        .push(host.shared("bots", bots.value_bots()));
    bots.shared_tickets
        .borrow_mut()
        .push(host.shared("bot_tickets", bots.value_tickets()));
    bots.shared_inbox
        .borrow_mut()
        .push(host.shared("bot_inbox", bots.value_inbox()));
    bots.shared_tasks
        .borrow_mut()
        .push(host.shared("bot_tasks", bots.value_tasks()));
    bots.shared_scheduled
        .borrow_mut()
        .push(host.shared("scheduled_tasks", bots.value_scheduled()));

    let b = bots.clone();
    crate::plugins::app_async_action(&host, "bots.call", move |args| {
        let method = args.field("method").map(text).unwrap_or_default();
        let params = args.field("params").map(value_json).unwrap_or(json!({}));
        let b = b.clone();
        async move {
            if !BOT_METHODS.contains(&method.as_str()) {
                return Err("refused".to_string());
            }
            let params = if params.is_object() {
                params
            } else {
                json!({})
            };
            let mut answer = engine::get().call(&method, params).await.map_err(|error| {
                // An engine too old for bots: said as what to do.
                if error.to_ascii_lowercase().contains("unknown method") {
                    "outdated".to_string()
                } else {
                    error
                }
            })?;
            if method == "GetTicket" {
                b.decorate_details(&mut answer);
            }
            Ok(json_value(&answer))
        }
    });
    let b = bots.clone();
    crate::plugins::app_async_action(&host, "bots.refresh", move |_| {
        let b = b.clone();
        async move {
            b.watch_once().await;
            Ok(Value::Nil)
        }
    });

    if !bots.watching.replace(true) {
        let weak = Rc::downgrade(&bots);
        engine::get().on_connect(move |rpc| {
            let Some(b) = weak.upgrade() else { return };
            let mut watches = Vec::new();
            for method in [
                "WatchBots",
                "WatchTickets",
                "WatchBotInbox",
                "WatchBotTasks",
                "WatchScheduledTasks",
            ] {
                let heard = Rc::downgrade(&b);
                let watched = method.to_string();
                let heard_method = watched.clone();
                watches.push(rpc.watch(method, json!({}), move |item| {
                    if let Some(b) = heard.upgrade() {
                        b.take(&heard_method, &item);
                    }
                }));
            }
            *b.watches.borrow_mut() = watches;
        });
    }
}

impl Bots {
    fn state(&self) -> &'static str {
        if self.heard.get() {
            "ready"
        } else {
            "waiting"
        }
    }

    fn value_bots(&self) -> Value {
        Value::record([
            ("state", Value::from(self.state())),
            ("bots", to_value(&self.bots.borrow())),
        ])
    }

    fn value_tickets(&self) -> Value {
        Value::record([
            ("state", Value::from(self.state())),
            ("tickets", to_value(&self.tickets.borrow())),
        ])
    }

    fn value_inbox(&self) -> Value {
        Value::record([
            ("state", Value::from(self.state())),
            ("items", to_value(&self.inbox.borrow())),
        ])
    }

    fn value_tasks(&self) -> Value {
        Value::record([
            ("state", Value::from(self.state())),
            ("tasks", to_value(&self.tasks.borrow())),
        ])
    }

    fn value_scheduled(&self) -> Value {
        Value::record([
            ("state", Value::from(self.state())),
            ("tasks", to_value(&self.scheduled.borrow())),
        ])
    }

    fn publish(&self) {
        let (bots, tickets, inbox, tasks, scheduled) = (
            self.value_bots(),
            self.value_tickets(),
            self.value_inbox(),
            self.value_tasks(),
            self.value_scheduled(),
        );
        for shared in self.shared_bots.borrow().iter() {
            shared.set(bots.clone());
        }
        for shared in self.shared_tickets.borrow().iter() {
            shared.set(tickets.clone());
        }
        for shared in self.shared_inbox.borrow().iter() {
            shared.set(inbox.clone());
        }
        for shared in self.shared_tasks.borrow().iter() {
            shared.set(tasks.clone());
        }
        for shared in self.shared_scheduled.borrow().iter() {
            shared.set(scheduled.clone());
        }
    }

    /// One watch frame: a whole list, which is what these watches send.
    fn take(self: &Rc<Self>, method: &str, item: &Json) {
        let mut rows = item.as_array().cloned().or_else(|| item["list"].as_array().cloned()).unwrap_or_default();
        if method == "WatchTickets" {
            let states = self.pr_states.borrow();
            rows.iter_mut().for_each(|row| decorate_ticket_summary(row, &states));
        }
        match method {
            "WatchBots" => *self.bots.borrow_mut() = rows,
            "WatchTickets" => *self.tickets.borrow_mut() = rows,
            "WatchBotInbox" => *self.inbox.borrow_mut() = rows,
            "WatchBotTasks" => *self.tasks.borrow_mut() = rows,
            "WatchScheduledTasks" => *self.scheduled.borrow_mut() = rows,
            _ => return,
        }
        self.heard.set(true);
        self.publish();
        if method == "WatchTickets" {
            self.refresh_pr_states();
        }
    }

    /// Reads the four lists once, for a refresh before a watch has come.
    async fn watch_once(self: Rc<Self>) {
        for (method, slot) in [
            ("ListBots", 0u8),
            ("ListTickets", 1),
            ("ListBotInbox", 2),
            ("ListBotTasks", 3),
            ("ListScheduledTasks", 4),
        ] {
            if let Ok(answer) = engine::get().call(method, json!({})).await {
                let mut rows = answer.as_array().cloned().unwrap_or_default();
                if slot == 1 {
                    let states = self.pr_states.borrow();
                    rows.iter_mut().for_each(|row| decorate_ticket_summary(row, &states));
                }
                match slot {
                    0 => *self.bots.borrow_mut() = rows,
                    1 => *self.tickets.borrow_mut() = rows,
                    2 => *self.inbox.borrow_mut() = rows,
                    3 => *self.tasks.borrow_mut() = rows,
                    _ => *self.scheduled.borrow_mut() = rows,
                }
            }
        }
        self.heard.set(true);
        self.publish();
        self.refresh_pr_states();
    }

    /// Starts a read of a pull request's state when the cache has none fresh
    /// for it: once per URL, never while one is in flight.
    fn ensure_pr_state(self: &Rc<Self>, url: String) {
        {
            let mut states = self.pr_states.borrow_mut();
            let now = Instant::now();
            let entry = states.entry(url.clone()).or_insert_with(PrStateEntry::new);
            if entry.pending {
                return;
            }
            let ttl = if entry.ok { PR_STATE_TTL } else { PR_STATE_RETRY };
            if entry.checked.is_some_and(|at| now.duration_since(at) < ttl) {
                return;
            }
            entry.pending = true;
        }
        let b = Rc::clone(self);
        engine::get().spawn(async move {
            let answer = engine::get().call("GetChangeRequest", json!({ "url": url })).await;
            b.finish_pr_state(&url, answer.ok());
        });
    }

    /// Reads the state of every ticket's pull request that names one.
    fn refresh_pr_states(self: &Rc<Self>) {
        let urls: Vec<String> = self
            .tickets
            .borrow()
            .iter()
            .filter_map(|row| row["pullRequest"].as_str().and_then(github_pr_url))
            .collect();
        for url in urls {
            self.ensure_pr_state(url);
        }
    }

    fn finish_pr_state(&self, url: &str, answer: Option<Json>) {
        let state = answer.as_ref().and_then(pr_state_from_answer);
        {
            let mut states = self.pr_states.borrow_mut();
            let entry = states.entry(url.to_string()).or_insert_with(PrStateEntry::new);
            entry.pending = false;
            entry.checked = Some(Instant::now());
            match state {
                Some(state) => {
                    entry.state = Some(state);
                    entry.ok = true;
                }
                None => entry.ok = false,
            }
        }
        self.apply_pr_states();
    }

    /// Puts the cached states on every ticket row and tells the screens.
    fn apply_pr_states(&self) {
        {
            let states = self.pr_states.borrow();
            let mut rows = self.tickets.borrow_mut();
            rows.iter_mut().for_each(|row| decorate_ticket_summary(row, &states));
        }
        self.publish();
    }

    /// A ticket's details, with its pull request's state from the same
    /// cache the list reads.
    fn decorate_details(self: &Rc<Self>, answer: &mut Json) {
        decorate_ticket_details(answer);
        let Some(url) = details_pr_url(answer) else { return };
        {
            let states = self.pr_states.borrow();
            if let Some(state) = states.get(&url).and_then(|entry| entry.state.clone())
                && let Some(ticket) = answer.get_mut("ticket").and_then(Json::as_object_mut)
            {
                ticket.insert("pullRequestState".into(), json!(state));
            }
        }
        self.ensure_pr_state(url);
    }
}

/// The canonical URL of a GitHub pull request (`https://github.com/owner/repo/pull/N`),
/// the same shape the engine's `GetChangeRequest` accepts; other links (a
/// placeholder, another forge) have no state to read.
fn github_pr_url(raw: &str) -> Option<String> {
    let rest = raw.trim().strip_prefix("https://github.com/")?.trim_end_matches('/');
    let mut parts = rest.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    if parts.next()? != "pull" {
        return None;
    }
    let number = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let clean = |part: &str| {
        !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    if !clean(owner) || !clean(repo) || !number.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if number.parse::<u64>().ok().is_none_or(|number| number == 0) {
        return None;
    }
    Some(format!("https://github.com/{owner}/{repo}/pull/{number}"))
}

/// `gh`'s pull request state in the design system's words: a draft is its
/// own state; anything else unrecognised is no state at all.
fn pr_state_from_answer(answer: &Json) -> Option<String> {
    let state = answer.get("state")?.as_str()?;
    let draft = answer.get("isDraft").and_then(Json::as_bool).unwrap_or(false);
    let state = match state.to_ascii_uppercase().as_str() {
        "OPEN" if draft => "draft",
        "OPEN" => "open",
        "MERGED" => "merged",
        "CLOSED" => "closed",
        _ => return None,
    };
    Some(state.to_string())
}

/// The pull request a `GetTicket` answer names, canonicalized.
fn details_pr_url(answer: &Json) -> Option<String> {
    let ticket = answer.get("ticket")?;
    let raw = ticket
        .pointer("/result/pullRequest")
        .and_then(Json::as_str)
        .or_else(|| ticket.get("pullRequest").and_then(Json::as_str))
        .or_else(|| answer.pointer("/delivery/pullRequest").and_then(Json::as_str))?;
    github_pr_url(raw)
}

fn decorate_ticket_summary(row: &mut Json, pr_states: &HashMap<String, PrStateEntry>) {
    if row["status"] == "waiting" && row["needKind"] == "external" {
        row["displayState"] = json!("waiting-external");
    }
    let state = row["pullRequest"]
        .as_str()
        .and_then(github_pr_url)
        .and_then(|url| pr_states.get(&url))
        .and_then(|entry| entry.state.clone());
    match state {
        Some(state) => row["pullRequestState"] = json!(state),
        None => {
            if let Some(object) = row.as_object_mut() {
                object.remove("pullRequestState");
            }
        }
    }
}

fn decorate_ticket_details(answer: &mut Json) {
    let (Some(ticket), Some(outcome)) = (
        answer.get("ticket"),
        answer.pointer("/view/outcome").filter(|value| value.is_object()),
    ) else {
        return;
    };
    let state = outcome["kind"].as_str().unwrap_or("unknown");
    let actions: &[&str] = match state {
        "cancelled" | "verified" | "manually-accepted" => &["reopen"],
        "paused" => &["resume", "cancel"],
        "in-progress" | "waiting-external" | "needs-decision" => &["pause", "cancel"],
        _ => &[],
    };
    let freshness = outcome["evidence"]["freshness"].as_str().unwrap_or("unknown");
    let evidence_key = match freshness {
        "fresh" => "bots.outcome.evidence_fresh",
        "stale" => "bots.outcome.evidence_stale",
        _ => "bots.outcome.evidence_unknown",
    };
    let status_key = match state {
        "verified" => "bots.outcome.verified",
        "manually-accepted" => "bots.outcome.manually_accepted",
        "paused" => "bots.outcome.paused",
        "cancelled" => "bots.issues.status_cancelled",
        "in-progress" if ticket["status"] == "todo" => "bots.issues.status_todo",
        "in-progress" => "bots.board.running",
        "waiting-external" => "bots.outcome.waiting_external",
        "needs-decision" => "bots.issues.group_waiting",
        _ => "bots.outcome.evidence_unknown",
    };
    let manual_confirmation = answer.get("manualConfirmation").is_none().then(|| {
        let closed = matches!(ticket["status"].as_str(), Some("done" | "cancelled"));
        let archived = ticket["archived"].as_bool().unwrap_or(false);
        let blocked = answer
            .get("unresolvedAction")
            .is_some_and(|value| !value.is_null());
        let turn_active = answer
            .pointer("/view/worker/turnInFlight")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        ticket["completionPolicy"].as_str() == Some("verified-pull-request")
            && !closed
            && !archived
            && !blocked
            && !turn_active
            && matches!(state, "waiting-external" | "needs-decision" | "unknown" | "paused")
    });
    answer["outcomeDisplay"] = json!({
        "statusKey": status_key,
        "evidenceKey": evidence_key,
        "actions": actions,
    });
    if let Some(manual_confirmation) = manual_confirmation {
        answer["manualConfirmation"] = json!(manual_confirmation);
    }
}

fn to_value(rows: &[Json]) -> Value {
    json_value(&json!(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pull_request_state_normalizes_github_states() {
        let state = |value: Json| pr_state_from_answer(&value);
        assert_eq!(state(json!({ "state": "OPEN", "isDraft": false })).as_deref(), Some("open"));
        assert_eq!(state(json!({ "state": "OPEN", "isDraft": true })).as_deref(), Some("draft"));
        assert_eq!(state(json!({ "state": "MERGED", "isDraft": false })).as_deref(), Some("merged"));
        assert_eq!(state(json!({ "state": "CLOSED", "isDraft": false })).as_deref(), Some("closed"));
        assert_eq!(state(json!({ "state": "UNKNOWN" })), None);
        assert_eq!(state(json!({})), None);
    }

    #[test]
    fn github_pr_url_canonicalizes_and_rejects_other_links() {
        assert_eq!(
            github_pr_url(" https://github.com/blankPen/Nia/pull/186/ ").as_deref(),
            Some("https://github.com/blankPen/Nia/pull/186")
        );
        assert_eq!(github_pr_url("https://github.com/example/repo/pull/7"), Some("https://github.com/example/repo/pull/7".into()));
        assert_eq!(github_pr_url("https://gitlab.com/owner/repo/-/merge_requests/7"), None);
        assert_eq!(github_pr_url("https://github.com/owner/repo/pull/0"), None);
        assert_eq!(github_pr_url("https://github.com/owner/repo/issues/7"), None);
        assert_eq!(github_pr_url("not a url"), None);
    }

    #[test]
    fn ticket_rows_carry_their_pull_request_state_from_the_cache() {
        let mut states = HashMap::new();
        states.insert(
            "https://github.com/blankPen/Nia/pull/186".to_string(),
            PrStateEntry {
                state: Some("open".into()),
                checked: None,
                pending: false,
                ok: true,
            },
        );
        let mut row = json!({
            "id": "tk-2",
            "status": "waiting",
            "needKind": "input",
            "pullRequest": "https://github.com/blankPen/Nia/pull/186",
        });
        decorate_ticket_summary(&mut row, &states);
        assert_eq!(row["pullRequestState"], json!("open"));

        let mut unknown = json!({
            "id": "tk-3",
            "status": "done",
            "pullRequest": "https://github.com/blankPen/Nia/pull/999",
            "pullRequestState": "merged",
        });
        decorate_ticket_summary(&mut unknown, &states);
        assert!(unknown.get("pullRequestState").is_none());
    }

    #[test]
    fn ticket_details_name_the_pull_request_they_carry() {
        let answer = json!({
            "ticket": { "id": "NIA-1", "result": { "pullRequest": "https://github.com/blankPen/Nia/pull/186" } },
            "delivery": null,
        });
        assert_eq!(
            details_pr_url(&answer).as_deref(),
            Some("https://github.com/blankPen/Nia/pull/186")
        );
        let from_delivery = json!({
            "ticket": { "id": "NIA-2" },
            "delivery": { "pullRequest": "https://github.com/blankPen/Nia/pull/187" },
        });
        assert_eq!(
            details_pr_url(&from_delivery).as_deref(),
            Some("https://github.com/blankPen/Nia/pull/187")
        );
        assert_eq!(details_pr_url(&json!({ "ticket": { "id": "NIA-3" } })), None);
    }
}
