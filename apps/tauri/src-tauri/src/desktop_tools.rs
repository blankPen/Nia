use crate::engine::Connection;
use nia_doc::{MessagePart, MessageStatus, parts::ToolDiffStat};
use nia_proto::{
    TOOL_OUTPUT_CHUNK_BYTES, TOOL_OUTPUT_MAX_BYTES, ToolCall, ToolDiff, ToolOutputChunk,
    ToolReview, redact, view,
};
use nia_rpc::{RpcError, capability_errors, methods};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolRow {
    id: String,
    part_index: usize,
    verb: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_lines: Option<u64>,
    full_output: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    diff: Option<String>,
    full_diff: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    stats: Option<Vec<ToolDiffStat>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    review: Option<ToolReview>,
}

pub fn private_call(call: &ToolCall, privacy_suppressed: bool) -> bool {
    privacy_suppressed
        || matches!(call, ToolCall::Exec { command } if nia_proto::delegation::contains_nia_cli_invocation(command))
}

pub fn row(
    part: &MessagePart,
    position: usize,
    status: Option<MessageStatus>,
) -> Option<(ToolRow, ToolCall, bool)> {
    let MessagePart::Tool {
        id,
        call,
        is_error,
        resolved,
        output,
        diff,
        output_ref,
        diff_ref,
        diff_stats,
        exit_code,
        output_truncated,
        output_lines,
        review,
        privacy_suppressed,
        ..
    } = part
    else {
        return None;
    };
    let private = private_call(call, *privacy_suppressed);
    let shown = if private {
        ToolCall::Unknown {
            name: "a tool".into(),
            input: None,
        }
    } else {
        nia_doc::parts::sanitize_tool_call(call)
    };
    let (verb, target, detail) = describe(&shown);
    let status = if *is_error {
        "failed"
    } else if *resolved {
        "completed"
    } else if status == Some(MessageStatus::Streaming) {
        "running"
    } else if status == Some(MessageStatus::Aborted) {
        "stopped"
    } else {
        "completed"
    };
    let show_output = !private
        && !matches!(call, ToolCall::Exec { command } if redact::command_prints_secrets(command));
    Some((
        ToolRow {
            id: id.clone(),
            part_index: position,
            verb,
            target,
            status,
            detail,
            output: if show_output {
                output
                    .as_deref()
                    .and_then(|text| limited(&redact::redact_command_output(text)))
            } else if !private && output.is_some() {
                Some(redact::SECRET_OUTPUT_WITHHELD.into())
            } else {
                None
            },
            exit_code: (!private).then_some(*exit_code).flatten(),
            output_lines: show_output.then_some(*output_lines).flatten(),
            full_output: show_output && (*output_truncated || output_ref.is_some()),
            diff: if private {
                None
            } else {
                diff.as_ref().map(diff_text)
            },
            full_diff: !private && diff_ref.is_some(),
            stats: if private {
                None
            } else {
                diff_stats.clone().or_else(|| {
                    diff.as_ref()
                        .map(|diff| vec![nia_doc::parts::diff_stat(diff)])
                })
            },
            review: if private { None } else { review.clone() },
        },
        shown,
        *is_error,
    ))
}

fn describe(call: &ToolCall) -> (&'static str, Option<String>, Option<String>) {
    let (_, display) = view::tool_chip_content(call);
    let (verb, target, detail) = match call {
        ToolCall::Exec { command } => ("Ran", display, Some(command.clone())),
        ToolCall::ReadFile { path } => ("Read", basename(path), Some(path.clone())),
        ToolCall::WriteFile { path, .. } => ("Wrote", basename(path), Some(path.clone())),
        ToolCall::EditFile { path, .. } => ("Edited", basename(path), Some(path.clone())),
        ToolCall::ApplyPatch { path } => (
            "Edited",
            path.as_deref().map(basename).unwrap_or(display),
            path.clone(),
        ),
        ToolCall::Search { .. } => ("Searched", display, None),
        ToolCall::Glob { .. } => ("Listed", display, None),
        ToolCall::WebFetch { prompt, .. } => ("Fetched", display, prompt.clone()),
        ToolCall::WebSearch { .. } => ("Searched the web", display, None),
        ToolCall::Todo { items } => (
            "Updated the plan",
            display,
            Some(
                items
                    .iter()
                    .map(|item| {
                        let mark = if item.done { "[x]" } else { "[ ]" };
                        format!("{mark} {}", item.text)
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
        ),
        ToolCall::Mcp { tool, .. } | ToolCall::Unknown { name: tool, .. }
            if call.is_subagent_spawn() =>
        {
            (
                "Ran a subagent",
                tool.strip_prefix("Agent: ").unwrap_or_default().into(),
                None,
            )
        }
        ToolCall::Mcp { .. } | ToolCall::Unknown { .. } => ("Used", display, None),
    };
    let target = limited(&redact::redact_output(&target)).map(|text| clamp(&text, 300));
    let detail = detail
        .as_deref()
        .and_then(|text| limited(&redact::redact_output(text)))
        .filter(|text| Some(text) != target.as_ref());
    (verb, target, detail)
}

fn basename(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .find(|segment| !segment.is_empty())
        .unwrap_or(path)
        .to_owned()
}

fn clamp(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

fn limited(text: &str) -> Option<String> {
    let text = text.trim_end();
    if text.trim().is_empty() {
        return None;
    }
    let mut lines = text.lines();
    let mut display = lines
        .by_ref()
        .take(200)
        .map(|line| clamp(line, 2_000))
        .collect::<Vec<_>>();
    if lines.next().is_some() {
        display.push("… more lines".into());
    }
    Some(display.join("\n"))
}

pub fn diff_text(diff: &ToolDiff) -> String {
    let old = redact::redact_output(diff.old_text.as_deref().unwrap_or_default());
    let new = redact::redact_output(&diff.new_text);
    let diff = similar::TextDiff::configure()
        .timeout(Duration::from_millis(50))
        .diff_lines(&old, &new);
    diff.unified_diff()
        .context_radius(3)
        .to_string()
        .lines()
        .take(600)
        .map(|line| clamp(line, 2_000))
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DetailKind {
    Output,
    Diff,
}

pub enum DetailSource {
    Command {
        id: String,
        execution_key: Option<String>,
    },
    Blob {
        reference: String,
        kind: DetailKind,
    },
}

#[derive(Serialize)]
pub struct ToolDetail {
    text: String,
    trimmed: bool,
}

pub fn authorized_detail(part: &MessagePart, kind: DetailKind) -> Option<DetailSource> {
    let MessagePart::Tool {
        id,
        call,
        execution_key,
        privacy_suppressed,
        output_truncated,
        output_ref,
        diff_ref,
        ..
    } = part
    else {
        return None;
    };
    if private_call(call, *privacy_suppressed) {
        return None;
    }
    match kind {
        DetailKind::Output => {
            if let ToolCall::Exec { command } = call {
                if redact::command_prints_secrets(command) {
                    return None;
                }
                if *output_truncated {
                    return Some(DetailSource::Command {
                        id: id.clone(),
                        execution_key: execution_key.clone(),
                    });
                }
            }
            output_ref.as_ref().map(|reference| DetailSource::Blob {
                reference: reference.clone(),
                kind,
            })
        }
        DetailKind::Diff => diff_ref.as_ref().map(|reference| DetailSource::Blob {
            reference: reference.clone(),
            kind,
        }),
    }
}

const OUTPUT_FAILED: &str = "Couldn't load the rest of this output. Try again.";

pub async fn read_detail(
    connection: &Connection,
    device: &str,
    chat: &str,
    source: DetailSource,
) -> Result<ToolDetail, String> {
    tokio::time::timeout(Duration::from_secs(15), async {
        match source {
            DetailSource::Command { id, execution_key } => {
                command_output(connection, device, chat, &id, execution_key.as_deref()).await
            }
            DetailSource::Blob { reference, kind } => {
                #[derive(Deserialize)]
                struct Blob {
                    text: String,
                }
                let blob: Blob = connection
                    .rpc
                    .call_as(methods::FETCH_TOOL_BLOB, json!({ "blobRef": reference }))
                    .await
                    .map_err(|_| "Couldn't load tool details. Try again.".to_owned())?;
                if blob.text.len() > TOOL_OUTPUT_MAX_BYTES {
                    return Err("Tool detail exceeds the display limit.".into());
                }
                let text = match kind {
                    DetailKind::Output => redact::redact_command_output(&blob.text),
                    DetailKind::Diff => {
                        let diff = serde_json::from_str(&blob.text)
                            .map_err(|_| "The saved diff is unavailable.")?;
                        diffs_on_worker(diff).await?
                    }
                };
                Ok(ToolDetail {
                    text,
                    trimmed: false,
                })
            }
        }
    })
    .await
    .map_err(|_| OUTPUT_FAILED.to_owned())?
}

async fn diffs_on_worker(diff: ToolDiff) -> Result<String, String> {
    tokio::task::spawn_blocking(move || diff_text(&diff))
        .await
        .map_err(|_| "Couldn't render the saved diff.".into())
}

async fn command_output(
    connection: &Connection,
    device: &str,
    chat: &str,
    id: &str,
    execution_key: Option<&str>,
) -> Result<ToolDetail, String> {
    const CHUNK_LIMIT: usize = TOOL_OUTPUT_MAX_BYTES.div_ceil(TOOL_OUTPUT_CHUNK_BYTES) + 2;
    let mut text = String::new();
    let mut params = json!({ "chatId": chat, "toolId": id, "offset": 0 });
    if let Some(key) = execution_key {
        params["executionKey"] = json!(key);
    }
    if device != connection.info.device_id {
        params["targetDeviceId"] = json!(device);
    }
    for _ in 0..CHUNK_LIMIT {
        let reply: ToolOutputChunk = connection
            .rpc
            .call_as(methods::READ_TOOL_OUTPUT, params.clone())
            .await
            .map_err(output_error)?;
        if text.len().saturating_add(reply.text.len()) > TOOL_OUTPUT_MAX_BYTES {
            break;
        }
        text.push_str(&reply.text);
        if reply.next_offset != text.len() as u64 {
            break;
        }
        if reply.done {
            return Ok(ToolDetail {
                text,
                trimmed: reply.trimmed,
            });
        }
        if reply.text.is_empty() {
            break;
        }
        params["offset"] = json!(reply.next_offset);
    }
    Err(OUTPUT_FAILED.into())
}

fn output_error(error: RpcError) -> String {
    match error {
        RpcError::Capability(code) if code == capability_errors::TOOL_OUTPUT_UNAVAILABLE => {
            "The rest of this output wasn't kept."
        }
        RpcError::Capability(code) if code == capability_errors::TOOL_OUTPUT_NOT_FINISHED => {
            "This command hasn't finished yet."
        }
        RpcError::Closed | RpcError::Transport(_) => "The device that ran this command is offline.",
        RpcError::UnknownMethod(_) => "Update Nia on the device that ran this command.",
        _ => OUTPUT_FAILED,
    }
    .into()
}
