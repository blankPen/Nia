use std::time::Duration;

use futures::StreamExt;
use nia_bot::store::TriageClaim;
use nia_frontdesk::model::{ChatModel, Message, ModelRequest, StreamEvent};
use nia_proto::Ticket;
use serde::Deserialize;

use super::{BotDeps, native, scheduler, verified};
use crate::{
    EngineError,
    source_control::{CheckCounts, CheckSignal},
};

const FALLBACK: &str = "当前提交的检查证据不足，不能确认原因或交付。请核对原始检查详情。";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Recommendation {
    InspectFailedJobs,
    InspectRunner,
    Insufficient,
}

impl Recommendation {
    fn note(self) -> &'static str {
        match self {
            Self::InspectFailedJobs => {
                "只读研判建议先查看失败的检查日志，区分代码问题和环境问题；尚未核实失败原因，也未执行修复。"
            }
            Self::InspectRunner => {
                "只读研判建议先查看运行器状态及取消或超时原因；尚未核实环境故障，也未执行重跑。"
            }
            Self::Insufficient => FALLBACK,
        }
    }
}

pub(super) async fn run(
    deps: &BotDeps,
    ticket: &Ticket,
    head: &str,
    base: &str,
    counts: CheckCounts,
    signals: &[CheckSignal],
) -> Result<(), EngineError> {
    let store = deps.bot.store();
    let model = if counts.total == 0 {
        None
    } else {
        store
            .bot(&ticket.bot_id)?
            .filter(|bot| !bot.paused)
            .and_then(|bot| native::pinned_model_for_bot(&bot, &deps.bot))
    };
    let slot = if model.is_some() {
        if scheduler::foreground_busy(deps, 1) {
            return Ok(());
        }
        let Ok(slot) = deps.bot.triage_slot.try_acquire() else {
            return Ok(());
        };
        Some(slot)
    } else {
        None
    };
    match store.claim_delivery_triage(
        ticket,
        head,
        base,
        model.as_ref().map_or("", |model| model.name()),
    )? {
        TriageClaim::Started(id) => {
            let recommendation = match model.as_ref() {
                Some(model) => {
                    tokio::time::timeout(Duration::from_secs(12), analyze(model.as_ref(), counts))
                        .await
                        .ok()
                        .flatten()
                        .map(Recommendation::note)
                }
                None => None,
            };
            drop(slot);
            let note = with_signals(recommendation.unwrap_or_else(|| fallback(counts)), signals);
            if store.finish_delivery_triage(ticket, id, Some(&note))? {
                verified::wait(deps, ticket, &note, true)?;
            }
        }
        TriageClaim::Existing(note) => {
            let fallback = with_signals(fallback(counts), signals);
            verified::wait(deps, ticket, note.as_deref().unwrap_or(&fallback), true)?;
        }
        TriageClaim::Exhausted => {
            verified::wait(deps, ticket, &with_signals(fallback(counts), signals), true)?
        }
        TriageClaim::Stale => {}
    }
    Ok(())
}

fn fallback(counts: CheckCounts) -> &'static str {
    match (
        counts.failed > 0,
        counts.cancelled > 0 || counts.timed_out > 0 || counts.startup_failed > 0,
    ) {
        (true, true) => {
            "既有检查失败，也有取消、超时或启动失败的记录；两者可能无关。请分别核对失败日志和运行器记录，目前未确认根因。"
        }
        (true, false) => Recommendation::InspectFailedJobs.note(),
        (false, true) => Recommendation::InspectRunner.note(),
        (false, false) => FALLBACK,
    }
}

pub(super) fn with_signals(recommendation: &str, signals: &[CheckSignal]) -> String {
    if signals.is_empty() {
        return recommendation.to_owned();
    }
    let facts = signals
        .iter()
        .map(|signal| format!("{}（{}）", signal.name, signal.state))
        .collect::<Vec<_>>()
        .join("、");
    format!("当前提交已观察到：{facts}。{recommendation}")
}

async fn analyze(model: &dyn ChatModel, counts: CheckCounts) -> Option<Recommendation> {
    let mut request = ModelRequest::new(
        "Suggest which evidence a human should inspect first, given only CI check counts. \
         Never infer that a check passed or that a failure cause is verified. \
         Return exactly one JSON string: \"inspect_failed_jobs\", \"inspect_runner\", \
         or \"insufficient\". Do not call tools.",
        vec![Message::user(serde_json::to_string(&counts).ok()?)],
        Vec::new(),
    );
    request.max_tokens = 128;
    let mut stream = model.stream(request).await.ok()?;
    let mut output = String::new();
    while let Some(event) = stream.next().await {
        match event.ok()? {
            StreamEvent::TextDelta(text) => {
                if output.len().saturating_add(text.len()) > 256 {
                    return None;
                }
                output.push_str(&text);
            }
            StreamEvent::ToolCall { .. } | StreamEvent::ToolCallTruncated { .. } => return None,
            StreamEvent::Done { stop_reason } => {
                if stop_reason
                    .as_deref()
                    .is_some_and(|reason| !matches!(reason, "end_turn" | "stop"))
                {
                    return None;
                }
                let recommendation = serde_json::from_str(&output).ok()?;
                return match recommendation {
                    Recommendation::InspectFailedJobs if counts.failed == 0 => None,
                    Recommendation::InspectRunner
                        if counts.cancelled == 0
                            && counts.startup_failed == 0
                            && counts.timed_out == 0 =>
                    {
                        None
                    }
                    other => Some(other),
                };
            }
            StreamEvent::ReasoningDelta(_) | StreamEvent::Usage(_) => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use nia_frontdesk::testing::{ScriptedModel, reply, tool_call};

    #[test]
    fn local_diagnosis_names_current_checks_without_claiming_a_root_cause() {
        let counts = CheckCounts {
            total: 5,
            failed: 1,
            timed_out: 1,
            ..Default::default()
        };
        let note = with_signals(
            fallback(counts),
            &[
                CheckSignal {
                    name: "unit".into(),
                    state: "未通过",
                },
                CheckSignal {
                    name: "build".into(),
                    state: "超时",
                },
            ],
        );
        assert!(note.contains("unit（未通过）"));
        assert!(note.contains("build（超时）"));
        assert!(note.contains("未确认根因"));
    }

    #[tokio::test]
    async fn triage_sends_only_readings_and_accepts_evidence_backed_suggestions() {
        let model = ScriptedModel::new(vec![reply("\"inspect_runner\"")]);
        let counts = CheckCounts {
            total: 2,
            failed: 1,
            timed_out: 1,
            ..Default::default()
        };
        assert_eq!(
            analyze(&model, counts).await,
            Some(Recommendation::InspectRunner)
        );
        let requests = model.requests();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].tools.is_empty());
        assert_eq!(requests[0].messages.len(), 1);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&requests[0].messages[0].text()).unwrap(),
            serde_json::json!({"total": 2, "failed": 1, "cancelled": 0, "timed_out": 1, "startup_failed": 0})
        );
    }

    #[tokio::test]
    async fn triage_ignores_actions_and_refuses_to_invent_a_signal() {
        let model = ScriptedModel::new(vec![
            vec![tool_call("call", "rerun_checks", serde_json::json!({}))],
            reply("\"inspect_failed_jobs\""),
        ]);
        let counts = CheckCounts {
            total: 2,
            timed_out: 1,
            ..Default::default()
        };
        assert_eq!(analyze(&model, counts).await, None);
        assert_eq!(analyze(&model, counts).await, None);
    }
}
