//! Safe-boundary context transition invocation and atomic commit.
//!
//! Invoked exclusively before `infer_step`, when zero tool calls are open and
//! this execution owns the `ConversationWriter`. No lock or writer is passed
//! to the [`ContextManager`].

use super::compaction_validate::{count_continuity_tokens, validate_and_assemble};
use super::hard_bounds::enforce_hard_bounds_without_manager;
use super::{RunState, recovery};
use crate::LoopError;
use crate::context_manager::{ContextManagerError, ContextPrepareRequest, ContextTransition};
use crate::observe::ObservationEvent;
use crate::persistence::Storage;
use crate::service::{LoopService, RunContext};
use norte_core::{CallId, ReasoningRequest, Role};
use north_agents::ResolvedAgent;
use north_conversations::TransitionConversation;
use north_conversations::Wait;
use std::collections::BTreeSet;
use std::sync::Arc;

/// Checks the optional [`crate::context_manager::ContextManager`] at a safe
/// turn boundary and commits any returned transition atomically under the
/// held `ConversationWriter`. Also enforces hard model input and host
/// continuity bounds even when no context manager is installed.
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
    let request = build_request(service, resolved, state, context);
    let Some(manager) = service.inner.services.context_manager.as_ref() else {
        return enforce_hard_bounds_without_manager(&request);
    };
    let manager = Arc::clone(manager);
    let conversation = state.snapshot.conversation_id;
    drain_unaccounted_usage(manager.as_ref(), conversation, state, context);
    let prepared = manager.prepare(request.clone()).await;
    drain_unaccounted_usage(manager.as_ref(), conversation, state, context);
    let transition = match prepared {
        Ok(Some(transition)) => transition,
        Ok(None) => return enforce_hard_bounds_without_manager(&request),
        Err(error) => return Err(map_manager_error(&error)),
    };
    let operation_id = transition.operation_id;
    let successor = transition.successor;
    match apply_transition(storage, state, seen, transition, wait, context).await {
        Ok(()) => {
            super::context_budget::emit(context, resolved, state, None, "compaction");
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
                drain_unaccounted_usage(manager.as_ref(), conversation, state, context);
            }
            Err(error)
        }
    }
}

fn drain_unaccounted_usage(
    manager: &dyn crate::context_manager::ContextManager,
    conversation: north_conversations::ConversationId,
    state: &mut RunState,
    context: &RunContext,
) {
    if let Some(usage) = manager.take_unaccounted_usage(conversation) {
        state.usage.record_compaction(&usage);
        context.record.update_usage(&state.usage);
        context.record.emit(ObservationEvent::UsageUpdated {
            total: state.usage.total.clone(),
        });
    }
}

fn build_request(
    service: &LoopService,
    resolved: &ResolvedAgent,
    state: &RunState,
    context: &RunContext,
) -> ContextPrepareRequest {
    let definition = resolved.definition();
    let instructions_bytes = definition.instructions.as_str().len();
    let tools_bytes = north_domain::encoded_len(&resolved.tools().registry().specs()).unwrap_or(0);
    // Derive observed usage directly from the latest committed assistant
    // message freshly generated on the active segment (skipping messages
    // seeded during a compaction transition) matching both the current model
    // and the current stable request envelope digest so changing instructions,
    // tools, binding, or params invalidates stale observed usage (C9-A06).
    let projected = crate::projection::inference_request(
        state.snapshot.conversation_id,
        resolved,
        &state.messages,
        &state.evidence,
        &service.inner.limits,
    );
    let current_digest = crate::projection::stable_prefix_digest(&projected);
    let min_observed_idx =
        usize::try_from(state.snapshot.transition_seed_messages).unwrap_or(usize::MAX);
    let (last_usage, last_usage_message_count) = state
        .messages
        .iter()
        .enumerate()
        .skip(min_observed_idx)
        .rev()
        .find_map(|(idx, msg)| {
            if msg.role != Role::Assistant {
                return None;
            }
            let origin = msg.origin.as_ref()?;
            if origin.model != resolved.binding().model {
                return None;
            }
            if let Some(recorded) = origin.request_digest
                && Some(recorded) != current_digest
            {
                return None;
            }
            origin.usage.input_tokens?;
            Some((Some(origin.usage.clone()), Some(idx.saturating_add(1))))
        })
        .unwrap_or((None, None));
    let output_reserve = definition.generation.max_output_tokens;
    let reasoning_reserve = match definition.reasoning {
        ReasoningRequest::Budget(tokens) => Some(u64::from(tokens)),
        _ => None,
    };
    let available_segment_records = service
        .inner
        .services
        .conversations
        .max_segment_records()
        .map(|cap| {
            usize::try_from(cap.saturating_sub(state.snapshot.record_count)).unwrap_or(usize::MAX)
        });
    let continuity_limits = service.inner.services.inference.continuity_limits();
    let continuity_token_count = count_continuity_tokens(&state.messages);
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
        last_usage_message_count,
        output_reserve,
        reasoning_reserve,
        available_segment_records,
        continuity_token_count,
        max_continuity_tokens: continuity_limits.max_tokens,
        max_continuity_token_bytes: continuity_limits.max_token_bytes,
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
    state.snapshot.transition_seed_messages =
        u64::try_from(assembled.messages.len()).unwrap_or(u64::MAX);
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
