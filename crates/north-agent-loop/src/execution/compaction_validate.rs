//! Semantic invariant validation and suffix preservation for context
//! transitions.

use super::RunState;
use super::history::encoded_size;
use crate::LoopError;
use crate::context_manager::{ContextManagerError, ContextTransition};
use norte_core::{Message, Part, Role};
use north_conversations::{ItemId, MessageEvidence, MessageProvenance, NewMessage};
use std::collections::BTreeSet;

/// Validated replacement-plus-suffix segment ready for atomic commit.
pub(super) struct AssembledSegment {
    pub(super) new_messages: Vec<NewMessage>,
    pub(super) messages: Vec<Message>,
    pub(super) evidence: Vec<MessageEvidence>,
    pub(super) item_ids: Vec<ItemId>,
    pub(super) provenances: Vec<MessageProvenance>,
    pub(super) history_bytes: usize,
}

pub(super) fn validate_and_assemble(
    state: &RunState,
    transition: &ContextTransition,
) -> Result<AssembledSegment, (ContextManagerError, LoopError)> {
    let invalid = |msg: &str| {
        (
            ContextManagerError::InvalidResult(msg.to_owned()),
            LoopError::InvalidHistory,
        )
    };
    if transition.expected != state.revision {
        return Err((
            ContextManagerError::CandidateStale,
            LoopError::InvalidHistory,
        ));
    }
    let split = transition.covered_prefix_len;
    if split == 0 || split > state.messages.len() {
        return Err(invalid("covered prefix out of bounds"));
    }
    let Some(prefix) = state.messages.get(..split) else {
        return Err(invalid("prefix slice invalid"));
    };
    let Some(suffix_msgs) = state.messages.get(split..) else {
        return Err(invalid("suffix slice invalid"));
    };
    validate_prefix_closed(prefix).map_err(invalid)?;
    if transition.replacement.is_empty() {
        return Err(invalid("empty replacement for non-empty prefix"));
    }
    let cap = transition
        .replacement
        .len()
        .saturating_add(suffix_msgs.len());
    let mut used_ids = BTreeSet::new();
    let mut out = AssembledSegment {
        new_messages: Vec::with_capacity(cap),
        messages: Vec::with_capacity(cap),
        evidence: Vec::with_capacity(cap),
        item_ids: Vec::with_capacity(cap),
        provenances: Vec::with_capacity(cap),
        history_bytes: 0,
    };

    let mut last_policy_idx: Option<usize> = None;
    for item in &transition.replacement {
        validate_replacement_item(state, split, item, &mut last_policy_idx).map_err(invalid)?;
        if !used_ids.insert(item.id) {
            return Err(invalid("duplicate ItemId in replacement"));
        }
        let size = encoded_size(&item.message)
            .map_err(|error| (ContextManagerError::InvalidResult("encode".into()), error))?;
        out.history_bytes = out.history_bytes.saturating_add(size);
        out.new_messages.push(item.clone());
        out.messages.push(item.message.clone());
        out.evidence.push(item.evidence.clone());
        out.item_ids.push(item.id);
        out.provenances.push(item.provenance.clone());
    }

    for index in split..state.messages.len() {
        let Some(id) = state.item_ids.get(index).copied() else {
            return Err(invalid("missing suffix ItemId"));
        };
        let Some(orig_msg) = state.messages.get(index) else {
            return Err(invalid("missing suffix message"));
        };
        let Some(orig_prov) = state.provenances.get(index) else {
            return Err(invalid("missing suffix provenance"));
        };
        let Some(orig_ev) = state.evidence.get(index) else {
            return Err(invalid("missing suffix evidence"));
        };
        if !used_ids.insert(id) {
            return Err(invalid("duplicate ItemId across replacement and suffix"));
        }
        // Invalidate continuity proofs and opaque tokens (including nested
        // ToolResult parts) on surviving suffix messages because preceding
        // context changed (C9-W16, CACHE-R05).
        let message = orig_msg.clone().without_continuity();
        let evidence = MessageEvidence {
            continuity: None,
            disclosures: orig_ev.disclosures.clone(),
        };
        let size = encoded_size(&message)
            .map_err(|error| (ContextManagerError::InvalidResult("encode".into()), error))?;
        out.history_bytes = out.history_bytes.saturating_add(size);
        out.new_messages.push(NewMessage {
            id,
            message: message.clone(),
            provenance: orig_prov.clone(),
            evidence: evidence.clone(),
        });
        out.messages.push(message);
        out.evidence.push(evidence);
        out.item_ids.push(id);
        out.provenances.push(orig_prov.clone());
    }

    Ok(out)
}

fn validate_prefix_closed(prefix: &[Message]) -> Result<(), &'static str> {
    let mut calls = BTreeSet::new();
    let mut results = BTreeSet::new();
    for message in prefix {
        for part in &message.parts {
            match part {
                Part::ToolCall(call) => {
                    if !calls.insert(call.call_id) {
                        return Err("duplicate tool call in prefix");
                    }
                }
                Part::ToolResult(result)
                    if !calls.contains(&result.call_id) || !results.insert(result.call_id) =>
                {
                    return Err("invalid tool result in prefix");
                }
                _ => {}
            }
        }
    }
    if calls.len() != results.len() {
        return Err("covered prefix splits an open tool call from its result");
    }
    Ok(())
}

fn validate_replacement_item(
    state: &RunState,
    split: usize,
    item: &NewMessage,
    last_policy_idx: &mut Option<usize>,
) -> Result<(), &'static str> {
    if item.evidence.continuity.is_some() || item.evidence.disclosures.iter().next().is_some() {
        return Err("replacement cannot carry continuity or tool disclosures");
    }
    if item.message.has_continuity() {
        return Err("replacement cannot carry continuity tokens");
    }
    if matches!(item.message.role, Role::System | Role::Developer) {
        let matched = (0..split).find(|idx| {
            state.item_ids.get(*idx) == Some(&item.id)
                && state
                    .messages
                    .get(*idx)
                    .is_some_and(|orig| orig.clone().without_continuity() == item.message)
                && state.provenances.get(*idx) == Some(&item.provenance)
        });
        let Some(idx) = matched else {
            return Err("synthetic replacement cannot assume privileged role");
        };
        if last_policy_idx.is_some_and(|prev| idx <= prev) {
            return Err("preserved policy messages must maintain original order");
        }
        *last_policy_idx = Some(idx);
        return Ok(());
    }
    if matches!(item.provenance, MessageProvenance::User) {
        return Err("synthetic replacement cannot spoof user provenance");
    }
    if item.message.parts.iter().any(|part| {
        matches!(
            part,
            Part::ToolCall(_)
                | Part::ToolResult(_)
                | Part::ProviderToolCall(_)
                | Part::ProviderToolResult(_)
        )
    }) {
        return Err("synthetic replacement cannot fabricate tool calls or results");
    }
    Ok(())
}

/// Counts all continuity tokens recursively across `messages` (including nested
/// `ToolResult` parts).
pub(super) fn count_continuity_tokens(messages: &[Message]) -> usize {
    let mut total = 0_usize;
    let mut visited = 0_usize;
    for msg in messages {
        let _ = msg.try_visit_continuity(64, 65_536, &mut visited, &mut |_| {
            total = total.saturating_add(1);
            Ok(())
        });
    }
    total
}

/// Enforces hard model context and host continuity bounds even when no
/// [`crate::context_manager::ContextManager`] is installed.
pub(super) fn enforce_hard_bounds_without_manager(
    request: &crate::context_manager::ContextPrepareRequest,
) -> Result<(), LoopError> {
    if request.continuity_token_count > request.max_continuity_tokens {
        return Err(LoopError::HistoryLimit);
    }
    let caps = &request.binding.capabilities;
    let Some(window) = caps.max_context() else {
        return Ok(());
    };
    let reserved_output = request.output_reserve.unwrap_or(0);
    let output_includes_reasoning = caps
        .features()
        .contains(&norte_core::Feature::OutputIncludesReasoning);
    let reserved_reasoning = if output_includes_reasoning {
        0
    } else {
        request.reasoning_reserve.unwrap_or(0)
    };
    let mut effective = window
        .saturating_sub(reserved_output)
        .saturating_sub(reserved_reasoning);
    if let Some(max_input) = caps.max_input() {
        effective = effective.min(max_input);
    }
    if let Some(observed) = request.last_usage.as_ref().and_then(|u| {
        u.input_tokens
            .map(|i| i.saturating_add(u.output_tokens.unwrap_or(0)))
    }) && observed > effective
    {
        return Err(LoopError::HistoryLimit);
    }
    Ok(())
}
