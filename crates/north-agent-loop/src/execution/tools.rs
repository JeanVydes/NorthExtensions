//! Sequential native tool execution with immediate bounded settlement on stop,
//! revocation, budget exhaustion, or failure.
//!
//! Ordinary cancellation prevents unstarted calls from running, but never
//! discards the real output of a tool that physically finished while its
//! disclosure remains authorized. Every tool-result commit uses the bounded
//! settlement `Wait` detached from ordinary execution cancellation.

use super::RunState;
use super::history::{commit_message_with, loop_provenance};
use super::settlement::{
    TOOL_CANCELLED, TOOL_NOT_EXECUTED_CANCELLED, TOOL_NOT_EXECUTED_DEADLINE,
    TOOL_NOT_EXECUTED_LIMIT, disclosure_denied_call, settle_calls, settle_one, settlement_wait,
};
use super::tool_authority;
use super::tool_progress::RingProgressSink;
use crate::LoopError;
use crate::disclosure;
use crate::observe::{ObservationEvent, ToolSettlementKind};
use crate::outcome::{ExecutionPhase, RunTermination};
use crate::persistence::Storage;
use crate::service::{LoopService, RunContext};
use norte_core::{Message, ProgressSink, ToolCallPart, ToolContext, ToolResultPart};
use north_agents::ResolvedAgent;
use north_conversations::{MessageProvenance, Wait};
use std::sync::Arc;

pub(super) use super::tool_progress::calls;

/// Fixed explanation for a call whose tool is not in the effective snapshot.
pub(super) const UNAVAILABLE: &str = "The requested tool is unavailable for this execution.";

/// Outcome of executing one committed tool-call batch.
pub(super) enum BatchOutcome {
    /// Every call in the batch committed normally; continue the loop.
    Continue,
    /// Stop condition hit after settling every committed call in the batch.
    Stopped(RunTermination),
}

/// Executes and commits one validated batch, guaranteeing that every committed
/// tool call is settled before returning on stop, budget exhaustion,
/// revocation, or tool failure.
#[allow(
    clippy::too_many_lines,
    reason = "sequential batch orchestration keeps immediate settlement invariants in one place"
)]
pub(super) async fn execute(
    service: &LoopService,
    storage: &Storage,
    resolved: &ResolvedAgent,
    state: &mut RunState,
    calls: Vec<ToolCallPart>,
    _wait: &Wait,
    context: &RunContext,
) -> Result<BatchOutcome, LoopError> {
    context.record.set_phase(ExecutionPhase::ExecutingTools);
    let registry = resolved.tools().registry();
    let limits = &service.inner.limits;
    let batch = u32::try_from(calls.len()).unwrap_or(u32::MAX);
    if state.tool_calls.saturating_add(batch) > limits.max_tool_calls.get() {
        settle_calls(
            service,
            storage,
            state,
            &calls,
            TOOL_NOT_EXECUTED_LIMIT,
            ToolSettlementKind::NotExecuted,
            context,
        )
        .await?;
        return Ok(BatchOutcome::Stopped(RunTermination::ToolCallLimit));
    }
    let correlation_pin = service.inner.correlation_for(
        state.snapshot.conversation_id,
        resolved.definition().id.clone(),
        context.record.authority.clone(),
    )?;
    let mut base = ToolContext::new()
        .with_correlation(correlation_pin.id())
        .with_cancellation(context.cancellation.clone());
    if let Some(auth) = &context.record.authority
        && let Some(scope) = auth.tool_session_scope()
    {
        base = scope.attach(base);
    }

    for (index, call) in calls.iter().enumerate() {
        let remaining = calls.get(index..).unwrap_or(&[]);
        if let Err(stopped_err) = context.check() {
            let (reason, termination) = classify_stop(&stopped_err);
            settle_calls(
                service,
                storage,
                state,
                remaining,
                reason,
                ToolSettlementKind::NotExecuted,
                context,
            )
            .await?;
            return finish_stop(&stopped_err, termination);
        }
        if state.tool_calls >= limits.max_tool_calls.get() {
            settle_calls(
                service,
                storage,
                state,
                remaining,
                TOOL_NOT_EXECUTED_LIMIT,
                ToolSettlementKind::NotExecuted,
                context,
            )
            .await?;
            return Ok(BatchOutcome::Stopped(RunTermination::ToolCallLimit));
        }

        let after_this = calls.get(index.saturating_add(1)..).unwrap_or(&[]);
        let call_id = call.call_id;
        let started_at = std::time::Instant::now();
        let mut provenance = None;
        let mut stopped_during_call = false;
        let (result, status_kind) = match resolved.tools().identity(&call.name) {
            None => (
                ToolResultPart::error(call_id, UNAVAILABLE),
                ToolSettlementKind::Failed,
            ),
            Some(_) if !resolved.tools().permits_execution(&call.name) => (
                ToolResultPart::error(call_id, UNAVAILABLE),
                ToolSettlementKind::Failed,
            ),
            Some(identity) => {
                provenance = Some(identity.clone());
                context.record.emit(ObservationEvent::ToolStarted {
                    call_id,
                    name: call.name.clone(),
                });
                let sink: Arc<dyn ProgressSink> = Arc::new(RingProgressSink {
                    access: resolved.tools().access(&call.name),
                    call_id,
                    record: Arc::clone(&context.record),
                });
                let scoped = base.clone().with_call(call_id).with_progress(sink);
                let mut executed =
                    std::pin::pin!(registry.execute(&scoped, &call.name, call.arguments.clone()));
                let settled = loop {
                    tokio::select! {
                        biased;
                        () = context.cancellation.cancelled(), if !stopped_during_call => {
                            stopped_during_call = true;
                        }
                        result = executed.as_mut() => break result,
                    }
                };
                if !resolved.tools().permits_disclosure(&call.name) {
                    drop(settled);
                    disclosure_denied_call(service, storage, state, call_id, after_this, context)
                        .await?;
                    return Err(LoopError::DisclosureDenied);
                }
                match settled {
                    Ok(output) => {
                        match disclosure::result(limits, &mut state.output_budget, call_id, output)
                        {
                            Ok(part) => {
                                let status = if part.is_error {
                                    ToolSettlementKind::Failed
                                } else {
                                    ToolSettlementKind::Completed
                                };
                                (part, status)
                            }
                            Err(err @ LoopError::DisclosureDenied) => {
                                disclosure_denied_call(
                                    service, storage, state, call_id, after_this, context,
                                )
                                .await?;
                                return Err(err);
                            }
                            Err(err) => {
                                super::settlement::failed_call(
                                    service, storage, state, call_id, after_this, context,
                                )
                                .await?;
                                return Err(err);
                            }
                        }
                    }
                    Err(error) => {
                        if stopped_during_call || context.check().is_err() {
                            let stopped_err = context.stopped();
                            let (unstarted_reason, termination) = classify_stop(&stopped_err);
                            state.tool_calls = state.tool_calls.saturating_add(1);
                            settle_one(
                                service,
                                storage,
                                state,
                                call_id,
                                TOOL_CANCELLED,
                                ToolSettlementKind::Cancelled,
                                context,
                            )
                            .await?;
                            settle_calls(
                                service,
                                storage,
                                state,
                                after_this,
                                unstarted_reason,
                                ToolSettlementKind::NotExecuted,
                                context,
                            )
                            .await?;
                            return finish_stop(&stopped_err, termination);
                        }
                        let (part, started) = super::tool_error::settle_error(
                            service, storage, state, call_id, after_this, context, error,
                        )
                        .await?;
                        if !started {
                            provenance = None;
                        }
                        (part, ToolSettlementKind::Failed)
                    }
                }
            }
        };

        state.tool_calls = state
            .tool_calls
            .checked_add(1)
            .ok_or(LoopError::RequestLimit)?;
        let message_provenance = match &provenance {
            Some(tool_id) => MessageProvenance::Extension {
                extension: tool_id.extension.clone(),
                visibility: north_conversations::ExtensionVisibility::Internal,
            },
            None => loop_provenance()?,
        };
        let evidence = tool_authority::evidence(call_id, provenance)?;
        let commit_wait = settlement_wait(service, context);
        commit_message_with(
            service,
            storage,
            state,
            Message::tool(vec![result]),
            message_provenance,
            evidence,
            &commit_wait,
            context,
            false,
        )
        .await?;
        let duration_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        context.record.emit(ObservationEvent::ToolSettled {
            call_id,
            status: status_kind,
            duration_ms,
        });

        if stopped_during_call || context.check().is_err() {
            let stopped_err = context.stopped();
            let (unstarted_reason, termination) = classify_stop(&stopped_err);
            settle_calls(
                service,
                storage,
                state,
                after_this,
                unstarted_reason,
                ToolSettlementKind::NotExecuted,
                context,
            )
            .await?;
            return finish_stop(&stopped_err, termination);
        }
    }
    Ok(BatchOutcome::Continue)
}

fn finish_stop(
    stopped_err: &LoopError,
    termination: RunTermination,
) -> Result<BatchOutcome, LoopError> {
    if matches!(stopped_err, LoopError::ShuttingDown) {
        Err(LoopError::ShuttingDown)
    } else {
        Ok(BatchOutcome::Stopped(termination))
    }
}

fn classify_stop(error: &LoopError) -> (&'static str, RunTermination) {
    match error {
        LoopError::DeadlineExceeded => {
            (TOOL_NOT_EXECUTED_DEADLINE, RunTermination::DeadlineExceeded)
        }
        _ => (TOOL_NOT_EXECUTED_CANCELLED, RunTermination::Cancelled),
    }
}
