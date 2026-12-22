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
        // Invalidate continuity proofs and opaque tokens on surviving suffix
        // messages because the preceding context changed (C9-W16).
        let mut message = orig_msg.clone();
        strip_continuity(&mut message);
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
    if has_continuity(&item.message) {
        return Err("replacement cannot carry continuity tokens");
    }
    if matches!(item.message.role, Role::System | Role::Developer) {
        let matched = (0..split).find(|idx| {
            state.item_ids.get(*idx) == Some(&item.id)
                && state.messages.get(*idx) == Some(&item.message)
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
    if item
        .message
        .parts
        .iter()
        .any(|part| matches!(part, Part::ToolCall(_) | Part::ToolResult(_)))
    {
        return Err("synthetic replacement cannot fabricate tool calls or results");
    }
    Ok(())
}

fn has_continuity(message: &Message) -> bool {
    message.parts.iter().any(|part| match part {
        Part::Text(p) => p.continuity.is_some(),
        Part::Reasoning(p) => p.continuity.is_some(),
        Part::ToolCall(p) => p.continuity.is_some(),
        Part::ProviderToolCall(p) => p.continuity.is_some(),
        Part::ProviderToolResult(p) => p.continuity.is_some(),
        Part::Media(_) | Part::ToolResult(_) | Part::Refusal(_) | Part::Extension(_) | _ => false,
    })
}

fn strip_continuity(message: &mut Message) {
    for part in &mut message.parts {
        match part {
            Part::Text(p) => p.continuity = None,
            Part::Reasoning(p) => p.continuity = None,
            Part::ToolCall(p) => p.continuity = None,
            Part::ProviderToolCall(p) => p.continuity = None,
            Part::ProviderToolResult(p) => p.continuity = None,
            Part::Media(_) | Part::ToolResult(_) | Part::Refusal(_) | Part::Extension(_) | _ => {}
        }
    }
}
