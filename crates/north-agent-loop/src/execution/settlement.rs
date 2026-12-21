//! Settlement of one run's committed state.

use super::RunState;
use crate::{RunOutcome, RunTermination};

/// Builds the outcome from committed state only.
pub(super) fn settle(
    state: &RunState,
    termination: RunTermination,
) -> RunOutcome {
    RunOutcome {
        conversation: state.snapshot.conversation_id,
        revision: state.revision,
        last_assistant: state.last_assistant,
        termination,
        inferences: state.inferences,
        tool_calls: state.tool_calls,
    }
}
