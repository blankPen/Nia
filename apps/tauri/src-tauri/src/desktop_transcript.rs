use crate::{
    desktop_attachments::{AttachmentLabel, split_trailer},
    desktop_engine::Monitor, desktop_input, desktop_markdown, desktop_queue::EditorInstance,
    desktop_tools, engine::Connection,
};
use nia_doc::{
    MessagePart, MessageRole, MessageStatus, SessionMessageEntry, TranscriptFrame,
    TranscriptUpdate, apply_transcript_frame, transcript_delta::PendingInput,
};
use nia_markdown::IncrementalParser;
use nia_proto::{HarnessId, SessionStatus, ToolCall, view::tool_group_summary};
use nia_rpc::methods;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::{State, WebviewWindow, ipc::Channel};
use tokio::sync::{mpsc, oneshot, watch};

const OPENING_BODIES: usize = 40;
const MAX_ROW_REQUEST: usize = 256;

struct Watch {
    channel_id: u32,
    chat_id: String,
    requested_rows: watch::Sender<Vec<String>>,
    details: mpsc::Sender<DetailRequest>,
    input: watch::Receiver<Option<PendingInput>>,
    _stop: oneshot::Sender<()>,
}

struct DetailRequest {
    message_id: String,
    part_index: usize,
    kind: desktop_tools::DetailKind,
    response: oneshot::Sender<Option<desktop_tools::DetailSource>>,
}

#[derive(Default)]
pub struct TranscriptWatches(Mutex<HashMap<String, Watch>>);

impl TranscriptWatches {
    pub fn close(&self, window: &str, id: Option<u32>) {
        let mut watches = self.0.lock().unwrap();
        if watches
            .get(window)
            .is_some_and(|watch| id.is_none_or(|id| watch.channel_id == id))
        {
            watches.remove(window);
        }
    }
}

#[derive(Serialize)]
pub struct TextMessage {
    id: String,
    role: MessageRole,
    parts: Vec<TranscriptPart>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<AttachmentLabel>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum TranscriptPart {
    Text {
        id: String,
        blocks: Vec<desktop_markdown::MarkdownBlock>,
    },
    Activity {
        id: String,
        summary: String,
        live: bool,
        rows: Vec<ActivityRow>,
    },
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ActivityRow {
    Tool(desktop_tools::ToolRow),
    Thought {
        id: String,
        blocks: Vec<desktop_markdown::MarkdownBlock>,
    },
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TranscriptEvent {
    Messages {
        #[serde(skip_serializing_if = "Option::is_none")]
        order: Option<Vec<String>>,
        changes: Vec<TextMessage>,
        total: usize,
        #[serde(rename = "historyPending")]
        history_pending: bool,
    },
    Input {
        prompt: Option<desktop_input::InputPrompt>,
    },
    Queue {
        items: Vec<QueuedText>,
    },
    QueueUnavailable,
    Unavailable,
}

#[derive(Clone, Serialize, PartialEq, Eq)]
pub struct QueuedText {
    id: String,
    text: String,
    index: usize,
    gate: &'static str,
    delivery: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<AttachmentLabel>,
}

#[derive(Deserialize)]
struct QueueItems {
    items: Vec<nia_doc::QueuedMessage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SteeringDescriptor {
    id: String,
    supports_steering: bool,
    steering_mode: String,
}

#[derive(Deserialize)]
struct OpeningUpdate {
    #[serde(flatten)]
    update: TranscriptUpdate,
    #[serde(default, rename = "historyPending")]
    history_pending: bool,
}

#[tauri::command]
pub fn watch_transcript(
    window: WebviewWindow,
    monitor: State<'_, Arc<Monitor>>,
    watches: State<'_, Arc<TranscriptWatches>>,
    editor: State<'_, EditorInstance>,
    chat_id: String,
    channel: Channel<TranscriptEvent>,
) -> Result<(), String> {
    let connection = monitor.session_connection(&chat_id)?;
    let monitor = monitor.inner().clone();
    let id = channel.id();
    let label = window.label().to_owned();
    let editor = editor.for_window(&label);
    let (stop, mut cancelled) = oneshot::channel();
    let (requested_rows, requests) = watch::channel(Vec::new());
    let (details, detail_requests) = mpsc::channel(8);
    let (input_updates, input) = watch::channel(None);
    let watches = watches.inner().clone();
    watches.0.lock().unwrap().insert(
        label.clone(),
        Watch {
            channel_id: id,
            chat_id: chat_id.clone(),
            requested_rows,
            details,
            input,
            _stop: stop,
        },
    );
    tauri::async_runtime::spawn(async move {
        tokio::select! {
            _ = &mut cancelled => {},
            () = async {
                tokio::join!(
                    async {
                        if stream(&connection, &chat_id, &channel, requests, detail_requests, input_updates).await.is_err() {
                            let _ = channel.send(TranscriptEvent::Unavailable);
                        }
                    },
                    async {
                        if stream_queue(&connection, &monitor, &chat_id, &editor, &channel).await.is_err() {
                            let _ = channel.send(TranscriptEvent::QueueUnavailable);
                        }
                    },
                );
            } => {},
        }
        watches.close(&label, Some(id));
    });
    Ok(())
}

#[tauri::command]
pub async fn respond_transcript_input(
    window: WebviewWindow,
    monitor: State<'_, Arc<Monitor>>,
    watches: State<'_, Arc<TranscriptWatches>>,
    channel_id: u32,
    request_id: String,
    response: desktop_input::InputResponse,
) -> Result<(), String> {
    let (chat, command) = {
        let watches = watches.0.lock().unwrap();
        let watch = watches
            .get(window.label())
            .filter(|watch| watch.channel_id == channel_id && watch.input.has_changed().is_ok())
            .ok_or("The conversation is no longer open")?;
        let input = watch.input.borrow();
        let pending = input
            .as_ref()
            .filter(|input| input.request_id == request_id)
            .ok_or("This request is no longer waiting for a response")?;
        (
            watch.chat_id.clone(),
            desktop_input::command(pending, response)?,
        )
    };
    let connection = monitor.session_connection(&chat)?;
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        connection.rpc.call(
            methods::QUEUE_COMMAND,
            json!({"chatId": chat, "command": command}),
        ),
    )
    .await;
    match result {
        Ok(Ok(_)) => Ok(()),
        Err(_) | Ok(Err(nia_rpc::RpcError::Closed | nia_rpc::RpcError::Transport(_))) => Err(
            "Response status is unknown. Check whether the agent is still waiting before retrying."
                .into(),
        ),
        Ok(Err(_)) => Err("Nia Engine could not accept the response.".into()),
    }
}

#[tauri::command]
pub async fn read_transcript_tool_detail(
    window: WebviewWindow,
    monitor: State<'_, Arc<Monitor>>,
    watches: State<'_, Arc<TranscriptWatches>>,
    channel_id: u32,
    message_id: String,
    part_index: usize,
    kind: desktop_tools::DetailKind,
) -> Result<desktop_tools::ToolDetail, String> {
    let (chat, requests) = watches
        .0
        .lock()
        .unwrap()
        .get(window.label())
        .filter(|watch| watch.channel_id == channel_id)
        .map(|watch| (watch.chat_id.clone(), watch.details.clone()))
        .ok_or("The conversation is no longer open")?;
    let (response, authorized) = oneshot::channel();
    requests
        .try_send(DetailRequest {
            message_id,
            part_index,
            kind,
            response,
        })
        .map_err(|_| "The conversation is busy. Try again.")?;
    let source = tokio::time::timeout(Duration::from_secs(3), authorized)
        .await
        .map_err(|_| "The conversation is busy. Try again.")?
        .map_err(|_| "The conversation is no longer open")?
        .ok_or("Tool details are unavailable")?;
    let (connection, session) = monitor.session_context(&chat)?;
    desktop_tools::read_detail(&connection, &session.device_id, &chat, source).await
}

#[tauri::command]
pub fn request_transcript_rows(
    window: WebviewWindow,
    watches: State<'_, Arc<TranscriptWatches>>,
    channel_id: u32,
    ids: Vec<String>,
) {
    if ids.len() > MAX_ROW_REQUEST {
        return;
    }
    let watches = watches.0.lock().unwrap();
    if let Some(watch) = watches
        .get(window.label())
        .filter(|watch| watch.channel_id == channel_id)
    {
        watch.requested_rows.send_replace(ids);
    }
}

#[tauri::command]
pub fn unwatch_transcript(
    window: WebviewWindow,
    watches: State<'_, Arc<TranscriptWatches>>,
    channel_id: u32,
) {
    watches.close(window.label(), Some(channel_id));
}

async fn stream(
    connection: &Connection,
    chat_id: &str,
    channel: &Channel<TranscriptEvent>,
    mut requests: watch::Receiver<Vec<String>>,
    mut detail_requests: mpsc::Receiver<DetailRequest>,
    input_updates: watch::Sender<Option<PendingInput>>,
) -> Result<(), ()> {
    let rpc = &connection.rpc;
    let request = json!({"chatId": chat_id, "openingTail": true, "partPatches": true});
    let mut subscription = tokio::time::timeout(
        Duration::from_secs(8),
        rpc.subscribe_checked(methods::WATCH_DOC_MESSAGES, request),
    )
    .await
    .map_err(|_| ())?
    .map_err(|_| ())?;
    let mut projection = Projection::default();
    loop {
        let event = tokio::select! {
            item = subscription.recv() => {
                let frame = serde_json::from_value(item.ok_or(())?).map_err(|_| ())?;
                let event = projection.apply(frame)?;
                let pending = projection.pending_input();
                let changed = *input_updates.borrow() != pending;
                if changed {
                    let prompt = pending.as_ref().map(desktop_input::InputPrompt::from);
                    input_updates.send_replace(pending);
                    if channel.send(TranscriptEvent::Input { prompt }).is_err() { return Ok(()) }
                }
                event
            }
            request = requests.changed() => {
                request.map_err(|_| ())?;
                projection.fulfill(&requests.borrow_and_update())
            }
            detail = detail_requests.recv() => {
                let DetailRequest { message_id, part_index, kind, response } = detail.ok_or(())?;
                let source = projection.detail(&message_id, part_index, kind);
                let _ = response.send(source);
                None
            }
        };
        if let Some(event) = event
            && channel.send(event).is_err()
        {
            return Ok(());
        }
    }
}

#[derive(Default)]
struct Projection {
    entries: Vec<SessionMessageEntry>,
    positions: HashMap<String, usize>,
    order: Vec<String>,
    visible: HashSet<String>,
    hydrated: HashSet<String>,
    streams: HashMap<String, HashMap<String, IncrementalParser>>,
    sent_metadata: Option<(usize, bool)>,
}

impl Projection {
    fn pending_input(&self) -> Option<PendingInput> {
        let assistant = self
            .entries
            .iter()
            .rev()
            .find(|entry| entry.role == MessageRole::Assistant)?;
        assistant.parts.iter().rev().find_map(|part| match part {
            MessagePart::Input {
                request_id,
                questions,
                resolved: false,
                ..
            } if !questions.is_empty() => Some(PendingInput {
                request_id: request_id.clone(),
                questions: questions.clone(),
            }),
            _ => None,
        })
    }

    fn detail(
        &self,
        message: &str,
        part: usize,
        kind: desktop_tools::DetailKind,
    ) -> Option<desktop_tools::DetailSource> {
        if !self.hydrated.contains(message) {
            return None;
        }
        let &position = self.positions.get(message)?;
        desktop_tools::authorized_detail(self.entries[position].parts.get(part)?, kind)
    }

    fn apply(&mut self, frame: OpeningUpdate) -> Result<Option<TranscriptEvent>, ()> {
        let structural = match &frame.update.frame {
            TranscriptFrame::Reset { .. } => true,
            TranscriptFrame::Delta { upsert, remove, .. } => {
                !upsert.is_empty() || !remove.is_empty()
            }
        };
        let changed: HashSet<String> = match &frame.update.frame {
            TranscriptFrame::Reset { .. } => self.hydrated.clone(),
            TranscriptFrame::Delta {
                upsert,
                append,
                parts,
                ..
            } => upsert
                .iter()
                .map(|row| row.entry.id.clone())
                .chain(append.iter().map(|row| row.entry.clone()))
                .chain(parts.iter().map(|row| row.entry.clone()))
                .collect(),
        };
        apply_transcript_frame(&mut self.entries, frame.update.frame).map_err(|_| ())?;
        if structural {
            self.positions = self
                .entries
                .iter()
                .enumerate()
                .map(|(index, row)| (row.id.clone(), index))
                .collect();
        }
        let first = self.sent_metadata.is_none();
        let mut order = None;
        if first
            || structural
            || changed.iter().any(|id| {
                self.visible.contains(id)
                    != self
                        .positions
                        .get(id)
                        .is_some_and(|&index| has_content(&self.entries[index]))
            })
        {
            let next_order: Vec<_> = self
                .entries
                .iter()
                .filter(|entry| has_content(entry))
                .map(|entry| entry.id.clone())
                .collect();
            if first || next_order != self.order {
                self.visible = next_order.iter().cloned().collect();
                self.hydrated.retain(|id| self.visible.contains(id));
                self.streams.retain(|id, _| self.visible.contains(id));
                order = Some(next_order.clone());
                self.order = next_order;
            }
        }
        let needed: Vec<_> = if first {
            self.order
                .iter()
                .rev()
                .take(OPENING_BODIES)
                .cloned()
                .collect()
        } else {
            changed
                .into_iter()
                .filter(|id| self.hydrated.contains(id))
                .collect()
        };
        let changes = self.render(needed);
        let current = (self.entries.len(), frame.history_pending);
        let meta_changed = self.sent_metadata.replace(current) != Some(current);
        Ok(
            (order.is_some() || !changes.is_empty() || meta_changed).then_some(
                TranscriptEvent::Messages {
                    order,
                    changes,
                    total: current.0,
                    history_pending: current.1,
                },
            ),
        )
    }

    fn render(&mut self, ids: Vec<String>) -> Vec<TextMessage> {
        ids.into_iter()
            .filter_map(|id| {
                let &index = self.positions.get(&id)?;
                self.hydrated.insert(id);
                Some(text_message(&self.entries[index], &mut self.streams))
            })
            .collect()
    }

    fn fulfill(&mut self, requested: &[String]) -> Option<TranscriptEvent> {
        let (total, history_pending) = self.sent_metadata?;
        let needed = requested
            .iter()
            .filter(|id| self.visible.contains(*id) && !self.hydrated.contains(*id))
            .cloned()
            .collect();
        let changes = self.render(needed);
        (!changes.is_empty()).then_some(TranscriptEvent::Messages {
            order: None,
            changes,
            total,
            history_pending,
        })
    }
}

fn has_content(entry: &SessionMessageEntry) -> bool {
    entry.parts.iter().any(|part| match part {
        MessagePart::Text { text, .. } | MessagePart::Reasoning { text, .. } => !text.is_empty(),
        MessagePart::Tool { .. } => true,
        MessagePart::Image { .. } => entry.role == MessageRole::User,
        _ => false,
    })
}

async fn stream_queue(
    connection: &Connection,
    monitor: &Monitor,
    chat_id: &str,
    editor: &str,
    channel: &Channel<TranscriptEvent>,
) -> Result<(), ()> {
    let mut subscription = tokio::time::timeout(
        Duration::from_secs(8),
        connection
            .rpc
            .subscribe_checked(methods::WATCH_QUEUE, json!({ "chatId": chat_id })),
    )
    .await
    .map_err(|_| ())?
    .map_err(|_| ())?;

    let agents: Vec<SteeringDescriptor> = tokio::time::timeout(
        Duration::from_secs(3),
        connection
            .rpc
            .call_as(methods::LIST_HARNESSES, json!({"includeRegistry":true})),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or_default();
    let mut live = monitor.live_sessions.subscribe();
    let mut queue = Vec::new();
    let mut last_sent = None;

    loop {
        tokio::select! {
            frame = subscription.recv() => {
                let rows: QueueItems = serde_json::from_value(frame.ok_or(())?).map_err(|_| ())?;
                queue = rows.items;
            },
            updated = live.changed() => { updated.map_err(|_| ())?; },
        }
        let (_, session) = monitor.session_context(chat_id).map_err(|_| ())?;
        let clock = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        let running = live.borrow().iter().any(|state| {
            state.chat_id == chat_id
                && matches!(
                    state.status,
                    SessionStatus::Working | SessionStatus::AwaitingInput
                )
                && clock.saturating_sub(state.updated_at.timestamp_millis()) < 45_000
        });
        let config = session.config.as_ref();
        let harness = config.map(|config| config.harness).map(HarnessId::as_str);
        // A remote device can advertise a different catalog. Keep that action
        // non-interrupting until we have its capabilities.
        let local = session.device_id == connection.info.device_id;
        let can_steer = local
            && running
            && agents.iter().any(|agent| {
                Some(agent.id.as_str()) == harness
                    && agent.supports_steering
                    && agent.steering_mode == "step-boundary"
            });
        let items: Vec<_> = queue
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let gate = match &item.delivery_gate {
                    Some(nia_doc::QueueDeliveryGate::Editing {
                        owner_device_id,
                        owner_instance_id,
                        ..
                    }) if owner_device_id == &connection.info.device_id
                        && owner_instance_id == editor =>
                    {
                        "editing_here"
                    }
                    Some(nia_doc::QueueDeliveryGate::Editing { .. }) => "editing",
                    Some(nia_doc::QueueDeliveryGate::ReviewRequired { .. }) => "review",
                    None => "open",
                };
                let changed_agent = item.config.as_ref().is_some_and(|target| {
                    config.is_none_or(|active| {
                        target.harness != active.harness
                            || target.model != active.model
                            || target.reasoning != active.reasoning
                            || target.model_options != active.model_options
                    })
                });
                let delivery = if can_steer && !changed_agent && item.attachments.is_empty() {
                    "steer"
                } else if local && running {
                    "interrupt"
                } else {
                    "next"
                };
                QueuedText {
                    id: item.id.clone(),
                    text: item.text.clone(),
                    index,
                    gate,
                    delivery,
                    attachments: item.attachments.iter().map(|path| AttachmentLabel::from(path.as_str())).collect(),
                }
            })
            .collect();
        if last_sent.as_ref() == Some(&items) {
            continue;
        }
        last_sent = Some(items.clone());
        if channel.send(TranscriptEvent::Queue { items }).is_err() {
            return Ok(());
        }
    }
}

fn text_message(
    entry: &SessionMessageEntry,
    streams: &mut HashMap<String, HashMap<String, IncrementalParser>>,
) -> TextMessage {
    let mut previous = streams.remove(&entry.id).unwrap_or_default();
    let mut active = HashMap::new();
    let mut blocks = |id: &str, text: &str| {
        let (blocks, parser) =
            desktop_markdown::parse(text, entry.role, entry.status, previous.remove(id));
        if let Some(parser) = parser {
            active.insert(id.to_owned(), parser);
        }
        blocks
    };
    let mut parts = Vec::new();
    let mut attachment_paths = Vec::new();
    let mut activity = Activity::default();
    for (index, part) in entry.parts.iter().enumerate() {
        match part {
            MessagePart::Text { id, text } if !text.is_empty() => {
                let text = if entry.role == MessageRole::User {
                    let (body, paths) = split_trailer(text);
                    attachment_paths.extend(paths);
                    body
                } else { text.as_str() };
                activity.finish_into(&mut parts, false);
                if !text.is_empty() {
                    parts.push(TranscriptPart::Text { id: id.clone(), blocks: blocks(id, text) });
                }
            }
            MessagePart::Reasoning { id, text } if !text.is_empty() => {
                activity.push(
                    index,
                    ActivityRow::Thought {
                        id: id.clone(),
                        blocks: blocks(id, text),
                    },
                );
            }
            MessagePart::Tool { .. } => {
                if let Some((row, call, failed)) = desktop_tools::row(part, index, entry.status) {
                    activity.push(index, ActivityRow::Tool(row));
                    activity.calls.push((call, failed));
                }
            }
            MessagePart::Image { path, .. } if entry.role == MessageRole::User => attachment_paths.push(path),
            _ => {}
        }
    }
    activity.finish_into(&mut parts, entry.status == Some(MessageStatus::Streaming));
    if !active.is_empty() {
        streams.insert(entry.id.clone(), active);
    }
    TextMessage {
        id: entry.id.clone(),
        role: entry.role,
        parts,
        attachments: {
            let mut seen = HashSet::new();
            attachment_paths.into_iter().filter(|path| seen.insert(*path)).map(AttachmentLabel::from).collect()
        },
    }
}

#[derive(Default)]
struct Activity {
    first: usize,
    rows: Vec<ActivityRow>,
    calls: Vec<(ToolCall, bool)>,
}

impl Activity {
    fn push(&mut self, index: usize, row: ActivityRow) {
        if self.rows.is_empty() {
            self.first = index;
        }
        self.rows.push(row);
    }

    fn finish_into(&mut self, parts: &mut Vec<TranscriptPart>, live: bool) {
        if self.rows.is_empty() {
            return;
        }
        let summary = if self.calls.is_empty() {
            "Thought process".into()
        } else {
            tool_group_summary(&self.calls)
        };
        parts.push(TranscriptPart::Activity {
            id: format!("activity:{}", self.first),
            summary,
            live,
            rows: std::mem::take(&mut self.rows),
        });
        self.calls.clear();
    }
}
