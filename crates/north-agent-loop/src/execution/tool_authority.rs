//! Authorization of stored tool results for each new inference dispatch.

use crate::LoopError;
use norte_core::{CallId, Message, Part};
use north_conversations::{MessageEvidence, ToolDisclosure, ToolDisclosures};
use north_tools::{ToolId, ToolSnapshot};
use std::collections::BTreeSet;

/// Associates a result with its original tool, or a locally generated error.
pub(super) fn evidence(call: CallId, tool: Option<ToolId>) -> Result<MessageEvidence, LoopError> {
    let disclosures = ToolDisclosures::try_from(vec![ToolDisclosure { call, tool }])
        .map_err(|_| LoopError::InvalidHistory)?;
    Ok(MessageEvidence {
        continuity: None,
        disclosures,
    })
}

/// The authorization linearization point is immediately before inference dispatch.
pub(super) fn authorize(
    messages: &[Message],
    evidence: &[MessageEvidence],
    authority: &ToolSnapshot,
) -> Result<(), LoopError> {
    if messages.len() != evidence.len() {
        return Err(LoopError::InvalidHistory);
    }
    for (message, evidence) in messages.iter().zip(evidence) {
        let mut seen = BTreeSet::new();
        for part in &message.parts {
            if let Part::ToolResult(result) = part {
                let disclosure = evidence
                    .disclosures
                    .iter()
                    .find(|entry| entry.call == result.call_id)
                    .ok_or(LoopError::DisclosureDenied)?;
                if !seen.insert(result.call_id) {
                    return Err(LoopError::InvalidHistory);
                }
                match &disclosure.tool {
                    Some(tool) if authority.permits_disclosure(tool) => {}
                    None if result.is_error => {}
                    _ => return Err(LoopError::DisclosureDenied),
                }
            }
        }
        if seen.len() != evidence.disclosures.iter().count() {
            return Err(LoopError::InvalidHistory);
        }
    }
    Ok(())
}
