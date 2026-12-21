//! Interrupted tool-call reconciliation.
//!
//! An outstanding call may already have produced an external effect. Its
//! missing result is no proof that it never ran, so recovery never retries it:
//! it closes the call with a fixed native error result.

use super::RunState;
use super::history::commit_message;
use crate::LoopError;
use crate::persistence::Storage;
use norte_core::{CallId, Part, ToolResultPart};
use north_conversations::Wait;
use std::collections::BTreeSet;

/// Fixed model-visible explanation of a repaired call.
pub(super) const INTERRUPTED: &str =
    "The tool execution was interrupted. Its outcome is unknown and it was not retried.";

/// Repairs every outstanding call of the committed history.
///
/// The operation is idempotent: committed results are never duplicated and a
/// second pass finds nothing to repair.
pub(super) async fn repair(
    storage: &Storage,
    state: &mut RunState,
    wait: &Wait,
) -> Result<(), LoopError> {
    let mut calls: Vec<CallId> = Vec::new();
    let mut results: BTreeSet<CallId> = BTreeSet::new();
    for message in &state.messages {
        for part in &message.parts {
            match part {
                Part::ToolCall(call) => {
                    if calls.contains(&call.call_id) {
                        return Err(LoopError::InvalidHistory);
                    }
                    calls.push(call.call_id);
                }
                Part::ToolResult(result) if !results.insert(result.call_id) => {
                    return Err(LoopError::InvalidHistory);
                }
                _ => {}
            }
        }
    }
    if results.iter().any(|id| !calls.contains(id)) {
        return Err(LoopError::InvalidHistory);
    }
    let repairs: Vec<ToolResultPart> = calls
        .into_iter()
        .filter(|id| !results.contains(id))
        .map(|id| ToolResultPart::error(id, INTERRUPTED))
        .collect();
    if repairs.is_empty() {
        return Ok(());
    }
    commit_message(storage, state, norte_core::Message::tool(repairs), wait).await?;
    Ok(())
}
