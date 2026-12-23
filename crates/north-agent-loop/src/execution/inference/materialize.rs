//! Complete and interrupted native assistant message materialization.

use crate::LoopError;
use norte_core::{
    Accumulated, FinishReason, GenerationId, Message, MessageOrigin, MessageStatus, Part, Role,
};
use north_agents::ResolvedAgent;

/// Materializes the settled native assistant message without another inference.
pub(crate) fn materialize(
    accumulated: Accumulated,
    resolved: &ResolvedAgent,
    request_digest: Option<norte_core::Digest>,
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
    let mut origin = MessageOrigin::new(
        resolved.binding().model.clone(),
        GenerationId::new(),
        finish,
        accumulated.usage,
        status,
    );
    if let Some(digest) = request_digest {
        origin = origin.with_digest(digest);
    }
    Ok(Message::new(Role::Assistant, accumulated.parts).with_origin(origin))
}

/// Materializes recoverable partial content from a cancelled or terminally
/// failed stream with explicit `MessageStatus::Interrupted` and the real
/// termination reason, stripping continuity and unexecutable tool calls.
pub(in crate::execution) fn materialize_partial(
    mut accumulated: Accumulated,
    resolved: &ResolvedAgent,
    finish: FinishReason,
) -> Message {
    accumulated.parts.retain_mut(|part| match part {
        Part::Text(text) => {
            text.continuity = None;
            !text.text.is_empty()
        }
        Part::Reasoning(reasoning) => {
            reasoning.continuity = None;
            !reasoning.text.is_empty()
        }
        Part::Media(_) => true,
        _ => false,
    });
    let origin = MessageOrigin::new(
        resolved.binding().model.clone(),
        GenerationId::new(),
        finish,
        accumulated.usage,
        MessageStatus::Interrupted,
    );
    Message::new(Role::Assistant, accumulated.parts).with_origin(origin)
}
