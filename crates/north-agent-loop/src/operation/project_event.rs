//! Observation-event projection for the Agent Loop RAEP operation.

use super::names::{phase_name, retry_name, settlement_name};
use super::project::{project_outcome, reference, usage};
use crate::observe::{BudgetConfidence, ToolStreamKind};
use crate::wire_contract::{WireBudgetConfidence, WireEvent, WireObservation, WireToolStream};
use crate::{ObservationEvent, ObservationRecord};
use north_conversations::{ExtensionVisibility, MessageProvenance};

#[allow(
    clippy::too_many_lines,
    reason = "exhaustive projection of ObservationEvent variants"
)]
pub(super) fn project_event(record: &ObservationRecord) -> WireObservation {
    let event = match &record.event {
        ObservationEvent::PhaseChanged { phase } => WireEvent::PhaseChanged {
            phase: phase_name(*phase).to_owned(),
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
            reason: retry_name(*reason).to_owned(),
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
                MessageProvenance::Extension { .. } => "extension",
            }
            .to_owned(),
            extension: match provenance {
                MessageProvenance::Extension { extension, .. } => Some(extension.to_string()),
                _ => None,
            },
            visibility: match provenance {
                MessageProvenance::Extension { visibility, .. } => Some(
                    match visibility {
                        ExtensionVisibility::UserVisible => "user_visible",
                        ExtensionVisibility::ActivityOnly => "activity_only",
                        ExtensionVisibility::Internal => "internal",
                    }
                    .to_owned(),
                ),
                _ => None,
            },
        },
        ObservationEvent::ToolStarted { call_id, name } => WireEvent::ToolStarted {
            call_id: call_id.to_string(),
            name: name.as_str().to_owned(),
        },
        ObservationEvent::ToolProgress {
            call_id,
            stream,
            message,
        } => WireEvent::ToolProgress {
            call_id: call_id.to_string(),
            stream: match stream {
                ToolStreamKind::Stdout => WireToolStream::Stdout,
                ToolStreamKind::Stderr => WireToolStream::Stderr,
            },
            message: message.clone(),
        },
        ObservationEvent::ToolSettled {
            call_id,
            status,
            duration_ms,
        } => WireEvent::ToolSettled {
            call_id: call_id.to_string(),
            status: settlement_name(*status).to_owned(),
            duration_ms: *duration_ms,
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
        ObservationEvent::ContextBudgetUpdated {
            used_tokens,
            limit_tokens,
            remaining_tokens,
            percent_used,
            confidence,
            source,
        } => WireEvent::ContextBudgetUpdated {
            used_tokens: *used_tokens,
            limit_tokens: *limit_tokens,
            remaining_tokens: *remaining_tokens,
            percent_used: *percent_used,
            confidence: match confidence {
                BudgetConfidence::Exact => WireBudgetConfidence::Exact,
                BudgetConfidence::Estimated => WireBudgetConfidence::Estimated,
                BudgetConfidence::Unavailable => WireBudgetConfidence::Unavailable,
            },
            source: (*source).to_owned(),
        },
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
