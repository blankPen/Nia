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

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::{Value as Json, json};
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Shared, Value};

use crate::engine;
use crate::plugins::{app_async_action, json_value};

#[derive(Clone)]
enum Status {
    Loading,
    Ready(Json),
    Error(String),
}

struct Usage {
    shared: RefCell<Vec<Shared>>,
    status: RefCell<Status>,
}

thread_local! {
    static USAGE: Rc<Usage> = Rc::new(Usage {
        shared: RefCell::default(),
        status: RefCell::new(Status::Loading),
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
            match engine::get().call("GetUsageStats", json!({})).await {
                Ok(answer) => *u.status.borrow_mut() = Status::Ready(answer),
                Err(error) => {
                    let message = if error.to_ascii_lowercase().contains("unknown method") {
                        "outdated".to_string()
                    } else {
                        error
                    };
                    *u.status.borrow_mut() = Status::Error(message);
                }
            }
            publish(&u);
            Ok(Value::Nil)
        }
    });
}
