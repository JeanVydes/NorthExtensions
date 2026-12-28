//! Supervised streaming inference, bounded retries, correlated usage
//! accounting, and complete native assistant materialization.

mod materialize;
pub(crate) use materialize::materialize;
pub(super) use materialize::materialize_partial;

use super::tool_authority;
use crate::LoopError;
use crate::observe::ObservationEvent;
use crate::outcome::{AttemptStatus, ExecutionPhase, ExecutionUsage, InferenceAttemptRecord};
use crate::retry;
use crate::service::{LoopService, RunContext};
use norte_core::{Accumulated, FinishReason, Message, StreamEvent, Usage};
use north_inference_api::{InferenceError, InferenceRequest, InferenceResult};
use north_tools::ToolSnapshot;

/// Recoverable partial content from a cancelled or terminally failed stream.
pub(super) struct PartialAssistant {
    pub(super) accumulated: Box<Accumulated>,
    pub(super) finish: FinishReason,
}

fn save_partial(
    target: &mut Option<PartialAssistant>,
    partial: Option<Box<Accumulated>>,
    finish: FinishReason,
) {
    *target = partial.map(|accumulated| PartialAssistant {
        accumulated,
        finish,
    });
}

/// Runs one supervised streaming inference step with bounded transient retries
/// and full per-attempt usage & `ExecutionId` correlation.
#[allow(
    clippy::too_many_arguments,
    reason = "drives streaming inference against agent request builder, authority, usage ledger, and context"
)]
pub(super) async fn infer_step(
    service: &LoopService,
    build_request: impl Fn() -> InferenceRequest,
    context: &RunContext,
    authority: &ToolSnapshot,
    messages: &[Message],
    evidence: &[north_conversations::MessageEvidence],
    usage: &mut ExecutionUsage,
    partial: &mut Option<PartialAssistant>,
) -> Result<(InferenceResult, usize), LoopError> {
    let mut retry_attempt: u32 = 0;
    let mut spent = 0_u32;
    loop {
        context.check()?;
        tool_authority::authorize(messages, evidence, authority)?;
        context.record.set_phase(ExecutionPhase::Inferring);
        if retry_attempt > 0 {
            context
                .record
                .emit(ObservationEvent::RetryStarted { retry_attempt });
        }
        let attempt_ordinal =
            u32::try_from(usage.attempts.len().saturating_add(1)).unwrap_or(u32::MAX);
        let request = build_request();
        let prefix_digest = crate::projection::stable_prefix_digest(&request);
        // Keep the admission receipt alive. A cancelled owner still has to
        // cancel and settle the handle before releasing its writer and lease.
        let stream_result = service.inner.services.inference.infer_stream(request).await;
        let mut stream = match stream_result {
            Ok(stream) => stream,
            Err(InferenceError::Cancelled) => return Err(context.stopped()),
            Err(error) => {
                if let Some(next_retry) =
                    maybe_wait_retry(service, &error, retry_attempt, &mut spent, context).await?
                {
                    retry_attempt = next_retry;
                    continue;
                }
                return Err(LoopError::Inference(std::sync::Arc::new(error)));
            }
        };
        let execution_id = stream.execution().clone();
        context.record.emit(ObservationEvent::InferenceStarted {
            execution: execution_id.clone(),
            attempt: attempt_ordinal,
            retry_attempt,
        });
        let cancelled_mid_stream = drain_stream(&mut stream, context).await;
        match stream.finish().await {
            Ok(result) => {
                let record_index = usage.attempts.len();
                record_attempt(
                    usage,
                    context,
                    InferenceAttemptRecord {
                        execution: result.execution.clone(),
                        attempt: attempt_ordinal,
                        retry_attempt,
                        status: AttemptStatus::Completed,
                        usage: result.accumulated.usage.clone(),
                        committed_message: None,
                        prefix_digest,
                    },
                );
                return Ok((result, record_index));
            }
            Err(failed) => {
                if let Some(next_retry) = handle_stream_failure(
                    service,
                    failed,
                    execution_id,
                    attempt_ordinal,
                    retry_attempt,
                    prefix_digest,
                    cancelled_mid_stream,
                    &mut spent,
                    usage,
                    partial,
                    context,
                )
                .await?
                {
                    retry_attempt = next_retry;
                }
            }
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "settles usage and partial assistant state on stream failure or retry backoff stop"
)]
async fn handle_stream_failure(
    service: &LoopService,
    failed: north_inference_api::InferenceFailure,
    execution_id: north_inference_api::ExecutionId,
    attempt_ordinal: u32,
    retry_attempt: u32,
    prefix_digest: Option<norte_core::Digest>,
    cancelled_mid_stream: bool,
    spent: &mut u32,
    usage: &mut ExecutionUsage,
    partial: &mut Option<PartialAssistant>,
    context: &RunContext,
) -> Result<Option<u32>, LoopError> {
    let partial_usage = failed
        .partial
        .as_ref()
        .map_or_else(Usage::default, |acc| acc.usage.clone());
    let is_cancelled = cancelled_mid_stream || matches!(failed.error, InferenceError::Cancelled);
    record_attempt(
        usage,
        context,
        InferenceAttemptRecord {
            execution: execution_id,
            attempt: attempt_ordinal,
            retry_attempt,
            status: if is_cancelled {
                AttemptStatus::Cancelled
            } else {
                AttemptStatus::Failed
            },
            usage: partial_usage,
            committed_message: None,
            prefix_digest,
        },
    );
    if is_cancelled || context.cancellation.is_cancelled() {
        save_partial(partial, failed.partial, FinishReason::Cancelled);
        return Err(context.stopped());
    }
    match maybe_wait_retry(service, &failed.error, retry_attempt, spent, context).await {
        Ok(Some(next_retry)) => Ok(Some(next_retry)),
        Ok(None) => {
            save_partial(
                partial,
                failed.partial,
                FinishReason::Other("stream_error".into()),
            );
            Err(LoopError::Inference(std::sync::Arc::new(failed.error)))
        }
        Err(wait_err) => {
            save_partial(partial, failed.partial, FinishReason::Cancelled);
            Err(wait_err)
        }
    }
}

async fn drain_stream(
    stream: &mut north_inference_api::InferenceStream,
    context: &RunContext,
) -> bool {
    let mut cancelled_mid_stream = false;
    let mut reasoning_vis = std::collections::BTreeMap::new();
    loop {
        tokio::select! {
            biased;
            () = context.cancellation.cancelled(), if !cancelled_mid_stream => {
                cancelled_mid_stream = true;
                stream.cancel();
            }
            next = stream.next_event() => match next {
                Some(event) => emit_provisional(context, event, &mut reasoning_vis),
                None => break,
            }
        }
    }
    if stream.had_event_gap() {
        context.record.mark_stream_gap();
    }
    cancelled_mid_stream
}

fn record_attempt(
    usage: &mut ExecutionUsage,
    context: &RunContext,
    record: InferenceAttemptRecord,
) {
    usage.record(record);
    context.record.update_usage(usage);
    context.record.emit(ObservationEvent::UsageUpdated {
        total: usage.total.clone(),
    });
}

async fn maybe_wait_retry(
    service: &LoopService,
    error: &InferenceError,
    prior_retries: u32,
    spent: &mut u32,
    context: &RunContext,
) -> Result<Option<u32>, LoopError> {
    let Some(decision) = retry::classify(error, *spent, context.remaining(), &service.inner.limits)
    else {
        return Ok(None);
    };
    *spent = decision.spent;
    let next_retry = prior_retries.saturating_add(1);
    let delay_ms = u64::try_from(decision.delay.as_millis()).unwrap_or(u64::MAX);
    context.record.set_phase(ExecutionPhase::RetryWaiting);
    context.record.emit(ObservationEvent::RetryScheduled {
        retry_attempt: next_retry,
        delay_ms,
        reason: decision.reason,
    });
    tokio::select! {
        biased;
        () = context.cancellation.cancelled() => return Err(context.stopped()),
        () = tokio::time::sleep(decision.delay) => {}
    }
    Ok(Some(next_retry))
}

fn emit_provisional(
    context: &RunContext,
    event: StreamEvent,
    vis: &mut std::collections::BTreeMap<u32, norte_core::ReasoningVisibility>,
) {
    match event {
        StreamEvent::TextDelta { index, text } => {
            context
                .record
                .emit(ObservationEvent::ProvisionalTextDelta { index, text });
        }
        StreamEvent::ReasoningStart { index, visibility } => {
            vis.insert(index, visibility);
        }
        StreamEvent::ReasoningDelta { index, text } => {
            // Fail closed: expose only when start visibility is known and permitted.
            if vis
                .get(&index)
                .is_some_and(|v| north_domain::reasoning_exposed(*v))
            {
                context
                    .record
                    .emit(ObservationEvent::ProvisionalReasoningDelta { index, text });
            }
        }
        StreamEvent::ToolCallStart {
            call_id,
            name,
            index,
        } => {
            if let Ok(name) = norte_core::ToolName::new(name) {
                context
                    .record
                    .emit(ObservationEvent::ProvisionalToolCallStarted {
                        call_id,
                        name,
                        index,
                    });
            }
        }
        // Continuity fragments, raw signatures, and internal deltas are never
        // disclosed through provisional observation.
        _ => {}
    }
}
