//! Usage stats (`ui/screens/usage`): the local usage ledger's totals.
//!
//! What scripts see, `usage_stats`:
//!
//!   usage_stats    { state = "loading" | "ready" | "error", stats?, error? }
//!                  stats is the engine's `GetUsageStats` answer: lifetime
//!                  totals, streaks, per-day totals and per-day/agent/model
//!                  records, all read from this device's local ledger.
//!
//!   usage.refresh  reads `GetUsageStats` again and publishes the answer.
//!                  It is an async action: scripts reach it with `ui.call`
//!                  (`ui/account/usage.luau`), the place the page asks from.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use serde_json::{Value as Json, json};
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Shared, Value};

use crate::engine;
use crate::plugins::{app_async_action, json_value};

/// How long one read of the ledger may take before the page is told it
/// failed: a local ledger answers in milliseconds, so a request still
/// unanswered after this would otherwise leave the page loading forever.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone)]
enum Status {
    Loading,
    Ready(Json),
    Error(String),
}

struct Usage {
    shared: RefCell<Vec<Shared>>,
    status: RefCell<Status>,
    /// The latest read asked for: an older read finishing late (or timing
    /// out late) is dropped instead of overwriting the newer answer.
    generation: Cell<u64>,
}

thread_local! {
    static USAGE: Rc<Usage> = Rc::new(Usage {
        shared: RefCell::default(),
        status: RefCell::new(Status::Loading),
        generation: Cell::new(0),
    });
}

fn value(status: &Status) -> Value {
    match status {
        Status::Loading => Value::record([
            ("state", Value::from("loading")),
            ("stats", Value::Nil),
            ("error", Value::Nil),
        ]),
        Status::Ready(stats) => Value::record([
            ("state", Value::from("ready")),
            ("stats", json_value(stats)),
            ("error", Value::Nil),
        ]),
        Status::Error(error) => Value::record([
            ("state", Value::from("error")),
            ("stats", Value::Nil),
            ("error", Value::from(error.as_str())),
        ]),
    }
}

fn publish(usage: &Usage) {
    let value = value(&usage.status.borrow());
    for shared in usage.shared.borrow().iter() {
        shared.set(value.clone());
    }
}

/// What a read ended as: the engine's answer or error, or no answer in time.
enum Heard {
    Answer(Result<Json, String>),
    Timeout,
}

/// The engine call raced against [`READ_TIMEOUT`], both on the window's own
/// tasks (the RPC future is not `Send`, so no tokio timeout around it).
struct Read<F> {
    call: Option<Pin<Box<F>>>,
    timer: Option<Pin<Box<zgx::timer::Sleep>>>,
}

impl<F: Future<Output = Result<Json, String>>> Future for Read<F> {
    type Output = Heard;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Heard> {
        let this = self.get_mut();
        if let Some(call) = this.call.as_mut()
            && let Poll::Ready(answer) = call.as_mut().poll(cx)
        {
            this.call = None;
            this.timer = None;
            return Poll::Ready(Heard::Answer(answer));
        }
        if let Some(timer) = this.timer.as_mut()
            && timer.as_mut().poll(cx).is_ready()
        {
            this.call = None;
            this.timer = None;
            return Poll::Ready(Heard::Timeout);
        }
        Poll::Pending
    }
}

async fn read_usage() -> Heard {
    let engine = engine::get();
    Read {
        call: Some(Box::pin(engine.call("GetUsageStats", json!({})))),
        timer: Some(Box::pin(zgx::timer::sleep(READ_TIMEOUT))),
    }
    .await
}

pub fn install(_cx: &mut WindowContext, host: &ScriptHost) {
    let usage = USAGE.with(Rc::clone);
    usage
        .shared
        .borrow_mut()
        .push(host.shared("usage_stats", value(&usage.status.borrow())));

    let u = usage.clone();
    app_async_action(host, "usage.refresh", move |_| {
        let u = u.clone();
        async move {
            let ticket = u.generation.get() + 1;
            u.generation.set(ticket);
            let next = match read_usage().await {
                Heard::Answer(Ok(answer)) => Status::Ready(answer),
                Heard::Answer(Err(error)) => {
                    let message = if error.to_ascii_lowercase().contains("unknown method") {
                        "outdated".to_string()
                    } else {
                        error
                    };
                    Status::Error(message)
                }
                Heard::Timeout => Status::Error("timed out".to_string()),
            };
            if u.generation.get() == ticket {
                *u.status.borrow_mut() = next;
                publish(&u);
            }
            Ok(Value::Nil)
        }
    });
}
