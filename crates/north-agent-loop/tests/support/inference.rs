//! Scripted supervised inference fixture supporting both blocking `infer` and
//! live streaming `infer_stream` with partial usage recovery.
#![expect(
    clippy::disallowed_types,
    reason = "native SDK tool arguments are dynamic JSON by contract"
)]

use super::R;
use super::inference_stream::build_stream;
use norte_core::{
    Accumulated, FinishReason, GenerationParams, Message, ModelRef, Part, ReasoningRequest,
    StreamEvent, ToolSpec, Usage,
};
use north_inference_api::{
    InferenceError, InferenceRequest, InferenceResult, InferenceService, InferenceStream,
};
use north_runtime::ExecutionId;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

/// Controls an inference future without relying on wall-clock delays.
#[derive(Default)]
pub struct Gate {
    pub started: Notify,
    pub finished: Notify,
    pub release: Notify,
}

pub(super) struct ObserveDrop(pub(super) Arc<Gate>);

impl Drop for ObserveDrop {
    fn drop(&mut self) {
        self.0.finished.notify_one();
    }
}

/// One scripted provider settlement.
pub enum Response {
    Text(String),
    TextWithUsage(String, Usage),
    EvidenceFailure(Vec<Part>),
    Calls(Vec<Call>),
    Finish(FinishReason),
    Parts(Vec<Part>),
    Native(Vec<Part>, FinishReason),
    Admission(Arc<Gate>, Arc<Gate>),
    Gate(Arc<Gate>),
    GateWithUsage {
        gate: Arc<Gate>,
        partial_usage: Usage,
        text: String,
    },
    NoFinish,
    Delay(std::time::Duration, String),
    Error(InferenceError),
    ErrorWithUsage(InferenceError, Usage),
    ErrorWithPartial(InferenceError, Accumulated),
    StreamEvents {
        events: Vec<StreamEvent>,
        result: Accumulated,
        gap: bool,
    },
}

/// One requested tool call.
pub struct Call {
    pub name: String,
    pub arguments: serde_json::Value,
}

/// Owned projection of one received request.
#[derive(Clone)]
pub struct Recorded {
    pub binding: north_selection::BindingAlias,
    pub model: ModelRef,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub params: GenerationParams,
    pub reasoning: ReasoningRequest,
    pub limits: norte_core::StreamLimits,
    pub cache_boundaries: Vec<u32>,
    pub cache_key: Option<norte_core::CacheKey>,
    pub continuity: Vec<north_inference_api::MessageProof>,
}

/// Scripted inference service.
pub struct Scripted {
    responses: Mutex<VecDeque<Response>>,
    requests: Mutex<Vec<Recorded>>,
    executions: AtomicU64,
    continuity_limits: north_inference_api::ContinuityLimits,
}

impl Scripted {
    #[must_use]
    pub fn new(responses: Vec<Response>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
            executions: AtomicU64::new(0),
            continuity_limits: north_inference_api::ContinuityLimits::DEFAULT,
        }
    }

    #[must_use]
    pub fn with_continuity_limits(mut self, limits: north_inference_api::ContinuityLimits) -> Self {
        self.continuity_limits = limits;
        self
    }

    pub fn requests(&self) -> R<Vec<Recorded>> {
        Ok(self
            .requests
            .lock()
            .map_err(|_| "inference record poisoned")?
            .clone())
    }

    fn record_request(&self, request: &InferenceRequest) -> Result<ExecutionId, InferenceError> {
        let mut requests = self
            .requests
            .lock()
            .map_err(|_| InferenceError::execution(std::io::Error::other("scripted inference")))?;
        requests.push(Recorded {
            binding: request.binding.clone(),
            model: request.request.model.clone(),
            messages: request.request.messages.clone(),
            tools: request.request.tools.clone(),
            params: request.request.params.clone(),
            reasoning: request.request.reasoning,
            limits: request.request.limits,
            cache_boundaries: request.request.cache_boundaries.clone(),
            cache_key: request.request.cache_key.clone(),
            continuity: request.continuity.clone(),
        });
        let ordinal = self.executions.fetch_add(1, Ordering::Relaxed);
        ExecutionId::new(format!("test-inference-{ordinal}"))
            .map_err(|_| InferenceError::execution(std::io::Error::other("scripted inference")))
    }

    fn next(&self) -> Result<Response, InferenceError> {
        self.responses
            .lock()
            .map_err(|_| InferenceError::execution(std::io::Error::other("scripted inference")))?
            .pop_front()
            .ok_or(InferenceError::execution(std::io::Error::other(
                "scripted inference",
            )))
    }
}

#[async_trait::async_trait]
impl InferenceService for Scripted {
    async fn infer(&self, request: InferenceRequest) -> Result<InferenceResult, InferenceError> {
        let mut stream = self.infer_stream(request).await?;
        while stream.next_event().await.is_some() {}
        stream.finish().await.map_err(|failed| failed.error)
    }

    async fn infer_stream(
        &self,
        request: InferenceRequest,
    ) -> Result<InferenceStream, InferenceError> {
        let execution = self.record_request(&request)?;
        let response = self.next()?;
        if let Response::Admission(admission, provider) = response {
            let stream = build_stream(execution, Response::Gate(provider))?;
            admission.started.notify_one();
            admission.release.notified().await;
            admission.finished.notify_one();
            return Ok(stream);
        }
        build_stream(execution, response)
    }

    fn continuity_limits(&self) -> north_inference_api::ContinuityLimits {
        self.continuity_limits
    }
}
