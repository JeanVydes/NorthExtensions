//! Scripted supervised inference fixture.
//!
//! Every request is recorded as an owned projection and each call consumes
//! exactly one scripted response. Exhaustion is an explicit failure, never an
//! invented answer.
#![expect(
    clippy::disallowed_types,
    reason = "native SDK tool arguments are dynamic JSON by contract"
)]

use super::R;
use norte_core::{
    Accumulated, FinishReason, GenerationParams, Message, ModelRef, Part, ReasoningRequest,
    ToolCallPart, ToolSpec, Usage,
};
use north_inference_api::{InferenceError, InferenceRequest, InferenceService};
use north_runtime::ExecutionId;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::Notify;

/// Controls an inference future without relying on wall-clock delays.
#[derive(Default)]
pub struct Gate {
    /// The provider entered inference.
    pub started: Notify,
    /// The provider future was dropped or completed.
    pub finished: Notify,
    /// Allows the provider to complete.
    pub release: Notify,
}

struct ObserveDrop(Arc<Gate>);

impl Drop for ObserveDrop {
    fn drop(&mut self) {
        self.0.finished.notify_one();
    }
}

/// One scripted provider settlement.
pub enum Response {
    /// A completed assistant text.
    Text(String),
    /// A completed native response whose evidence could not be issued.
    EvidenceFailure(Vec<Part>),
    /// An assistant requesting the given tools.
    Calls(Vec<Call>),
    /// A completed assistant with an arbitrary terminal reason.
    Finish(FinishReason),
    /// Raw native parts with a tool-call finish.
    Parts(Vec<Part>),
    /// Native parts with a specified finish reason.
    Native(Vec<Part>, FinishReason),
    /// Wait until the test releases this inference.
    Gate(Arc<Gate>),
    /// A settled response without terminal finish information.
    NoFinish,
    /// A delayed text response.
    Delay(std::time::Duration, String),
    /// A supervised inference failure.
    Error(InferenceError),
}

/// One requested tool call.
pub struct Call {
    /// Model-facing tool name.
    pub name: String,
    /// Native arguments document.
    pub arguments: serde_json::Value,
}

/// Owned projection of one received request.
#[derive(Clone)]
pub struct Recorded {
    /// Binding alias the loop selected.
    pub binding: north_selection::BindingAlias,
    /// Effective model identity.
    pub model: ModelRef,
    /// Complete projected messages.
    pub messages: Vec<Message>,
    /// Tool declarations offered to the model.
    pub tools: Vec<ToolSpec>,
    /// Effective generation parameters.
    pub params: GenerationParams,
    /// Effective reasoning request.
    pub reasoning: ReasoningRequest,
    /// Effective native stream limits.
    pub limits: norte_core::StreamLimits,
}

/// Scripted inference service.
pub struct Scripted {
    responses: Mutex<VecDeque<Response>>,
    requests: Mutex<Vec<Recorded>>,
    executions: AtomicU64,
}

impl Scripted {
    /// A service with exactly the given scripted responses.
    #[must_use]
    pub fn new(responses: Vec<Response>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
            executions: AtomicU64::new(0),
        }
    }

    /// Every request received so far.
    ///
    /// # Errors
    /// Returns a diagnostic when the record is poisoned.
    pub fn requests(&self) -> R<Vec<Recorded>> {
        Ok(self
            .requests
            .lock()
            .map_err(|_| "inference record poisoned")?
            .clone())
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
    async fn infer(
        &self,
        request: InferenceRequest,
    ) -> Result<north_inference_api::InferenceResult, InferenceError> {
        {
            let mut requests = self.requests.lock().map_err(|_| {
                InferenceError::execution(std::io::Error::other("scripted inference"))
            })?;
            requests.push(Recorded {
                binding: request.binding,
                model: request.request.model.clone(),
                messages: request.request.messages.clone(),
                tools: request.request.tools.clone(),
                params: request.request.params.clone(),
                reasoning: request.request.reasoning,
                limits: request.request.limits,
            });
        }
        let response = self.next()?;
        let ordinal = self.executions.fetch_add(1, Ordering::Relaxed);
        let execution = ExecutionId::new(format!("test-inference-{ordinal}"))
            .map_err(|_| InferenceError::execution(std::io::Error::other("scripted inference")))?;
        let mut continuity = Ok(None);
        let accumulated = match response {
            Response::EvidenceFailure(parts) => {
                continuity = Err(north_inference_api::EvidenceError);
                settled(parts, FinishReason::ToolCalls)
            }
            Response::Text(text) => settled(vec![Part::text(text)], FinishReason::Stop),
            Response::Calls(calls) => {
                let mut parts = Vec::with_capacity(calls.len());
                for call in calls {
                    parts.push(Part::ToolCall(ToolCallPart {
                        call_id: norte_core::CallId::new(),
                        name: norte_core::ToolName::new(call.name)
                            .map_err(|_| InferenceError::InvalidRequest)?,
                        arguments: call.arguments,
                        continuity: None,
                    }));
                }
                settled(parts, FinishReason::ToolCalls)
            }
            Response::Finish(reason) => settled(vec![Part::text("settled")], reason),
            Response::Parts(parts) => settled(parts, FinishReason::ToolCalls),
            Response::Native(parts, reason) => settled(parts, reason),
            Response::Gate(gate) => {
                let _observer = ObserveDrop(Arc::clone(&gate));
                gate.started.notify_one();
                gate.release.notified().await;
                settled(vec![Part::text("released")], FinishReason::Stop)
            }
            Response::Delay(delay, text) => {
                tokio::time::sleep(delay).await;
                settled(vec![Part::text(text)], FinishReason::Stop)
            }
            Response::NoFinish => Accumulated {
                parts: vec![Part::text("unfinished")],
                finish_reason: None,
                usage: Usage::default(),
            },
            Response::Error(error) => return Err(error),
        };
        Ok(north_inference_api::InferenceResult {
            execution,
            accumulated,
            continuity,
        })
    }
}

fn settled(parts: Vec<Part>, finish_reason: FinishReason) -> Accumulated {
    Accumulated {
        parts,
        finish_reason: Some(finish_reason),
        usage: Usage::default(),
    }
}
