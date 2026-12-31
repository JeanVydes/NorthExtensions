//! Core turn loop: commit-before-remove steering consumption, inference step,
//! assistant commit with continuity settlement, and tool batch orchestration.

use super::RunState;
use super::compaction;
use super::history;
use super::inference;
use super::settlement;
use super::tools;
use crate::LoopError;
use crate::observe::ToolSettlementKind;
use crate::outcome::RunTermination;
use crate::persistence::Storage;
use crate::service::{LoopService, RunContext};
use north_agents::ResolvedAgent;
use north_conversations::{MessageEvidence, Wait};
use north_tools::ToolSnapshot;
use std::collections::BTreeSet;
use std::sync::Arc;

enum Decision {
    Terminal(RunTermination),
    Tools,
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "main turn loop orchestrates inference, assistant commit, tool batch, steering, and optional compaction"
)]
pub(super) async fn drive_loop(
    service: &LoopService,
    storage: &Storage,
    resolved: &ResolvedAgent,
    authority: &ToolSnapshot,
    state: &mut RunState,
    seen: &mut BTreeSet<norte_core::CallId>,
    wait: &Wait,
    context: &RunContext,
) -> Result<RunTermination, LoopError> {
    let limits = &service.inner.limits;
    loop {
        context.check()?;
        commit_pending_steers(service, storage, state, wait, context).await?;
        // Never start billable compaction when no main inference may follow.
        if state.inferences >= limits.max_inferences.get() {
            return Ok(RunTermination::InferenceLimit);
        }
        compaction::maybe_compact(service, storage, resolved, state, seen, wait, context).await?;
        let mut partial = None;
        let conversation_id = state.snapshot.conversation_id;
        let resolved_blobs = super::artifacts::resolve_history_blobs(
            storage,
            conversation_id,
            &state.messages,
            wait,
        )
        .await?;
        let inference_messages = resolved_blobs.as_deref().unwrap_or(&state.messages);
        let inference = inference::infer_step(
            service,
            || {
                crate::projection::inference_request(
                    conversation_id,
                    resolved,
                    inference_messages,
                    &state.evidence,
                    limits,
                )
            },
            context,
            authority,
            inference_messages,
            &state.evidence,
            &mut state.usage,
            &mut partial,
        )
        .await;
        if let Some(recovered) = partial {
            commit_interrupted(
                service,
                storage,
                resolved,
                state,
                context,
                recovered,
                inference.as_ref().err(),
            )
            .await?;
        }
        let (result, attempt_idx) = inference?;
        let attempt_digest = state
            .usage
            .attempts
            .get(attempt_idx)
            .and_then(|attempt| attempt.prefix_digest);
        let continuity = result.continuity;
        let accumulated = result.accumulated;
        state.inferences = state
            .inferences
            .checked_add(1)
            .ok_or(LoopError::RequestLimit)?;
        let assistant = inference::materialize(accumulated, resolved, attempt_digest)?;
        let finish = assistant
            .origin
            .as_ref()
            .map(|origin| origin.finish_reason.clone())
            .ok_or(LoopError::InvalidModelResponse)?;
        let calls = tools::calls(&assistant, seen)?;
        let decision = classify(&finish, calls.is_empty())?;
        let evidence = MessageEvidence {
            continuity: continuity.as_ref().ok().and_then(Clone::clone),
            ..Default::default()
        };
        let reference = match history::commit_assistant(
            service, storage, state, assistant, evidence, wait, context,
        )
        .await
        {
            Ok(reference) => reference,
            Err(LoopError::HistoryLimit) => return Ok(RunTermination::HistoryLimit),
            Err(error) => return Err(error),
        };
        if let Some(attempt) = state.usage.attempts.get_mut(attempt_idx) {
            attempt.committed_message = Some(reference);
            context.record.update_usage(&state.usage);
        }
        super::context_budget::emit(context, resolved, state, attempt_digest, "usage");
        state.last_assistant = Some(reference);
        if let Err(evidence_err) = continuity {
            if !calls.is_empty() {
                settlement::settle_calls(
                    service,
                    storage,
                    state,
                    &calls,
                    settlement::TOOL_NOT_EXECUTED_ABORTED,
                    ToolSettlementKind::NotExecuted,
                    context,
                )
                .await?;
            }
            return Err(LoopError::ContinuityEvidence(Arc::new(evidence_err)));
        }
        match decision {
            Decision::Terminal(termination) => return Ok(termination),
            Decision::Tools => {
                match tools::execute(service, storage, resolved, state, calls, wait, context)
                    .await?
                {
                    tools::BatchOutcome::Continue => {}
                    tools::BatchOutcome::Stopped(termination) => return Ok(termination),
                }
            }
        }
    }
}

/// Commits pending `Steer` inputs one by one, removing each steer from the
/// pending queue ONLY after its storage commit succeeds. If a commit fails,
/// that steer and every subsequent pending steer remain intact in the queue.
pub(super) async fn commit_pending_steers(
    service: &LoopService,
    storage: &Storage,
    state: &mut RunState,
    wait: &Wait,
    context: &RunContext,
) -> Result<(), LoopError> {
    loop {
        let next = {
            let mut coord = service
                .inner
                .coordinator
                .lock()
                .map_err(|_| LoopError::OutcomeUnknown)?;
            coord.begin_next_steer(state.snapshot.conversation_id, context.execution)
        };
        let Some(steer) = next else {
            return Ok(());
        };
        if let Err(err) =
            history::commit_admitted_input(service, storage, &steer, state, wait, context, true)
                .await
        {
            if let Ok(mut coord) = service.inner.coordinator.lock() {
                coord.abort_steer(steer.conversation, steer.input);
            }
            return Err(err);
        }
    }
}

fn classify(finish: &norte_core::FinishReason, calls_empty: bool) -> Result<Decision, LoopError> {
    use norte_core::FinishReason;
    let terminal = match finish {
        FinishReason::Stop => Decision::Terminal(RunTermination::Completed),
        FinishReason::Length => Decision::Terminal(RunTermination::OutputLimit),
        FinishReason::Refusal => Decision::Terminal(RunTermination::Refused),
        FinishReason::ContentFilter => Decision::Terminal(RunTermination::ContentFiltered),
        FinishReason::Cancelled => Decision::Terminal(RunTermination::Cancelled),
        FinishReason::ToolCalls => {
            if calls_empty {
                return Err(LoopError::InvalidModelResponse);
            }
            Decision::Tools
        }
        FinishReason::Other(_) => Decision::Terminal(RunTermination::Interrupted),
        _ => return Err(LoopError::InvalidModelResponse),
    };
    if !calls_empty && !matches!(terminal, Decision::Tools) {
        return Err(LoopError::InvalidModelResponse);
    }
    Ok(terminal)
}

#[allow(
    clippy::too_many_arguments,
    reason = "commits recoverable partial output while preserving the primary terminal error on HistoryLimit"
)]
async fn commit_interrupted(
    service: &LoopService,
    storage: &Storage,
    resolved: &ResolvedAgent,
    state: &mut RunState,
    context: &RunContext,
    recovered: inference::PartialAssistant,
    primary_err: Option<&LoopError>,
) -> Result<(), LoopError> {
    let message =
        inference::materialize_partial(*recovered.accumulated, resolved, recovered.finish);
    if !message.parts.is_empty() {
        let wait = settlement::settlement_wait(service, context);
        let reference = match history::commit_assistant(
            service,
            storage,
            state,
            message,
            MessageEvidence::default(),
            &wait,
            context,
        )
        .await
        {
            Ok(reference) => reference,
            Err(LoopError::HistoryLimit) => {
                if let Some(primary) = primary_err {
                    // Never exceed explicit history bounds; mark visibility
                    // loss and preserve the real terminal error cause.
                    context.record.mark_stream_gap();
                    return Err(primary.clone());
                }
                return Err(LoopError::HistoryLimit);
            }
            Err(err) => return Err(err),
        };
        if let Some(attempt) = state.usage.attempts.last_mut() {
            attempt.committed_message = Some(reference);
        }
        context.record.update_usage(&state.usage);
        state.last_assistant = Some(reference);
    }
    Ok(())
}
