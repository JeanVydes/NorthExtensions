//! Aggregate history byte accounting.

use super::RunState;
use crate::LoopError;
use crate::limits::LoopLimits;
use norte_core::Message;

/// Computes serialized size of one native message for aggregate history bounds.
pub(super) fn encoded_size(message: &Message) -> Result<usize, LoopError> {
    north_domain::encoded_len(message).map_err(|_| LoopError::InvalidHistory)
}

/// Checks whether appending `message` stays within configured aggregate history
/// limits (`max_messages` and `max_history_bytes`).
pub(super) fn check_history_budget(
    state: &RunState,
    message: &Message,
    limits: &LoopLimits,
) -> Result<usize, LoopError> {
    if state.messages.len() >= limits.max_messages.get() {
        return Err(LoopError::HistoryLimit);
    }
    let size = encoded_size(message)?;
    let next = state
        .history_bytes
        .checked_add(size)
        .ok_or(LoopError::HistoryLimit)?;
    if next > limits.max_history_bytes.get() {
        return Err(LoopError::HistoryLimit);
    }
    Ok(size)
}
