//! Safe static error mapping for `north-compaction` wire failures.

use crate::error::CompactionError;

/// Maps internal errors to fixed safe wire diagnostics (never leaking paths,
/// prompts, URLs, or upstream provider payloads).
pub(super) fn safe_wire_error(err: &CompactionError) -> &'static str {
    match err {
        CompactionError::Disabled => "compaction disabled",
        CompactionError::ModelUnavailable(_) => "compaction model unavailable",
        CompactionError::BudgetExceeded(_) => "context budget exhausted",
        CompactionError::TimedOut => "compaction timed out",
        CompactionError::Cancelled | CompactionError::ShuttingDown => "compaction cancelled",
        CompactionError::EmptySummary => "empty compaction summary",
        CompactionError::InvalidSummary(_) => "invalid compaction summary",
        CompactionError::SummaryTooLarge => "compaction summary too large",
        CompactionError::InsufficientReduction => "insufficient compaction reduction",
        CompactionError::CandidateStale => "compaction candidate stale",
        CompactionError::Conflict => "compaction conflict",
        CompactionError::AuthorityDenied => "compaction authority denied",
        CompactionError::Capacity(_) => "compaction capacity exhausted",
        CompactionError::NoSafeBoundary => "no safe compaction boundary",
        CompactionError::Inference(_) => "compaction inference failed",
        CompactionError::Storage(_) => "compaction storage failed",
        CompactionError::Config(_) => "compaction configuration error",
    }
}
