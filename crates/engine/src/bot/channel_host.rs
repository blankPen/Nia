//! Engine-side Channel adapter boundary.

use std::sync::Arc;

use async_trait::async_trait;
use nia_bot::{ChannelBinding, ChannelCapabilities, OutboundMessage};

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

    pub async fn stop_binding(&self, binding: &ChannelBinding) -> Result<(), ChannelError> {
        let adapter = self.adapter(binding.channel)
            .ok_or_else(|| ChannelError::NotRegistered(binding.id.clone()))?;
        adapter.stop(&binding.id).await
    }
}

/// Construct the adapters configured for this engine.
pub fn from_env() -> ChannelHost {
    let adapters = vec![Arc::new(super::feishu::FeishuAdapter) as Arc<dyn ChannelAdapter>];
    ChannelHost::new(adapters)
}
