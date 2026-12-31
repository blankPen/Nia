//! 模型请求的重试包装：429 / 5xx / 传输错误指数退避重试。

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use crate::model::{ChatModel, ModelError, ModelRequest, ModelStream};

/// 包装任意 [`ChatModel`]，在建立流失败且错误可重试时退避重试。
pub struct RetryingModel {
    inner: Arc<dyn ChatModel>,
    max_attempts: u32,
    backoff: Duration,
}

impl RetryingModel {
    pub fn new(inner: Arc<dyn ChatModel>) -> Self {
        Self {
            inner,
            max_attempts: 3,
            backoff: Duration::from_millis(300),
        }
    }

    pub fn with_backoff(mut self, max_attempts: u32, backoff: Duration) -> Self {
        self.max_attempts = max_attempts.max(1);
        self.backoff = backoff;
        self
    }
}

/// 供应商明确拒绝请求（4xx）不重试；限流、服务端错误和传输错误可重试。
pub fn retryable(error: &ModelError) -> bool {
    match error {
        ModelError::Status { status, .. } => *status == 429 || (500..600).contains(status),
        ModelError::Http(_) => true,
        ModelError::Protocol(_) | ModelError::Config(_) | ModelError::TruncatedToolCall { .. }
        | ModelError::NoReply | ModelError::ResponseTimeout => false,
    }
}

#[async_trait]
impl ChatModel for RetryingModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        let mut attempt = 1;
        loop {
            match self.inner.stream(request.clone()).await {
                Ok(stream) => return Ok(stream),
                Err(error) if attempt < self.max_attempts && retryable(&error) => {
                    tokio::time::sleep(self.backoff * attempt).await;
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn name(&self) -> &str {
        self.inner.name()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering};

    use futures::stream;
    use serde_json::json;

    use super::*;
    use crate::model::{Message, StreamEvent};

    /// 前 `failures` 次返回 `status`，之后返回一段正常回复。
    struct FlakyModel {
        failures: AtomicU32,
        status: u16,
        calls: Mutex<u32>,
    }

    impl FlakyModel {
        fn new(failures: u32, status: u16) -> Self {
            Self {
                failures: AtomicU32::new(failures),
                status,
                calls: Mutex::new(0),
            }
        }
    }

    #[async_trait]
    impl ChatModel for FlakyModel {
        async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
            *self.calls.lock().unwrap() += 1;
            let left = self.failures.load(Ordering::SeqCst);
            if left > 0 {
                self.failures.store(left - 1, Ordering::SeqCst);
                return Err(ModelError::Status {
                    status: self.status,
                    body: "busy".into(),
                });
            }
            Ok(Box::pin(stream::iter(vec![Ok(StreamEvent::TextDelta("好".into()))])))
        }

        fn name(&self) -> &str {
            "flaky"
        }
    }

    fn request() -> ModelRequest {
        ModelRequest::new("系统", vec![Message::user("你好")], vec![])
    }

    #[tokio::test]
    async fn retries_429_then_succeeds() {
        let flaky = Arc::new(FlakyModel::new(1, 429));
        let model = RetryingModel::new(flaky.clone()).with_backoff(3, Duration::from_millis(1));
        let mut stream = model.stream(request()).await.expect("retry succeeds");
        use futures::StreamExt;
        let first = stream.next().await.expect("event").expect("ok");
        assert_eq!(first, StreamEvent::TextDelta("好".into()));
        assert_eq!(*flaky.calls.lock().unwrap(), 2);
    }

    #[tokio::test]
    async fn does_not_retry_bad_request() {
        let flaky = Arc::new(FlakyModel::new(2, 400));
        let model = RetryingModel::new(flaky.clone()).with_backoff(3, Duration::from_millis(1));
        let error = match model.stream(request()).await {
            Ok(_) => panic!("400 must not retry"),
            Err(error) => error,
        };
        assert!(matches!(error, ModelError::Status { status: 400, .. }));
        assert_eq!(*flaky.calls.lock().unwrap(), 1);
    }

    #[test]
    fn context_overflow_is_recognized_across_providers() {
        assert!(crate::model::is_context_overflow(&ModelError::Status {
            status: 400,
            body: json!({"error": {"message": "prompt is too long: 210000 tokens > 200000 maximum"}}).to_string(),
        }));
        assert!(crate::model::is_context_overflow(&ModelError::Status {
            status: 400,
            body: "This model's maximum context length is 128000 tokens".into(),
        }));
        assert!(!crate::model::is_context_overflow(&ModelError::Status {
            status: 400,
            body: "invalid api key".into(),
        }));
    }
}
