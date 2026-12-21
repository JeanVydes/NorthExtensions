//! Native request projection.
//!
//! The selected agent's instructions are applied once per request as a native
//! system message. They are never appended to the persistent conversation and
//! never accumulate across iterations.

use crate::limits::LoopLimits;
use norte_core::{Message, ModelRequest};
use north_agents::ResolvedAgent;
use north_conversations::MessageEvidence;
use north_inference_api::{InferenceRequest, MessageProof};

/// Builds one native inference request from the resolved agent and the
/// committed-plus-current history.
pub(crate) fn inference_request(
    resolved: &ResolvedAgent,
    history: &[Message],
    evidence: &[MessageEvidence],
    limits: &LoopLimits,
) -> InferenceRequest {
    let definition = resolved.definition();
    let binding = resolved.binding();
    let mut messages = Vec::with_capacity(history.len().saturating_add(1));
    messages.push(Message::system(definition.instructions.as_str()));
    messages.extend(history.iter().cloned());
    let mut request = ModelRequest::new(binding.model.clone(), messages);
    request.params = definition.generation.clone();
    request.reasoning = definition.reasoning;
    request.tools = resolved.tools().registry().specs();
    request.limits = limits.stream_limits();
    let continuity = evidence
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            entry.continuity.clone().map(|proof| MessageProof {
                index: index.saturating_add(1),
                proof,
            })
        })
        .collect();
    InferenceRequest {
        continuity,
        binding: binding.alias.clone(),
        request,
    }
}
