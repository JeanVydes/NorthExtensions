//! Supervised inference and complete native assistant materialization.

use super::tool_authority;
use crate::LoopError;
use crate::service::{LoopService, RunContext};
use norte_core::{
    Accumulated, FinishReason, GenerationId, Message, MessageOrigin, MessageStatus, Role,
};
use north_agents::ResolvedAgent;
use north_inference_api::{InferenceError, InferenceRequest, InferenceResult};
use north_tools::ToolSnapshot;

/// Runs one supervised inference, mapping cancellation to its actual cause.
pub(super) async fn infer(
    service: &LoopService,
    request: InferenceRequest,
    context: &RunContext,
    authority: &ToolSnapshot,
    messages: &[Message],
    evidence: &[north_conversations::MessageEvidence],
) -> Result<InferenceResult, LoopError> {
    context.check()?;
    tool_authority::authorize(messages, evidence, authority)?;
    let settled = tokio::select! {
        biased;
        () = context.cancellation.cancelled() => return Err(context.stopped()),
        settled = service.inner.services.inference.infer(request) => settled,
    };
    match settled {
        Ok(result) => Ok(result),
        Err(InferenceError::Cancelled) => Err(context.stopped()),
        Err(error) => Err(LoopError::Inference(error)),
    }
}

/// Materializes the settled native assistant message without another
/// inference.
pub(crate) fn materialize(
    accumulated: Accumulated,
    resolved: &ResolvedAgent,
) -> Result<Message, LoopError> {
    let finish = accumulated
        .finish_reason
        .ok_or(LoopError::InvalidModelResponse)?;
    let status = match finish {
        FinishReason::Length => MessageStatus::Truncated,
        FinishReason::Cancelled => MessageStatus::Interrupted,
        FinishReason::Stop
        | FinishReason::ToolCalls
        | FinishReason::ContentFilter
        | FinishReason::Refusal
        | FinishReason::Other(_) => MessageStatus::Complete,
        _ => return Err(LoopError::InvalidModelResponse),
    };
    let origin = MessageOrigin::new(
        resolved.binding().model.clone(),
        GenerationId::new(),
        finish,
        accumulated.usage,
        status,
    );
    Ok(Message::new(Role::Assistant, accumulated.parts).with_origin(origin))
}
