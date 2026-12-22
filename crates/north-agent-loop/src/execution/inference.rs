//! Supervised streaming inference, bounded retries, correlated usage
//! accounting, and complete native assistant materialization.

use super::tool_authority;
use crate::LoopError;
use crate::observe::ObservationEvent;
use crate::outcome::{AttemptStatus, ExecutionPhase, ExecutionUsage, InferenceAttemptRecord};
use crate::retry;
use crate::service::{LoopService, RunContext};
use norte_core::{
    Accumulated, FinishReason, GenerationId, Message, MessageOrigin, MessageStatus, Role,
    StreamEvent, Usage,
};
use north_agents::ResolvedAgent;
use north_inference_api::{InferenceError, InferenceRequest, InferenceResult};
use north_tools::ToolSnapshot;

/// Recoverable partial assistant content captured when a stream ends due to
/// cancellation or a terminal provider/transport error.
pub(super) struct PartialAssistant {
    pub(super) accumulated: Box<Accumulated>,
    pub(super) finish: FinishReason,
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
                    },
                );
                return Ok((result, record_index));
            }
            Err(failed) => {
                let partial_usage = failed
                    .partial
                    .as_ref()
                    .map_or_else(Usage::default, |acc| acc.usage.clone());
                let is_cancelled =
                    cancelled_mid_stream || matches!(failed.error, InferenceError::Cancelled);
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
                    },
                );
                if is_cancelled || context.cancellation.is_cancelled() {
                    *partial = failed.partial.map(|accumulated| PartialAssistant {
                        accumulated,
                        finish: FinishReason::Cancelled,
                    });
                    return Err(context.stopped());
                }
                if let Some(next_retry) =
                    maybe_wait_retry(service, &failed.error, retry_attempt, &mut spent, context)
                        .await?
                {
                    retry_attempt = next_retry;
                    continue;
                }
                *partial = failed.partial.map(|accumulated| PartialAssistant {
                    accumulated,
                    finish: FinishReason::Other("stream_error".into()),
                });
                return Err(LoopError::Inference(std::sync::Arc::new(failed.error)));
            }
        }
    }
}

async fn drain_stream(
    stream: &mut north_inference_api::InferenceStream,
    context: &RunContext,
) -> bool {
    let mut cancelled_mid_stream = false;
    loop {
        tokio::select! {
            biased;
            () = context.cancellation.cancelled(), if !cancelled_mid_stream => {
                cancelled_mid_stream = true;
                stream.cancel();
            }
            next = stream.next_event() => match next {
                Some(event) => emit_provisional(context, event),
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

fn emit_provisional(context: &RunContext, event: StreamEvent) {
    match event {
        StreamEvent::TextDelta { index, text } => {
            context
                .record
                .emit(ObservationEvent::ProvisionalTextDelta { index, text });
        }
        StreamEvent::ReasoningDelta { index, text } => {
            context
                .record
                .emit(ObservationEvent::ProvisionalReasoningDelta { index, text });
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

/// Materializes the settled native assistant message without another inference.
pub(crate) fn materialize(
    accumulated: Accumulated,
    resolved: &ResolvedAgent,
) -> Result<Message, LoopError> {
    let finish = accumulated
        .finish_reason
        .ok_or(LoopError::InvalidModelResponse)?;
    let status = match finish {
        FinishReason::Length => MessageStatus::Truncated,
        FinishReason::Cancelled => MessageStatus::Interrupted,
        FinishReason::Stop
        | FinishReason::ToolCalls
        | FinishReason::ContentFilter
        | FinishReason::Refusal
        | FinishReason::Other(_) => MessageStatus::Complete,
        _ => return Err(LoopError::InvalidModelResponse),
    };
    let origin = MessageOrigin::new(
        resolved.binding().model.clone(),
        GenerationId::new(),
        finish,
        accumulated.usage,
        status,
    );
    Ok(Message::new(Role::Assistant, accumulated.parts).with_origin(origin))
}

/// Materializes recoverable partial content from a cancelled or terminally
/// failed stream with explicit `MessageStatus::Interrupted` and the real
/// termination reason, stripping continuity and unexecutable tool calls.
pub(super) fn materialize_partial(
    mut accumulated: Accumulated,
    resolved: &ResolvedAgent,
    finish: FinishReason,
) -> Message {
    accumulated.parts.retain_mut(|part| match part {
        norte_core::Part::Text(text) => {
            text.continuity = None;
            !text.text.is_empty()
        }
        norte_core::Part::Reasoning(reasoning) => {
            reasoning.continuity = None;
            !reasoning.text.is_empty()
        }
        norte_core::Part::Media(_) => true,
        _ => false,
    });
    let origin = MessageOrigin::new(
        resolved.binding().model.clone(),
        GenerationId::new(),
        finish,
        accumulated.usage,
        MessageStatus::Interrupted,
    );
    Message::new(Role::Assistant, accumulated.parts).with_origin(origin)
}
