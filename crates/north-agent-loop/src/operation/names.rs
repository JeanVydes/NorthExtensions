//! Stable operation vocabulary.
use crate::{ExecutionPhase, RetryReason, RunTermination, ToolSettlementKind};
pub(super) fn phase_name(phase: ExecutionPhase) -> &'static str {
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

pub(super) fn termination_name(value: RunTermination) -> &'static str {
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

pub(super) fn retry_name(reason: RetryReason) -> &'static str {
    match reason {
        RetryReason::RateLimited => "rate-limited",
        RetryReason::ModelOverloaded => "model-overloaded",
        RetryReason::ServerError => "server-error",
        RetryReason::Transport => "transport",
    }
}

pub(super) fn settlement_name(kind: ToolSettlementKind) -> &'static str {
    match kind {
        ToolSettlementKind::Completed => "completed",
        ToolSettlementKind::Failed => "failed",
        ToolSettlementKind::Cancelled => "cancelled",
        ToolSettlementKind::DisclosureDenied => "disclosure-denied",
        ToolSettlementKind::NotExecuted => "not-executed",
    }
}
