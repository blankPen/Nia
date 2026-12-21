//! Engine-side Channel adapter boundary.

use std::sync::Arc;

use async_trait::async_trait;
use nia_bot::{ChannelBinding, ChannelCapabilities, InboundEvent, OutboundMessage};

#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    #[error("channel is not registered: {0}")]
    NotRegistered(String),
    #[error("channel operation failed: {0}")]
    Failed(String),
}

#[async_trait]
pub trait ChannelAdapter: Send + Sync {
    fn kind(&self) -> nia_bot::ChannelKind;
    fn capabilities(&self) -> ChannelCapabilities;
    async fn start(&self, binding: ChannelBinding) -> Result<(), ChannelError>;
    async fn probe(&self) -> Result<(), ChannelError>;
    async fn send(&self, message: OutboundMessage) -> Result<(), ChannelError>;
    async fn stop(&self, binding_id: &str) -> Result<(), ChannelError>;
}

#[derive(Clone, Default)]
pub struct ChannelHost {
    adapters: Arc<Vec<Arc<dyn ChannelAdapter>>>,
}

impl ChannelHost {
    pub fn new(adapters: Vec<Arc<dyn ChannelAdapter>>) -> Self {
        Self { adapters: Arc::new(adapters) }
    }

    pub fn adapter(&self, kind: nia_bot::ChannelKind) -> Option<Arc<dyn ChannelAdapter>> {
        self.adapters.iter().find(|adapter| adapter.kind() == kind).cloned()
    }

    pub async fn deliver(&self, message: OutboundMessage) -> Result<(), ChannelError> {
        let binding = message.binding_id.clone();
        let adapter = self.adapter(message.channel)
            .ok_or(ChannelError::NotRegistered(binding))?;
        adapter.send(message).await
    }

    pub async fn start_binding(&self, binding: ChannelBinding) -> Result<(), ChannelError> {
        let adapter = self.adapter(binding.channel)
            .ok_or_else(|| ChannelError::NotRegistered(binding.id.clone()))?;
        adapter.start(binding).await
    }

    pub async fn probe(&self, kind: nia_bot::ChannelKind) -> Result<(), ChannelError> {
        let adapter = self.adapter(kind).ok_or_else(|| ChannelError::NotRegistered(kind.as_str().into()))?;
        adapter.probe().await
    }

    pub async fn stop_binding(&self, binding: &ChannelBinding) -> Result<(), ChannelError> {
        let adapter = self.adapter(binding.channel)
            .ok_or_else(|| ChannelError::NotRegistered(binding.id.clone()))?;
        adapter.stop(&binding.id).await
    }
}

/// Construct the adapters configured for this engine. The Feishu adapter is
/// registered even when environment credentials are absent because bindings
/// can provide their own app credentials from the local Bot ledger.
pub fn from_env() -> ChannelHost {
    let config = super::feishu::FeishuConfig::from_env().unwrap_or_else(|| super::feishu::FeishuConfig {
        app_id: String::new(),
        app_secret: String::new(),
        api_base: std::env::var("NIA_FEISHU_API_BASE").unwrap_or_else(|_| "https://open.feishu.cn".into()),
    });
    let adapters = vec![Arc::new(super::feishu::FeishuAdapter::new(config)) as Arc<dyn ChannelAdapter>];
    ChannelHost::new(adapters)
}

/// Consume an inbound event only after the ledger claims its id. The caller
/// supplies the actual Bot planning callback, keeping platform code out of
/// ticket creation.
pub fn claim_event(store: &nia_bot::BotStore, event: &InboundEvent) -> nia_bot::store::Result<bool> {
    store.claim_inbound_event(event)
}
