//! Byte accounting for entries retained inside the observation ring buffer.

use crate::observe::ObservationEvent;
use crate::outcome::InferenceAttemptRecord;
use norte_core::Usage;
use north_conversations::MessageProvenance;

/// Estimates the heap footprint of one [`Usage`] record, including dynamic
/// extension-counter keys.
fn usage_bytes(usage: &Usage) -> usize {
    usage
        .extension
        .iter()
        .fold(std::mem::size_of::<Usage>(), |acc, (key, _)| {
            acc.saturating_add(key.len().saturating_add(24))
        })
}

/// Computes the accounted size of one ring entry, including dynamic strings,
/// extension identities, usage extension maps, attempt records, and retained
/// `ToolAccess` handles.
pub(super) fn entry_bytes(base: usize, event: &ObservationEvent, has_access: bool) -> usize {
    let payload = match event {
        ObservationEvent::ProvisionalTextDelta { text, .. }
        | ObservationEvent::ProvisionalReasoningDelta { text, .. } => text.len(),
        ObservationEvent::ToolProgress { message, .. } => message.len(),
        ObservationEvent::ToolStarted { name, .. }
        | ObservationEvent::ProvisionalToolCallStarted { name, .. } => name.as_str().len(),
        ObservationEvent::InferenceStarted { execution, .. } => execution.as_str().len(),
        ObservationEvent::MessageCommitted { provenance, .. } => match provenance {
            MessageProvenance::Extension { extension, .. } => extension.as_str().len(),
            _ => 0,
        },
        ObservationEvent::ContextCompacted {
            compaction_usage, ..
        } => compaction_usage.as_ref().map_or(0, usage_bytes),
        ObservationEvent::UsageUpdated { total } => usage_bytes(total),
        ObservationEvent::Terminal { outcome } => outcome.usage.attempts.iter().fold(
            std::mem::size_of::<crate::outcome::RunOutcome>()
                .saturating_add(usage_bytes(&outcome.usage.total))
                .saturating_add(usage_bytes(&outcome.usage.compaction_total)),
            |acc, attempt| {
                acc.saturating_add(std::mem::size_of::<InferenceAttemptRecord>())
                    .saturating_add(attempt.execution.as_str().len())
                    .saturating_add(usage_bytes(&attempt.usage))
            },
        ),
        ObservationEvent::PhaseChanged { .. }
        | ObservationEvent::RetryScheduled { .. }
        | ObservationEvent::RetryStarted { .. }
        | ObservationEvent::ToolSettled { .. }
        | ObservationEvent::ContextBudgetUpdated { .. }
        | ObservationEvent::PendingInputConsumed { .. } => 0,
    };
    let access_bytes = if has_access { 128 } else { 0 };
    base.saturating_add(access_bytes).saturating_add(payload)
}
