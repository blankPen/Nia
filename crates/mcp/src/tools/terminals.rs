//! The terminals the person has open in Nia's terminal panel, read-only: list
//! them (`list_terminals`) and read one's newest output as plain text
//! (`read_terminal`). The engine's `ListTerminals` & `ReadTerminal`, sent to
//! another device by `targetDeviceId`. Nothing here opens a terminal, types
//! into one or closes one: what runs on the person's machine is theirs, and an
//! agent reads it only so it can act on what they already see.
//! The engine allows it only from a chat with full access
//! (rpc/agent_gate.rs).

use serde::Deserialize;
use serde_json::{Value, json};
use nia_rpc::{RpcError, methods};

use super::{ToolDef, Tools};

pub(super) const LIST_TERMINALS: &str = "list_terminals";
pub(super) const READ_TERMINAL: &str = "read_terminal";
pub(super) const NAMES: [&str; 2] = [LIST_TERMINALS, READ_TERMINAL];

fn device_schema() -> Value {
    json!({ "type": "string", "description": "Device id or exact name (see list_devices). Omit for this device." })
}

pub(super) fn catalog() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: LIST_TERMINALS,
            description: "The terminals the person has open in Nia on a device (this engine's when omitted), most recently active first: each one's `id`, `chatId` (when it was opened for a chat), `cwd`, `shell`, `cols`/`rows`, `busy` (a program is running in it), `exited` (its shell has ended) and `idleSeconds`. `chat` narrows to the terminals opened for one chat. Read one's output with read_terminal, passing the same device. Read-only; only a chat with full access may use this.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "device": device_schema(),
                    "chat": { "type": "string", "description": "Only terminals opened for this chat (id, id prefix, or exact title)." }
                }
            }),
        },
        ToolDef {
            name: READ_TERMINAL,
            description: "What a terminal last showed on screen, as plain text (terminal control sequences resolved; the newest `lines`, default 120, at most 2000), plus its `seq`, whether older output was left out (`truncated`), `busy`/`exited`, and `exitCode` once its shell has ended. `id` comes from list_terminals; pass the same `device` it reported. The output is a snapshot — the terminal keeps running; ask again for newer lines. Read-only: it types nothing and runs nothing (use run_command to run something). Only a chat with full access may use this.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "The terminal's id, from list_terminals." },
                    "device": device_schema(),
                    "lines": { "type": "integer", "minimum": 1, "maximum": 2000, "default": 120 }
                },
                "required": ["id"]
            }),
        },
    ]
}

#[derive(Deserialize)]
struct ListArgs {
    device: Option<String>,
    chat: Option<String>,
}

#[derive(Deserialize)]
struct ReadArgs {
    id: String,
    device: Option<String>,
    lines: Option<u32>,
}

fn parse<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, String> {
    let args = if args.is_null() { json!({}) } else { args };
    serde_json::from_value(args).map_err(|e| format!("invalid arguments: {e}"))
}

/// An engine error in words to act on.
fn said(error: RpcError) -> anyhow::Error {
    match error {
        RpcError::UnknownMethod(_) => anyhow::anyhow!(
            "That device's Nia is too old to read terminals: update Nia there and restart it"
        ),
        RpcError::Failed(message) => anyhow::anyhow!(message),
        other => anyhow::anyhow!("{other}"),
    }
}

impl Tools {
    pub(super) async fn terminals(&self, tool: &str, args: Value) -> Result<Value, String> {
        let result = match tool {
            LIST_TERMINALS => self.list_terminals(parse(args)?).await,
            _ => self.read_terminal(parse(args)?).await,
        };
        result.map_err(|e| format!("{e:#}"))
    }

    async fn list_terminals(&self, args: ListArgs) -> anyhow::Result<Value> {
        let (target, named) = self.command_device(args.device.as_deref()).await?;
        let mut params = json!({});
        let chat = args.chat.as_deref().map(str::trim).filter(|chat| !chat.is_empty());
        if let Some(chat) = chat {
            params["chatId"] = json!(self.nia.resolve_chat(chat).await?.id);
        }
        if let Some(target) = &target {
            params["targetDeviceId"] = json!(target);
        }
        let terminals = self
            .nia
            .call_rpc(methods::LIST_TERMINALS, params)
            .await
            .map_err(said)?;
        Ok(json!({ "device": named, "terminals": terminals }))
    }

    async fn read_terminal(&self, args: ReadArgs) -> anyhow::Result<Value> {
        let id = args.id.trim();
        anyhow::ensure!(!id.is_empty(), "terminal id is required");
        let (target, named) = self.command_device(args.device.as_deref()).await?;
        let mut params = json!({ "terminalId": id });
        if let Some(lines) = args.lines {
            params["lines"] = json!(lines.clamp(1, 2000));
        }
        if let Some(target) = &target {
            params["targetDeviceId"] = json!(target);
        }
        let mut log = self
            .nia
            .call_rpc(methods::READ_TERMINAL, params)
            .await
            .map_err(said)?;
        log["device"] = named;
        Ok(log)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::nia::{Origin, Nia};

    struct Engine {
        calls: std::sync::Mutex<Vec<(String, Value)>>,
    }

    #[async_trait::async_trait]
    impl nia_rpc::RpcService for Engine {
        async fn handle(
            &self,
            method: &str,
            params: Value,
        ) -> Result<nia_rpc::RpcReply, RpcError> {
            use futures::StreamExt;
            use nia_rpc::RpcReply;
            self.calls
                .lock()
                .unwrap()
                .push((method.to_owned(), params.clone()));
            Ok(match method {
                methods::LOCAL_DEVICE => RpcReply::Value(json!({ "deviceId": "dev-local" })),
                methods::WATCH_DEVICES => RpcReply::Stream(
                    futures::stream::iter(vec![json!([
                        { "id": "dev-local", "name": "Laptop", "platform": "linux", "lastSeenAt": null },
                        { "id": "dev-remote", "name": "Worker", "platform": "linux", "lastSeenAt": null }
                    ])])
                    .boxed(),
                ),
                methods::LIST_TERMINALS => RpcReply::Value(json!([{
                    "id": "t1", "cwd": "/srv", "shell": "zsh", "cols": 80, "rows": 24,
                    "busy": false, "exited": false, "idleSeconds": 3
                }])),
                methods::READ_TERMINAL => RpcReply::Value(json!({
                    "terminalId": params["terminalId"], "text": "hi\n", "seq": 4,
                    "truncated": false, "busy": true, "exited": false, "lines": params["lines"]
                })),
                other => return Err(RpcError::UnknownMethod(other.into())),
            })
        }
    }

    fn tools(engine: Arc<Engine>, chat: Option<&str>) -> Tools {
        let origin = Origin {
            chat_id: chat.map(str::to_owned),
            ..Default::default()
        };
        Tools::new(Arc::new(Nia::with_client(nia_rpc::memory_client(engine), origin)))
    }

    #[tokio::test]
    async fn terminals_are_listed_and_read_on_the_device_they_live_on() {
        let engine = Arc::new(Engine { calls: Default::default() });
        let tools = tools(engine.clone(), Some("chat-1"));

        let listed = tools
            .call(LIST_TERMINALS, json!({ "device": "Worker" }))
            .await
            .unwrap();
        assert_eq!(
            listed["device"],
            json!({ "id": "dev-remote", "name": "Worker", "local": false })
        );
        assert_eq!(listed["terminals"][0]["id"], "t1");
        let (method, params) = engine.calls.lock().unwrap().last().cloned().unwrap();
        assert_eq!(method, methods::LIST_TERMINALS);
        assert_eq!(params["targetDeviceId"], "dev-remote");
        assert!(params.get("chatId").is_none(), "no chat filter asked");

        let read = tools
            .call(READ_TERMINAL, json!({ "id": "t1", "lines": 0 }))
            .await
            .unwrap();
        assert_eq!(read["text"], "hi\n");
        assert_eq!(read["device"]["local"], true);
        let (method, params) = engine.calls.lock().unwrap().last().cloned().unwrap();
        assert_eq!(method, methods::READ_TERMINAL);
        assert_eq!(params, json!({ "terminalId": "t1", "lines": 1 }));

        assert!(
            tools
                .call(READ_TERMINAL, json!({ "id": " " }))
                .await
                .unwrap_err()
                .contains("terminal id is required")
        );
    }

    /// The tool reads, and only that: nothing it offers opens, writes or
    /// closes a terminal.
    #[test]
    fn the_catalog_offers_reading_only() {
        let names: Vec<&str> = catalog().iter().map(|tool| tool.name).collect();
        assert_eq!(names, NAMES);
        for tool in catalog() {
            for verb in ["open", "write", "close", "run", "execute", "send"] {
                assert!(
                    !tool.name.contains(verb),
                    "{}: a terminal tool that {verb}s",
                    tool.name
                );
            }
        }
    }
}
