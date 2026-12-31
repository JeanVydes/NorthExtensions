//! Bounded terminal settlement separated from ordinary execution cancellation.
//!
//! When an execution stops (due to cancellation, interrupt, deadline, or tool
//! budget exhaustion) after an assistant tool-call batch was committed, every
//! remaining committed tool call must be settled honestly without executing
//! unstarted tools, using a bounded settlement `Wait` detached from ordinary
//! execution cancellation.

use super::RunState;
use super::history::{commit_message_with, loop_provenance};
use crate::LoopError;
use crate::observe::{ObservationEvent, ToolSettlementKind};
use crate::outcome::{ExecutionPhase, RunOutcome, RunTermination};
use crate::persistence::Storage;
use crate::service::{LoopService, RunContext};
use norte_core::{CallId, Message, ToolCallPart, ToolResultPart};
use north_conversations::{MessageEvidence, ToolDisclosure, ToolDisclosures, Wait};

/// Honest explanation committed when a started tool call is stopped by
/// cancellation or deadline before disclosing output.
pub(super) const TOOL_CANCELLED: &str = "The tool execution was cancelled before completion. Its outcome is unknown and it was not retried.";

/// Honest explanation committed when tool disclosure was denied by revocation.
pub(super) const TOOL_DISCLOSURE_DENIED: &str =
    "The tool executed, but its output was not authorized for disclosure.";

/// Honest explanation committed when a committed tool call was never started.
pub(super) const TOOL_NOT_EXECUTED_CANCELLED: &str =
    "The tool call was not executed because the execution was cancelled.";

/// Honest explanation committed when a committed tool call exceeded the run deadline.
pub(super) const TOOL_NOT_EXECUTED_DEADLINE: &str =
    "The tool call was not executed because the execution deadline elapsed.";

/// Honest explanation committed when a committed tool call exceeded the tool-call budget.
pub(super) const TOOL_NOT_EXECUTED_LIMIT: &str =
    "The tool call was not executed because the tool-call budget was exhausted.";

/// Honest explanation committed when an earlier call in the batch failed.
pub(super) const TOOL_NOT_EXECUTED_ABORTED: &str =
    "The tool call was not executed because an earlier tool call in the batch failed.";

/// Builds a bounded storage `Wait` for terminal settlement.
///
/// Detached from `context.cancellation` so ordinary cancellation never blocks
/// required settlement commits, while still bounded by `settlement_timeout`
/// and daemon `shutdown`.
pub(super) fn settlement_wait(service: &LoopService, _context: &RunContext) -> Wait {
    Wait::new(service.inner.limits.settlement_timeout)
}

/// Builds the settled outcome from committed state only.
pub(super) fn settle(
    context: &RunContext,
    state: &RunState,
    termination: RunTermination,
) -> RunOutcome {
    RunOutcome {
        execution: context.execution,
        conversation: state.snapshot.conversation_id,
        revision: state.revision,
        last_assistant: state.last_assistant,
        termination,
        inferences: state.inferences,
        tool_calls: state.tool_calls,
        usage: state.usage.clone(),
    }
}

/// Commits honest terminal error results for one or more committed tool calls
/// using the bounded settlement `Wait`.
#[allow(
    clippy::too_many_arguments,
    reason = "settles a committed tool batch atomically without re-executing tools"
)]
async fn commit_settlement(
    service: &LoopService,
    storage: &Storage,
    state: &mut RunState,
    call_ids: &[CallId],
    reason: &str,
    kind: ToolSettlementKind,
    context: &RunContext,
) -> Result<(), LoopError> {
    if call_ids.is_empty() {
        return Ok(());
    }
    context.record.set_phase(ExecutionPhase::Settling);
    let results: Vec<ToolResultPart> = call_ids
        .iter()
        .map(|call_id| ToolResultPart::error(*call_id, reason))
        .collect();
    let disclosures: Vec<ToolDisclosure> = call_ids
        .iter()
        .map(|call_id| ToolDisclosure {
            call: *call_id,
            tool: None,
        })
        .collect();
    let evidence = MessageEvidence {
        continuity: None,
        disclosures: ToolDisclosures::try_from(disclosures)
            .map_err(|_| LoopError::InvalidHistory)?,
    };
    let wait = settlement_wait(service, context);
    commit_message_with(
        service,
        storage,
        state,
        Message::tool(results),
        loop_provenance()?,
        evidence,
        &wait,
        context,
        false,
    )
    .await?;
    for call_id in call_ids {
        context.record.emit(ObservationEvent::ToolSettled {
            call_id: *call_id,
            status: kind,
            duration_ms: 0,
        });
    }
    Ok(())
}

/// Commits honest terminal error results for one or more committed tool calls
/// using the bounded settlement `Wait`.
#[allow(
    clippy::too_many_arguments,
    reason = "settles a committed tool batch atomically without re-executing tools"
)]
pub(super) async fn settle_calls(
    service: &LoopService,
    storage: &Storage,
    state: &mut RunState,
    calls: &[ToolCallPart],
    reason: &str,
    kind: ToolSettlementKind,
    context: &RunContext,
) -> Result<(), LoopError> {
    let ids: Vec<CallId> = calls.iter().map(|call| call.call_id).collect();
    commit_settlement(service, storage, state, &ids, reason, kind, context).await
}

/// Commits one settled error result for a single tool call using the bounded
/// settlement `Wait`.
#[allow(
    clippy::too_many_arguments,
    reason = "settles one started tool call with honest provenance and observation"
)]
pub(super) async fn settle_one(
    service: &LoopService,
    storage: &Storage,
    state: &mut RunState,
    call_id: CallId,
    reason: &str,
    kind: ToolSettlementKind,
    context: &RunContext,
) -> Result<(), LoopError> {
    commit_settlement(
        service,
        storage,
        state,
        std::slice::from_ref(&call_id),
        reason,
        kind,
        context,
    )
    .await
}

pub(super) async fn disclosure_denied_call(
    service: &LoopService,
    storage: &Storage,
    state: &mut RunState,
    call: CallId,
    rest: &[ToolCallPart],
    context: &RunContext,
) -> Result<(), LoopError> {
    state.tool_calls = state.tool_calls.saturating_add(1);
    settle_one(
        service,
        storage,
        state,
        call,
        TOOL_DISCLOSURE_DENIED,
        ToolSettlementKind::DisclosureDenied,
        context,
    )
    .await?;
    settle_calls(
        service,
        storage,
        state,
        rest,
        TOOL_NOT_EXECUTED_ABORTED,
        ToolSettlementKind::NotExecuted,
        context,
    )
    .await
}

pub(super) async fn failed_call(
    service: &LoopService,
    storage: &Storage,
    state: &mut RunState,
    call: CallId,
    rest: &[ToolCallPart],
    context: &RunContext,
) -> Result<(), LoopError> {
    state.tool_calls = state.tool_calls.saturating_add(1);
    settle_one(
        service,
        storage,
        state,
        call,
        "The tool was started but no usable result was available. Its effects are unknown.",
        ToolSettlementKind::Failed,
        context,
    )
    .await?;
    settle_calls(
        service,
        storage,
        state,
        rest,
        TOOL_NOT_EXECUTED_ABORTED,
        ToolSettlementKind::NotExecuted,
        context,
    )
    .await
}
