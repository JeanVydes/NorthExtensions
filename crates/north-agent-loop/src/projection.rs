//! Native request projection with deterministic prefix caching.
//!
//! The selected agent's instructions are applied once per request as a native
//! system message. They are never appended to the persistent conversation and
//! never accumulate across iterations.
//!
//! - Committed message chronology is always preserved verbatim: marking a
//!   message `CacheClass::Ephemeral` never reorders history or changes
//!   conversational semantics (C9-A05).
//! - `cache_boundaries` are computed deterministically over the leading
//!   non-ephemeral prefix only when the binding authorizes
//!   `CacheMechanism::Explicit`, honoring `max_cache_breakpoints`.
//! - `cache_key` is derived deterministically from `ConversationId` only when
//!   the binding declares `Feature::PromptCacheKey`.

use crate::limits::LoopLimits;
use norte_core::{
    CacheKey, CacheMechanism, Digest, Feature, Message, ModelRequest, Part, ReasoningRequest,
    ReasoningVisibility, Role,
};
use north_agents::ResolvedAgent;
use north_conversations::{ConversationId, MessageEvidence};
use north_inference_api::{BindingDescriptor, InferenceRequest, MessageProof};

/// Projects one historical message for `target_binding` and `target_reasoning`
/// without mutating canonical stored history.
///
/// Returns `(projected_message, include_continuity_proof)`.
///
/// Fail-closed policy:
/// - Continuity detection is recursive over `Part::ToolResult` via
///   `Part::has_continuity`. If the message carries any continuity token
///   (top-level or nested), it is kept verbatim with its `MessageProof` only
///   when `same_model && has_evidence_proof && reasoning_enabled`. Otherwise
///   continuity is stripped recursively, every `Part::Reasoning` (top-level or
///   nested) is dropped, and the proof is omitted.
/// - Without continuity, `Part::Reasoning` (top-level or nested) is kept only
///   when `same_model && reasoning_enabled && visibility == ReasoningVisibility::Full`;
///   an attached `MessageProof` is forwarded only when projection leaves the
///   message completely unchanged (`projected == *message`).
fn strip_part_reasoning(part: Part, keep_full_reasoning: bool) -> Option<Part> {
    match part {
        Part::Reasoning(r) => (keep_full_reasoning && r.visibility == ReasoningVisibility::Full)
            .then_some(Part::Reasoning(r)),
        Part::ToolResult(mut res) => {
            res.parts = res
                .parts
                .into_iter()
                .filter_map(|nested| strip_part_reasoning(nested, keep_full_reasoning))
                .collect();
            Some(Part::ToolResult(res))
        }
        other => Some(other),
    }
}

pub(crate) fn project_message_for_target(
    message: &Message,
    has_evidence_proof: bool,
    target_binding: &BindingDescriptor,
    target_reasoning: ReasoningRequest,
) -> (Message, bool) {
    let same_model = message
        .origin
        .as_ref()
        .is_some_and(|origin| origin.model == target_binding.model);
    let reasoning_enabled = target_binding.capabilities.reasoning().supported()
        && target_reasoning != ReasoningRequest::Disabled;
    let has_continuity = message.parts.iter().any(Part::has_continuity);
    if has_continuity {
        if same_model && has_evidence_proof && reasoning_enabled {
            return (message.clone(), true);
        }
        let mut projected = message.clone();
        projected.parts = projected
            .parts
            .into_iter()
            .filter_map(|part| strip_part_reasoning(part.without_continuity(), false))
            .collect();
        return (projected, false);
    }
    let mut projected = message.clone();
    projected.parts = projected
        .parts
        .into_iter()
        .filter_map(|part| strip_part_reasoning(part, same_model && reasoning_enabled))
        .collect();
    let unchanged = projected == *message;
    (projected, has_evidence_proof && unchanged)
}

/// Projects `history` and `evidence` into native messages after the leading
/// system message (starting at index `1`), returning `(messages, continuity,
/// critical_prefix_len)`.
pub(crate) fn project_history(
    history: &[Message],
    evidence: &[MessageEvidence],
    binding: &BindingDescriptor,
    reasoning: ReasoningRequest,
    system_message: Message,
) -> (Vec<Message>, Vec<MessageProof>, usize) {
    let mut messages = Vec::with_capacity(history.len().saturating_add(1));
    let mut continuity = Vec::new();
    messages.push(system_message);
    let mut critical_prefix_len = 1_usize;
    let mut saw_ephemeral = false;
    for (idx, message) in history.iter().enumerate() {
        let proof = evidence
            .get(idx)
            .and_then(|entry| entry.continuity.as_ref());
        let (projected, include_proof) =
            project_message_for_target(message, proof.is_some(), binding, reasoning);
        if projected.parts.is_empty() {
            continue;
        }
        let target_index = messages.len();
        let is_ephemeral = projected.is_ephemeral();
        let role = projected.role;
        let has_calls = projected.has_tool_calls();
        let no_results = projected.tool_results().is_empty();
        messages.push(projected);
        if !saw_ephemeral {
            if is_ephemeral
                && !matches!(role, Role::System | Role::Developer)
                && !has_calls
                && no_results
            {
                saw_ephemeral = true;
            } else {
                critical_prefix_len = critical_prefix_len.saturating_add(1);
            }
        }
        if include_proof && let Some(proof) = proof {
            continuity.push(MessageProof {
                index: target_index,
                proof: proof.clone(),
            });
        }
    }
    (messages, continuity, critical_prefix_len)
}

/// Builds one native inference request from the conversation identity, resolved
/// agent, and committed-plus-current history while preserving exact chronology.
pub(crate) fn inference_request(
    conversation: ConversationId,
    resolved: &ResolvedAgent,
    history: &[Message],
    evidence: &[MessageEvidence],
    limits: &LoopLimits,
) -> InferenceRequest {
    let definition = resolved.definition();
    let binding = resolved.binding();
    let capabilities = &binding.capabilities;
    let (messages, continuity, critical_prefix_len) = project_history(
        history,
        evidence,
        binding,
        definition.reasoning,
        Message::system(definition.instructions.as_str()),
    );

    let mut request = ModelRequest::new(binding.model.clone(), messages);
    request.params = definition.generation.clone();
    request.reasoning = definition.reasoning;
    request.tools = resolved.tools().registry().specs();
    request.limits = limits.stream_limits();

    if capabilities
        .cache_mechanisms()
        .contains(&CacheMechanism::Explicit)
    {
        request.cache_boundaries = compute_cache_boundaries(
            &request.messages,
            critical_prefix_len,
            capabilities.max_cache_breakpoints(),
        );
    }

    if capabilities.features().contains(&Feature::PromptCacheKey)
        && let Ok(key) = CacheKey::new(format!("north:conv:{conversation}"))
    {
        request.cache_key = Some(key);
    }

    InferenceRequest {
        continuity,
        binding: binding.alias.clone(),
        request,
    }
}

/// Computes deterministic exclusive end indices over the stable non-ephemeral
/// leading prefix `[0..critical_len]`, placing at most `max_breakpoints`
/// (default 2, capped at 4) markers at the leading instruction boundary and end
/// of the leading non-ephemeral prefix.
fn compute_cache_boundaries(
    messages: &[Message],
    critical_len: usize,
    max_breakpoints: Option<u8>,
) -> Vec<u32> {
    let critical = messages.get(..critical_len).unwrap_or(messages);
    let Ok(end) = u32::try_from(critical.len()) else {
        return Vec::new();
    };
    if end == 0 {
        return Vec::new();
    }
    let cap = usize::from(max_breakpoints.unwrap_or(2)).clamp(1, 4);
    let leading = critical
        .iter()
        .take_while(|msg| matches!(msg.role, Role::System | Role::Developer))
        .count();
    let mut boundaries = Vec::with_capacity(2);
    if cap >= 2
        && let Ok(prefix_end) = u32::try_from(leading)
        && prefix_end > 0
        && prefix_end < end
    {
        boundaries.push(prefix_end);
    }
    boundaries.push(end);
    boundaries
}

/// Prompt-free SHA-256 digest of the turn-invariant request envelope
/// (binding alias, model, generation params, reasoning config, tools, cache
/// key, explicit-cache enablement, and leading instructions). Used both for
/// observability and to invalidate stale observed `Usage` when any envelope
/// factor changes (C9-A06).
pub(crate) fn stable_prefix_digest(req: &InferenceRequest) -> Option<Digest> {
    let leading = req
        .request
        .messages
        .iter()
        .take_while(|msg| matches!(msg.role, Role::System | Role::Developer))
        .count();
    let envelope = (
        &req.binding,
        &req.request.model,
        &req.request.params,
        req.request.reasoning,
        &req.request.tools,
        &req.request.cache_key,
        !req.request.cache_boundaries.is_empty(),
        req.request.messages.get(..leading).unwrap_or(&[]),
    );
    serde_json::to_vec(&envelope)
        .ok()
        .map(|bytes| Digest::of(&bytes))
}

#[cfg(test)]
#[path = "projection_tests.rs"]
mod tests;
