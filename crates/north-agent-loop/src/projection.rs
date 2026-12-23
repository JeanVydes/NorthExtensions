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
use norte_core::{CacheKey, CacheMechanism, Digest, Feature, Message, ModelRequest, Role};
use north_agents::ResolvedAgent;
use north_conversations::{ConversationId, MessageEvidence};
use north_inference_api::{InferenceRequest, MessageProof};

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

    let mut messages = Vec::with_capacity(history.len().saturating_add(1));
    let mut continuity = Vec::new();
    messages.push(Message::system(definition.instructions.as_str()));

    let mut critical_prefix_len = 1_usize;
    let mut saw_ephemeral = false;
    for (idx, message) in history.iter().enumerate() {
        let target_index = messages.len();
        messages.push(message.clone());
        if !saw_ephemeral {
            if message.is_ephemeral()
                && !matches!(message.role, Role::System | Role::Developer)
                && !message.has_tool_calls()
                && message.tool_results().is_empty()
            {
                saw_ephemeral = true;
            } else {
                critical_prefix_len = critical_prefix_len.saturating_add(1);
            }
        }
        if let Some(proof) = evidence
            .get(idx)
            .and_then(|entry| entry.continuity.as_ref())
        {
            continuity.push(MessageProof {
                index: target_index,
                proof: proof.clone(),
            });
        }
    }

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
