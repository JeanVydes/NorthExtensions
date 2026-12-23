//! Typed domain-to-wire projections for the Agent Loop RAEP operation.

use super::names::{phase_name, retry_name, settlement_name, termination_name};
use super::wire::{
    WireAttempt, WireCancel, WireEvent, WireObservation, WireObservationPage, WireOutcome,
    WireReceipt, WireReference, WireUsage,
};
use crate::{
    AttemptStatus, CancelOutcome, ObservationCursor, ObservationEvent, ObservationPage,
    ObservationRecord, ReconciliationState, RemovePendingOutcome, RunOutcome, SubmitDisposition,
    SubmitReceipt,
};

pub(super) fn project_outcome(outcome: &RunOutcome) -> WireOutcome {
    WireOutcome {
        execution: outcome.execution.to_string(),
        conversation: outcome.conversation.to_string(),
        revision: outcome.revision.get(),
        last_assistant: outcome.last_assistant.map(reference),
        termination: termination_name(outcome.termination),
        inferences: outcome.inferences,
        tool_calls: outcome.tool_calls,
        usage: usage(&outcome.usage.total),
        compaction_usage: has_usage(&outcome.usage.compaction_total)
            .then(|| usage(&outcome.usage.compaction_total)),
        attempts: attempts(&outcome.usage),
    }
}
fn has_usage(u: &norte_core::Usage) -> bool {
    u.input_tokens.is_some()
        || u.output_tokens.is_some()
        || u.reasoning_tokens.is_some()
        || u.cache_read_tokens.is_some()
        || u.cache_write_tokens.is_some()
        || u.audio_input_tokens.is_some()
        || u.audio_output_tokens.is_some()
        || !u.extension.is_empty()
}
fn reference(r: north_conversations::MessageRef) -> WireReference {
    WireReference {
        conversation: r.conversation_id.to_string(),
        segment: r.segment_id.to_string(),
        item: r.item_id.to_string(),
    }
}
fn usage(u: &norte_core::Usage) -> WireUsage {
    WireUsage {
        input_tokens: u.input_tokens,
        output_tokens: u.output_tokens,
        reasoning_tokens: u.reasoning_tokens,
        cache_read_tokens: u.cache_read_tokens,
        cache_write_tokens: u.cache_write_tokens,
        audio_input_tokens: u.audio_input_tokens,
        audio_output_tokens: u.audio_output_tokens,
        extension: u.extension.clone(),
    }
}
fn attempts(ledger: &crate::ExecutionUsage) -> Vec<WireAttempt> {
    ledger
        .attempts
        .iter()
        .map(|a| WireAttempt {
            execution: a.execution.as_str().to_owned(),
            attempt: a.attempt,
            retry_attempt: a.retry_attempt,
            status: match a.status {
                AttemptStatus::Completed => "completed",
                AttemptStatus::Failed => "failed",
                AttemptStatus::Cancelled => "cancelled",
            },
            usage: usage(&a.usage),
            committed_message: a.committed_message.map(reference),
        })
        .collect()
}

pub(super) fn project_receipt(receipt: &SubmitReceipt) -> WireReceipt {
    let (disposition, execution, cancelling, outcome) = match &receipt.disposition {
        SubmitDisposition::Started { execution } => {
            ("started", Some(execution.to_string()), None, None)
        }
        SubmitDisposition::Steered { active } => ("steered", Some(active.to_string()), None, None),
        SubmitDisposition::Queued { active } => {
            ("queued", active.map(|id| id.to_string()), None, None)
        }
        SubmitDisposition::Interrupting {
            cancelling,
            replacement,
        } => (
            "interrupting",
            Some(replacement.to_string()),
            Some(cancelling.to_string()),
            None,
        ),
        SubmitDisposition::Duplicate(state) => match state {
            ReconciliationState::Historical { .. } => ("duplicate-historical", None, None, None),
            ReconciliationState::Failed { execution, .. } => {
                ("duplicate-failed", Some(execution.to_string()), None, None)
            }
            ReconciliationState::Active { execution, .. } => {
                ("duplicate-active", Some(execution.to_string()), None, None)
            }
            ReconciliationState::Pending { active } => (
                "duplicate-pending",
                active.map(|id| id.to_string()),
                None,
                None,
            ),
            ReconciliationState::Committed { outcome, .. } => (
                "duplicate-committed",
                outcome.as_ref().map(|o| o.execution.to_string()),
                None,
                outcome.as_deref().map(project_outcome),
            ),
        },
    };
    WireReceipt {
        reference: match &receipt.disposition {
            SubmitDisposition::Duplicate(
                ReconciliationState::Historical { reference }
                | ReconciliationState::Failed { reference, .. }
                | ReconciliationState::Committed {
                    reference: Some(reference),
                    ..
                },
            ) => Some(self::reference(*reference)),
            _ => None,
        },
        termination: match &receipt.disposition {
            SubmitDisposition::Duplicate(ReconciliationState::Failed { termination, .. }) => {
                Some(termination_name(*termination))
            }
            _ => None,
        },
        input_id: receipt.input.to_string(),
        conversation: receipt.conversation.to_string(),
        disposition,
        execution,
        cancelling,
        outcome,
    }
}

pub(super) fn project_cancel(outcome: CancelOutcome) -> WireCancel {
    match outcome {
        CancelOutcome::Signalled { execution } => WireCancel {
            status: "signalled",
            execution: Some(execution.to_string()),
            termination: None,
        },
        CancelOutcome::AlreadyTerminal {
            execution,
            termination,
        } => WireCancel {
            status: "already-terminal",
            execution: Some(execution.to_string()),
            termination: Some(termination_name(termination)),
        },
        CancelOutcome::NotFound => WireCancel {
            status: "not-found",
            execution: None,
            termination: None,
        },
    }
}

pub(super) fn project_remove(outcome: RemovePendingOutcome) -> &'static str {
    match outcome {
        RemovePendingOutcome::Removed => "removed",
        RemovePendingOutcome::AlreadyConsumed => "already-consumed",
        RemovePendingOutcome::NotFound => "not-found",
    }
}

pub(super) fn project_page(page: &ObservationPage) -> WireObservationPage {
    WireObservationPage {
        termination: page.termination.map(termination_name),
        total: usage(&page.usage.total),
        attempts: attempts(&page.usage),
        execution: page.execution.to_string(),
        conversation: page.conversation.to_string(),
        phase: phase_name(page.phase),
        earliest_cursor: page.earliest_cursor.map(ObservationCursor::get),
        next_cursor: page.next_cursor.map(ObservationCursor::get),
        gap: page.gap,
        events: page.events.iter().map(project_event).collect(),
        outcome: page.outcome.as_ref().map(project_outcome),
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "exhaustive projection of ObservationEvent variants"
)]
fn project_event(record: &ObservationRecord) -> WireObservation {
    use north_conversations::MessageProvenance;
    let event = match &record.event {
        ObservationEvent::PhaseChanged { phase } => WireEvent::PhaseChanged {
            phase: phase_name(*phase),
        },
        ObservationEvent::InferenceStarted {
            execution,
            attempt,
            retry_attempt,
        } => WireEvent::InferenceStarted {
            execution: execution.as_str().to_owned(),
            attempt: *attempt,
            retry_attempt: *retry_attempt,
        },
        ObservationEvent::ProvisionalTextDelta { index, text } => WireEvent::ProvisionalTextDelta {
            index: *index,
            text: text.clone(),
        },
        ObservationEvent::ProvisionalReasoningDelta { index, text } => {
            WireEvent::ProvisionalReasoningDelta {
                index: *index,
                text: text.clone(),
            }
        }
        ObservationEvent::ProvisionalToolCallStarted {
            call_id,
            name,
            index,
        } => WireEvent::ProvisionalToolCallStarted {
            index: *index,
            call_id: call_id.to_string(),
            name: name.as_str().to_owned(),
        },
        ObservationEvent::RetryScheduled {
            retry_attempt,
            delay_ms,
            reason,
        } => WireEvent::RetryScheduled {
            retry_attempt: *retry_attempt,
            delay_ms: *delay_ms,
            reason: retry_name(*reason),
        },
        ObservationEvent::RetryStarted { retry_attempt } => WireEvent::RetryStarted {
            retry_attempt: *retry_attempt,
        },
        ObservationEvent::MessageCommitted {
            reference,
            provenance,
        } => WireEvent::MessageCommitted {
            reference: self::reference(*reference),
            provenance: match provenance {
                MessageProvenance::User => "user",
                MessageProvenance::Model => "model",
                MessageProvenance::Extension(_) => "extension",
            },
            extension: match provenance {
                MessageProvenance::Extension(id) => Some(id.to_string()),
                _ => None,
            },
        },
        ObservationEvent::ToolStarted { call_id, name } => WireEvent::ToolStarted {
            call_id: call_id.to_string(),
            name: name.as_str().to_owned(),
        },
        ObservationEvent::ToolProgress { call_id, message } => WireEvent::ToolProgress {
            call_id: call_id.to_string(),
            message: message.clone(),
        },
        ObservationEvent::ToolSettled { call_id, status } => WireEvent::ToolSettled {
            call_id: call_id.to_string(),
            status: settlement_name(*status),
        },
        ObservationEvent::PendingInputConsumed { input, reference } => {
            WireEvent::PendingInputConsumed {
                input: input.to_string(),
                reference: self::reference(*reference),
            }
        }
        ObservationEvent::ContextCompacted {
            from_segment,
            to_segment,
            covered_messages,
            strategy,
            compaction_usage,
        } => super::wire_event::project_compacted(
            *from_segment,
            *to_segment,
            *covered_messages,
            *strategy,
            compaction_usage.as_ref(),
        ),
        ObservationEvent::UsageUpdated { total } => WireEvent::UsageUpdated {
            total: usage(total),
        },
        ObservationEvent::Terminal { outcome } => WireEvent::Terminal {
            outcome: Box::new(project_outcome(outcome)),
        },
    };
    WireObservation {
        cursor: record.cursor.get(),
        event,
    }
}
