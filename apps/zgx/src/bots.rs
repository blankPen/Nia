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
//!                   alias, needKind?, updatedAt } } }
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
//! sends them.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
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
    "GetOutcomeGrant",
    "SetOutcomeGrant",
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
                decorate_ticket_details(&mut answer);
            }
            // A write: the engine's watchers say so a moment later, but the
            // screens shouldn't wait for a round trip to show their own
            // change. Reading the lists again is cheap and always right.
            let _ = &b;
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
    fn take(&self, method: &str, item: &Json) {
        let mut rows = item.as_array().cloned().or_else(|| item["list"].as_array().cloned()).unwrap_or_default();
        if method == "WatchTickets" {
            rows.iter_mut().for_each(decorate_ticket_summary);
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
                    rows.iter_mut().for_each(decorate_ticket_summary);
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
    }
}

fn decorate_ticket_summary(row: &mut Json) {
    if row["status"] == "waiting" && row["needKind"] == "external" {
        row["displayState"] = json!("waiting-external");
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
