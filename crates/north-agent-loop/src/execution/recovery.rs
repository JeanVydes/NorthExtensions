//! Interrupted tool-call reconciliation.
//!
//! An outstanding call may already have produced an external effect. Its
//! missing result is no proof that it never ran, so recovery never retries it:
//! it closes the call with a fixed native error result.

use super::RunState;
use super::history::{commit_message_with, loop_provenance};
use crate::LoopError;
use crate::persistence::Storage;
use crate::service::{LoopService, RunContext};
use norte_core::{CallId, Message, Part, ToolResultPart};
use north_conversations::{MessageEvidence, ToolDisclosure, ToolDisclosures, Wait};
use std::collections::BTreeSet;

/// Fixed model-visible explanation of a repaired call.
pub(super) const INTERRUPTED: &str =
    "The tool execution was interrupted. Its outcome is unknown and it was not retried.";

/// Collects all unique `CallId`s seen in `messages` while validating causal
/// call/result invariants.
pub(super) fn collect_seen(messages: &[Message]) -> Result<BTreeSet<CallId>, LoopError> {
    let mut calls = BTreeSet::new();
    let mut results = BTreeSet::new();
    for message in messages {
        for part in &message.parts {
            match part {
                Part::ToolCall(call) => {
                    if !calls.insert(call.call_id) {
                        return Err(LoopError::InvalidHistory);
                    }
                }
                Part::ToolResult(result)
                    if !calls.contains(&result.call_id) || !results.insert(result.call_id) =>
                {
                    return Err(LoopError::InvalidHistory);
                }
                _ => {}
            }
        }
    }
    Ok(calls)
}

/// Repairs outstanding calls and returns all identities reserved by this history.
///
/// The operation is idempotent: committed results are never duplicated and a
/// second pass finds nothing to repair.
pub(super) async fn repair(
    service: &LoopService,
    storage: &Storage,
    state: &mut RunState,
    wait: &Wait,
    context: &RunContext,
) -> Result<BTreeSet<CallId>, LoopError> {
    let mut order: Vec<CallId> = Vec::new();
    let mut calls: BTreeSet<CallId> = BTreeSet::new();
    let mut results: BTreeSet<CallId> = BTreeSet::new();
    for message in &state.messages {
        for part in &message.parts {
            match part {
                Part::ToolCall(call) => {
                    if !calls.insert(call.call_id) {
                        return Err(LoopError::InvalidHistory);
                    }
                    order.push(call.call_id);
                }
                Part::ToolResult(result)
                    if !calls.contains(&result.call_id) || !results.insert(result.call_id) =>
                {
                    return Err(LoopError::InvalidHistory);
                }
                _ => {}
            }
        }
    }
    let repairs: Vec<ToolResultPart> = order
        .into_iter()
        .filter(|id| !results.contains(id))
        .map(|id| ToolResultPart::error(id, INTERRUPTED))
        .collect();
    if repairs.is_empty() {
        return Ok(calls);
    }
    let disclosures = repairs
        .iter()
        .map(|result| ToolDisclosure {
            call: result.call_id,
            tool: None,
        })
        .collect::<Vec<_>>();
    let evidence = MessageEvidence {
        continuity: None,
        disclosures: ToolDisclosures::try_from(disclosures)
            .map_err(|_| LoopError::InvalidHistory)?,
    };
    commit_message_with(
        service,
        storage,
        state,
        Message::tool(repairs),
        loop_provenance()?,
        evidence,
        wait,
        context,
        false,
    )
    .await?;
    Ok(calls)
}
