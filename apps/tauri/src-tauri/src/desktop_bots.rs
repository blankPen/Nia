use crate::engine::Connection;
use nia_proto::{
    bot::{BotSummary, TicketSummary},
    workspace::capabilities,
};
use nia_rpc::methods;
use serde::Serialize;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::watch;

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotSnapshot {
    pub revision: u64,
    pub bots: Option<Vec<BotSummary>>,
    pub tickets: Option<Vec<TicketSummary>>,
    pub error: bool,
}

pub async fn watch(connection: &Connection, snapshots: &watch::Sender<BotSnapshot>) {
    let result = receive(connection, snapshots).await;
    if result.is_err() {
        snapshots.send_modify(|snapshot| {
            *snapshot = BotSnapshot {
                revision: snapshot.revision + 1,
                error: true,
                ..Default::default()
            };
        });
    }
    connection.rpc.closed().await;
}

async fn receive(
    connection: &Connection,
    snapshots: &watch::Sender<BotSnapshot>,
) -> Result<(), ()> {
    if !connection.info.supports(capabilities::BOT_V1) {
        return Err(());
    }
    let (mut bots, mut tickets) = tokio::time::timeout(Duration::from_secs(5), async {
        let rpc = &connection.rpc;
        let bots = rpc
            .subscribe_checked(methods::WATCH_BOTS, json!({}))
            .await?;
        let tickets = rpc
            .subscribe_checked(methods::WATCH_TICKETS, json!({}))
            .await?;
        Ok::<_, nia_rpc::RpcError>((bots, tickets))
    })
    .await
    .map_err(|_| ())?
    .map_err(|_| ())?;

    loop {
        tokio::select! {
            () = connection.rpc.closed() => return Ok(()),
            item = bots.recv() => {
                let rows = decode(item)?;
                snapshots.send_modify(|snapshot| {
                    snapshot.bots = Some(rows);
                    snapshot.revision += 1;
                });
            },
            item = tickets.recv() => {
                let rows = decode(item)?;
                snapshots.send_modify(|snapshot| {
                    snapshot.tickets = Some(rows);
                    snapshot.revision += 1;
                });
            },
        }
    }
}

fn decode<T: serde::de::DeserializeOwned>(value: Option<Value>) -> Result<T, ()> {
    serde_json::from_value(value.ok_or(())?).map_err(|_| ())
}
