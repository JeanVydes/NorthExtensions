//! Fake `InferenceService` helper for `north-compaction` tests.
#![allow(
    dead_code,
    missing_docs,
    reason = "shared test harness across integration test binaries"
)]

use norte_core::{Accumulated, FinishReason, Usage};
use north_inference_api::{
    InferenceError, InferenceRequest, InferenceResult, InferenceService, InferenceStream,
};
use north_runtime::ExecutionId;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

#[must_use]
pub fn usage(input_tokens: Option<u64>, output_tokens: Option<u64>) -> Usage {
    let mut u = Usage::default();
    u.input_tokens = input_tokens;
    u.output_tokens = output_tokens;
    u
}

pub enum FakeReply {
    Summary(String, Usage),
    Fail(String),
}

pub struct FakeInference {
    pub calls: AtomicUsize,
    pub gate: Option<Arc<Notify>>,
    pub entered: Arc<Notify>,
    pub replies: Mutex<Vec<FakeReply>>,
}

impl FakeInference {
    #[must_use]
    pub fn summary(text: &str, input_tokens: u64, output_tokens: u64) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            gate: None,
            entered: Arc::new(Notify::new()),
            replies: Mutex::new(vec![FakeReply::Summary(
                text.to_owned(),
                usage(Some(input_tokens), Some(output_tokens)),
            )]),
        })
    }

    pub fn gated(text: &str, gate: Arc<Notify>) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            gate: Some(gate),
            entered: Arc::new(Notify::new()),
            replies: Mutex::new(vec![FakeReply::Summary(
                text.to_owned(),
                usage(Some(120), Some(30)),
            )]),
        })
    }

    #[must_use]
    pub fn failing(reason: &str) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            gate: None,
            entered: Arc::new(Notify::new()),
            replies: Mutex::new(vec![FakeReply::Fail(reason.to_owned())]),
        })
    }
}

#[async_trait::async_trait]
impl InferenceService for FakeInference {
    async fn infer(&self, _request: InferenceRequest) -> Result<InferenceResult, InferenceError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.entered.notify_waiters();
        if let Some(gate) = &self.gate {
            gate.notified().await;
        }
        let reply = {
            let mut q = self.replies.lock().map_err(|_| InferenceError::NotReady)?;
            if q.len() > 1 {
                q.remove(0)
            } else {
                match q.first() {
                    Some(FakeReply::Summary(t, u)) => FakeReply::Summary(t.clone(), u.clone()),
                    Some(FakeReply::Fail(e)) => FakeReply::Fail(e.clone()),
                    None => FakeReply::Summary("concise summary".into(), Usage::default()),
                }
            }
        };
        match reply {
            FakeReply::Summary(text, u) => Ok(InferenceResult {
                execution: ExecutionId::new("exec-compact")
                    .map_err(|_| InferenceError::NotReady)?,
                accumulated: Accumulated {
                    parts: vec![norte_core::Part::text(text)],
                    finish_reason: Some(FinishReason::Stop),
                    usage: u,
                },
                continuity: Ok(None),
            }),
            FakeReply::Fail(_) => Err(InferenceError::NotReady),
        }
    }

    async fn infer_stream(
        &self,
        _request: InferenceRequest,
    ) -> Result<InferenceStream, InferenceError> {
        Err(InferenceError::Cancelled)
    }
}
