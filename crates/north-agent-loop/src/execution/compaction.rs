//! Safe-boundary context transition invocation and atomic commit.
//!
//! Invoked exclusively before `infer_step`, when zero tool calls are open and
//! this execution owns the `ConversationWriter`. No lock or writer is passed
//! to the [`ContextManager`].

use super::compaction_validate::validate_and_assemble;
use super::{RunState, recovery};
use crate::LoopError;
use crate::context_manager::{ContextManagerError, ContextPrepareRequest, ContextTransition};
use crate::observe::ObservationEvent;
use crate::persistence::Storage;
use crate::service::{LoopService, RunContext};
use norte_core::{CallId, ReasoningRequest};
use north_agents::ResolvedAgent;
use north_conversations::TransitionConversation;
use north_conversations::Wait;
use std::collections::BTreeSet;
use std::sync::Arc;

/// Checks the optional [`crate::context_manager::ContextManager`] at a safe
/// turn boundary and commits any returned transition atomically under the
/// held `ConversationWriter`.
#[allow(
    clippy::too_many_arguments,
    reason = "bridges turn-boundary snapshot, held writer, seen call IDs, and usage accounting"
)]
pub(super) async fn maybe_compact(
    service: &LoopService,
    storage: &Storage,
    resolved: &ResolvedAgent,
    state: &mut RunState,
    seen: &mut BTreeSet<CallId>,
    wait: &Wait,
    context: &RunContext,
) -> Result<(), LoopError> {
    let Some(manager) = service.inner.services.context_manager.as_ref() else {
        return Ok(());
    };
    let manager = Arc::clone(manager);
    let request = build_request(resolved, state, context);
    let transition = match manager.prepare(request).await {
        Ok(Some(transition)) => transition,
        Ok(None) => return Ok(()),
        Err(error) => return Err(map_manager_error(&error)),
    };
    let operation_id = transition.operation_id;
    let successor = transition.successor;
    let conversation = state.snapshot.conversation_id;
    match apply_transition(storage, state, seen, transition, wait, context).await {
        Ok(()) => {
            manager
                .notify_applied(conversation, operation_id, successor)
                .await;
            Ok(())
        }
        Err((committed, reason, error)) => {
            if committed {
                // The successor segment is already durable; never falsely notify rejection.
                manager
                    .notify_applied(conversation, operation_id, successor)
                    .await;
            } else {
                manager
                    .notify_rejected(conversation, operation_id, reason)
                    .await;
            }
            Err(error)
        }
    }
}

fn build_request(
    resolved: &ResolvedAgent,
    state: &RunState,
    context: &RunContext,
) -> ContextPrepareRequest {
    let definition = resolved.definition();
    let instructions_bytes = definition.instructions.as_str().len();
    let tools_bytes =
        serde_json::to_vec(&resolved.tools().registry().specs()).map_or(0, |bytes| bytes.len());
    let last_usage = state
        .usage
        .attempts
        .iter()
        .rev()
        .find(|attempt| attempt.status == crate::AttemptStatus::Completed)
        .map(|attempt| attempt.usage.clone());
    let output_reserve = definition.generation.max_output_tokens;
    let reasoning_reserve = match definition.reasoning {
        ReasoningRequest::Budget(tokens) => Some(u64::from(tokens)),
        _ => None,
    };
    ContextPrepareRequest {
        conversation: state.snapshot.conversation_id,
        segment_id: state.snapshot.segment_id,
        content_revision: state.revision,
        binding: resolved.binding().clone(),
        instructions_bytes,
        tools_bytes,
        messages: state.messages.clone(),
        item_ids: state.item_ids.clone(),
        evidence: state.evidence.clone(),
        provenances: state.provenances.clone(),
        last_usage,
        output_reserve,
        reasoning_reserve,
        available_segment_records: None,
        cancellation: context.cancellation.clone(),
        force: false,
    }
}

async fn apply_transition(
    storage: &Storage,
    state: &mut RunState,
    seen: &mut BTreeSet<CallId>,
    transition: ContextTransition,
    wait: &Wait,
    context: &RunContext,
) -> Result<(), (bool, ContextManagerError, LoopError)> {
    let assembled = validate_and_assemble(state, &transition)
        .map_err(|(reason, error)| (false, reason, error))?;
    let next_seen = recovery::collect_seen(&assembled.messages).map_err(|error| {
        (
            false,
            ContextManagerError::InvalidResult("tool pairing".into()),
            error,
        )
    })?;
    let from_segment = state.snapshot.segment_id;
    let covered_messages = transition.covered_prefix_len;
    let strategy = transition.strategy;
    let compaction_usage = transition.compaction_usage;
    let writer = state.writer.take().ok_or_else(|| {
        (
            false,
            ContextManagerError::Internal("missing writer".into()),
            LoopError::OutcomeUnknown,
        )
    })?;
    let request = TransitionConversation {
        operation_id: transition.operation_id,
        expected: transition.expected,
        successor: transition.successor,
        messages: assembled.new_messages,
    };
    let (writer, result) = storage.transition(writer, request, wait.clone()).await;
    state.writer = writer;
    let receipt = result.map_err(|error| {
        (
            false,
            ContextManagerError::Storage(error.to_string()),
            error,
        )
    })?;
    // Update in-memory state immediately after the durable commit so no
    // subsequent metadata refresh failure can leave state stale (P1 #3).
    state.snapshot.segment_id = receipt.segment_id;
    state.snapshot.version = north_conversations::ConversationVersion {
        revision: receipt.revision,
        content_revision: receipt.content_revision,
    };
    state.revision = receipt.content_revision;
    state.messages = assembled.messages;
    state.evidence = assembled.evidence;
    state.item_ids = assembled.item_ids;
    state.provenances = assembled.provenances;
    state.history_bytes = assembled.history_bytes;
    *seen = next_seen;
    if let Some(ref usage) = compaction_usage {
        state.usage.record_compaction(usage);
    }
    context.record.update_usage(&state.usage);
    context.record.emit(ObservationEvent::ContextCompacted {
        from_segment,
        to_segment: receipt.segment_id,
        covered_messages,
        strategy,
        compaction_usage,
    });
    context.record.emit(ObservationEvent::UsageUpdated {
        total: state.usage.total.clone(),
    });
    let next_snapshot = storage
        .head(state.snapshot.conversation_id, wait.clone())
        .await
        .map_err(|error| (true, ContextManagerError::Storage(error.to_string()), error))?
        .ok_or_else(|| {
            (
                true,
                ContextManagerError::Storage("missing successor head".into()),
                LoopError::OutcomeUnknown,
            )
        })?;
    state.snapshot = next_snapshot;
    Ok(())
}

fn map_manager_error(error: &ContextManagerError) -> LoopError {
    match error {
        ContextManagerError::Cancelled => LoopError::Cancelled,
        ContextManagerError::TimedOut => LoopError::DeadlineExceeded,
        ContextManagerError::BudgetExceeded(_) => LoopError::HistoryLimit,
        ContextManagerError::AuthorityDenied => LoopError::Unauthorized,
        ContextManagerError::Storage(_) => LoopError::OutcomeUnknown,
        ContextManagerError::Unavailable(_)
        | ContextManagerError::CandidateStale
        | ContextManagerError::InsufficientReduction
        | ContextManagerError::InvalidResult(_)
        | ContextManagerError::Conflict
        | ContextManagerError::Internal(_) => LoopError::InvalidHistory,
    }
}
