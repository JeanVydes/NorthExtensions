//! Typed domain-to-wire projections for the Agent Loop RAEP operation.

use super::names::{phase_name, termination_name};
use crate::{
    AttemptStatus, CancelOutcome, ObservationCursor, ObservationPage, ReconciliationState,
    RemovePendingOutcome, RunOutcome, SubmitDisposition, SubmitReceipt,
};
use north_agent_loop_contract::{
    WireAttempt, WireCancel, WireObservationPage, WireOutcome, WireReceipt, WireReference,
    WireUsage,
};

pub(super) fn project_outcome(outcome: &RunOutcome) -> WireOutcome {
    WireOutcome {
        execution: outcome.execution.to_string(),
        conversation: outcome.conversation.to_string(),
        revision: outcome.revision.get(),
        last_assistant: outcome.last_assistant.map(reference),
        termination: termination_name(outcome.termination).to_owned(),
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
pub(super) fn reference(r: north_conversations::MessageRef) -> WireReference {
    WireReference {
        conversation: r.conversation_id.to_string(),
        segment: r.segment_id.to_string(),
        item: r.item_id.to_string(),
    }
}
pub(super) fn usage(u: &norte_core::Usage) -> WireUsage {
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
            }
            .to_owned(),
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
                Some(termination_name(*termination).to_owned())
            }
            _ => None,
        },
        input_id: receipt.input.to_string(),
        conversation: receipt.conversation.to_string(),
        disposition: disposition.to_owned(),
        execution,
        cancelling,
        outcome,
    }
}

pub(super) fn project_cancel(outcome: CancelOutcome) -> WireCancel {
    match outcome {
        CancelOutcome::Signalled { execution } => WireCancel {
            status: "signalled".to_owned(),
            execution: Some(execution.to_string()),
            termination: None,
        },
        CancelOutcome::AlreadyTerminal {
            execution,
            termination,
        } => WireCancel {
            status: "already-terminal".to_owned(),
            execution: Some(execution.to_string()),
            termination: Some(termination_name(termination).to_owned()),
        },
        CancelOutcome::NotFound => WireCancel {
            status: "not-found".to_owned(),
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
        termination: page
            .termination
            .map(|value| termination_name(value).to_owned()),
        total: usage(&page.usage.total),
        attempts: attempts(&page.usage),
        execution: page.execution.to_string(),
        conversation: page.conversation.to_string(),
        phase: phase_name(page.phase).to_owned(),
        earliest_cursor: page.earliest_cursor.map(ObservationCursor::get),
        next_cursor: page.next_cursor.map(ObservationCursor::get),
        gap: page.gap,
        events: page
            .events
            .iter()
            .map(super::project_event::project_event)
            .collect(),
        outcome: page.outcome.as_ref().map(project_outcome),
    }
}
