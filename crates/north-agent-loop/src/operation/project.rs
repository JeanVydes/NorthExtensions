//! Typed domain-to-wire projections for the Agent Loop RAEP operation.

use super::wire::{
    WireAttempt, WireCancel, WireObservation, WireObservationPage, WireOutcome, WireReceipt,
    WireReference,
};
use crate::{
    AttemptStatus, CancelOutcome, ExecutionPhase, ObservationCursor, ObservationEvent,
    ObservationPage, ObservationRecord, ReconciliationState, RemovePendingOutcome, RetryReason,
    RunOutcome, RunTermination, SubmitDisposition, SubmitReceipt, ToolSettlementKind,
};

pub(super) fn project_outcome(outcome: &RunOutcome) -> WireOutcome {
    WireOutcome {
        execution: outcome.execution.to_string(),
        conversation: outcome.conversation.to_string(),
        revision: outcome.revision.get(),
        last_assistant: outcome.last_assistant.map(|reference| WireReference {
            conversation: reference.conversation_id.to_string(),
            segment: reference.segment_id.to_string(),
            item: reference.item_id.to_string(),
        }),
        termination: termination_name(outcome.termination),
        inferences: outcome.inferences,
        tool_calls: outcome.tool_calls,
        input_tokens: outcome.usage.total.input_tokens,
        output_tokens: outcome.usage.total.output_tokens,
        attempts: outcome
            .usage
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
                input_tokens: a.usage.input_tokens,
                output_tokens: a.usage.output_tokens,
            })
            .collect(),
    }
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

fn project_event(record: &ObservationRecord) -> WireObservation {
    let (event, detail) = match &record.event {
        ObservationEvent::PhaseChanged { phase } => {
            ("phase-changed", Some(phase_name(*phase).to_owned()))
        }
        ObservationEvent::InferenceStarted { execution, .. } => {
            ("inference-started", Some(execution.as_str().to_owned()))
        }
        ObservationEvent::ProvisionalTextDelta { text, .. } => {
            ("provisional-text-delta", Some(text.clone()))
        }
        ObservationEvent::ProvisionalReasoningDelta { text, .. } => {
            ("provisional-reasoning-delta", Some(text.clone()))
        }
        ObservationEvent::ProvisionalToolCallStarted { name, .. } => (
            "provisional-tool-call-started",
            Some(name.as_str().to_owned()),
        ),
        ObservationEvent::RetryScheduled { reason, .. } => {
            ("retry-scheduled", Some(retry_name(*reason).to_owned()))
        }
        ObservationEvent::RetryStarted { .. } => ("retry-started", None),
        ObservationEvent::MessageCommitted { reference, .. } => {
            ("message-committed", Some(reference.item_id.to_string()))
        }
        ObservationEvent::ToolStarted { name, .. } => {
            ("tool-started", Some(name.as_str().to_owned()))
        }
        ObservationEvent::ToolProgress { message, .. } => ("tool-progress", Some(message.clone())),
        ObservationEvent::ToolSettled { status, .. } => {
            ("tool-settled", Some(settlement_name(*status).to_owned()))
        }
        ObservationEvent::PendingInputConsumed { input, .. } => {
            ("pending-input-consumed", Some(input.to_string()))
        }
        ObservationEvent::UsageUpdated { .. } => ("usage-updated", None),
        ObservationEvent::Terminal { outcome } => (
            "terminal",
            Some(termination_name(outcome.termination).to_owned()),
        ),
    };
    WireObservation {
        cursor: record.cursor.get(),
        event,
        detail,
    }
}

fn phase_name(phase: ExecutionPhase) -> &'static str {
    match phase {
        ExecutionPhase::Pending => "pending",
        ExecutionPhase::Admitted => "admitted",
        ExecutionPhase::Loading => "loading",
        ExecutionPhase::Recovering => "recovering",
        ExecutionPhase::Preparing => "preparing",
        ExecutionPhase::Inferring => "inferring",
        ExecutionPhase::ExecutingTools => "executing-tools",
        ExecutionPhase::RetryWaiting => "retry-waiting",
        ExecutionPhase::Settling => "settling",
        ExecutionPhase::Terminal => "terminal",
    }
}

fn termination_name(value: RunTermination) -> &'static str {
    match value {
        RunTermination::Completed => "completed",
        RunTermination::OutputLimit => "output-limit",
        RunTermination::Refused => "refused",
        RunTermination::ContentFiltered => "content-filtered",
        RunTermination::InferenceLimit => "inference-limit",
        RunTermination::ToolCallLimit => "tool-call-limit",
        RunTermination::HistoryLimit => "history-limit",
        RunTermination::DeadlineExceeded => "deadline-exceeded",
        RunTermination::Cancelled => "cancelled",
        RunTermination::Interrupted => "interrupted",
        RunTermination::Failed => "failed",
    }
}

fn retry_name(reason: RetryReason) -> &'static str {
    match reason {
        RetryReason::RateLimited => "rate-limited",
        RetryReason::ModelOverloaded => "model-overloaded",
        RetryReason::ServerError => "server-error",
        RetryReason::Transport => "transport",
    }
}

fn settlement_name(kind: ToolSettlementKind) -> &'static str {
    match kind {
        ToolSettlementKind::Completed => "completed",
        ToolSettlementKind::Failed => "failed",
        ToolSettlementKind::Cancelled => "cancelled",
        ToolSettlementKind::DisclosureDenied => "disclosure-denied",
        ToolSettlementKind::NotExecuted => "not-executed",
    }
}
