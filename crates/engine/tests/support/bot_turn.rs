//! Hold a real home-chat turn open while the test acts as its MCP client.
//! The normal mock still runs the opening, worker, and report turns.
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::{StreamExt, stream::BoxStream};
use nia_engine::EngineCore;
use nia_harness::{Harness, HarnessError, RunControls};
use nia_proto::{
    AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SteeringMode,
};
use tokio::sync::{mpsc, oneshot};

struct HomeHarness {
    original: Arc<dyn Harness>,
    prompts: mpsc::UnboundedSender<(String, oneshot::Sender<()>)>,
}

#[async_trait]
impl Harness for HomeHarness {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "Home"
    }
    fn supports_steering(&self) -> bool {
        true
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::StepBoundary
    }
    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[ReasoningLevel::Medium]
    }
    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(vec![])
    }

    async fn run(
        &self,
        request: RunRequest,
        controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        if !request
            .prompt
            .contains("<bot_board trust=\"data-only\" source=\"user\">")
        {
            return self.original.run(request, controls).await;
        }
        let (finish, stop) = oneshot::channel();
        self.prompts.send((request.prompt, finish)).unwrap();
        let prompts = self.prompts.clone();
        Ok(futures::stream::unfold(Some((controls.steering, stop)), move |state| {
            let prompts = prompts.clone();
            async move {
                let (mut steering, mut stop) = state?;
                tokio::select! {
                    Some(message) = steering.recv() => {
                        let (finish, next) = oneshot::channel();
                        prompts.send((message.prompt, finish)).unwrap();
                        Some((Ok(AgentEvent::Steered {
                            assistant_message_id: None,
                            next_assistant_message_id: Some(uuid::Uuid::new_v4().to_string()),
                        }), Some((steering, next))))
                    }
                    _ = &mut stop => Some((Ok(AgentEvent::Done {
                        status: DoneStatus::Completed, result: None, error: None, session_id: None,
                    }), None)),
                }
            }
        }).boxed())
    }
}

pub struct HomeTurn {
    pub wire: String,
    _finish: oneshot::Sender<()>,
    prompts: mpsc::UnboundedReceiver<(String, oneshot::Sender<()>)>,
}

impl HomeTurn {
    #[allow(dead_code)]
    pub async fn next_wire(&mut self) -> &str {
        let (wire, finish) = tokio::time::timeout(Duration::from_secs(5), self.prompts.recv())
            .await
            .expect("the steer reached the live harness")
            .unwrap();
        self._finish = finish;
        self.wire = wire;
        &self.wire
    }
}

pub async fn user_turn(core: &EngineCore, home: &str, words: &str) -> HomeTurn {
    let (prompts, mut rx) = mpsc::unbounded_channel();
    core.registry.register(Arc::new(HomeHarness {
        original: core.registry.resolve(HarnessId::Mock).unwrap(),
        prompts,
    }));
    // The assembly installs the native front desk factory for every Bot home
    // chat; these tests drive the harness path, so fall back to the registered
    // mock harness instead of the in-process model loop.
    core.sessions
        .set_native_frontdesk_factory(Arc::new(|_, _, _, _| None));
    core.doc_host
        .queue_message_with_behavior(home, words, vec![], true)
        .unwrap();
    let (wire, finish) = tokio::time::timeout(Duration::from_secs(15), rx.recv())
        .await
        .expect("the user turn reached the harness")
        .unwrap();
    assert!(wire.starts_with(words), "{wire}");
    assert_eq!(wire.matches("<bot_board ").count(), 1);
    HomeTurn {
        wire,
        _finish: finish,
        prompts: rx,
    }
}
