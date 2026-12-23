//! Typed error definitions for `north-compaction`.

use north_agent_loop::ContextManagerError;
use thiserror::Error;

/// Failures produced by configuration loading, budget calculation,
/// preparation, validation, or commit of context compactions.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum CompactionError {
    /// Invalid or unreadable operator TOML configuration.
    #[error("compaction configuration error: {0}")]
    Config(String),
    /// Compaction is disabled by configuration.
    #[error("compaction is disabled")]
    Disabled,
    /// Compaction inference model binding is missing or unavailable.
    #[error("compaction model unavailable: {0}")]
    ModelUnavailable(String),
    /// Context cannot safely fit within the effective model budget.
    #[error("context budget exhausted: {0}")]
    BudgetExceeded(String),
    /// Preparation exceeded its bounded timeout.
    #[error("compaction preparation timed out")]
    TimedOut,
    /// Preparation was cancelled.
    #[error("compaction preparation cancelled")]
    Cancelled,
    /// Compaction inference returned an empty summary.
    #[error("compaction model returned an empty summary")]
    EmptySummary,
    /// Compaction inference returned malformed or disallowed content.
    #[error("invalid compaction summary: {0}")]
    InvalidSummary(String),
    /// Generated summary exceeded configured maximum bytes.
    #[error("compaction summary exceeded maximum size")]
    SummaryTooLarge,
    /// Summary failed to reduce context size meaningfully.
    #[error("compaction produced insufficient reduction")]
    InsufficientReduction,
    /// Prepared candidate no longer matches active history or config.
    #[error("compaction candidate is stale")]
    CandidateStale,
    /// Concurrent compaction or transition conflicted.
    #[error("compaction conflict")]
    Conflict,
    /// Caller lacks authority for the requested operation or conversation.
    #[error("compaction authority denied")]
    AuthorityDenied,
    /// Global or per-conversation concurrency/retention capacity exhausted.
    #[error("compaction capacity exhausted: {0}")]
    Capacity(String),
    /// Input history could not be compacted safely (e.g., no safe boundary).
    #[error("no safe compaction boundary available")]
    NoSafeBoundary,
    /// Underlying supervised inference failed.
    #[error("compaction inference failed: {0}")]
    Inference(String),
    /// Underlying conversation storage failed.
    #[error("compaction storage failed: {0}")]
    Storage(String),
    /// Compaction extension is shutting down.
    #[error("compaction extension is shutting down")]
    ShuttingDown,
}

impl From<CompactionError> for ContextManagerError {
    fn from(error: CompactionError) -> Self {
        match error {
            CompactionError::Disabled | CompactionError::ModelUnavailable(_) => {
                Self::Unavailable(error.to_string())
            }
            CompactionError::BudgetExceeded(msg) => Self::BudgetExceeded(msg),
            CompactionError::CandidateStale => Self::CandidateStale,
            CompactionError::Cancelled | CompactionError::ShuttingDown => Self::Cancelled,
            CompactionError::TimedOut => Self::TimedOut,
            CompactionError::InsufficientReduction => Self::InsufficientReduction,
            CompactionError::EmptySummary
            | CompactionError::InvalidSummary(_)
            | CompactionError::SummaryTooLarge
            | CompactionError::NoSafeBoundary => Self::InvalidResult(error.to_string()),
            CompactionError::AuthorityDenied => Self::AuthorityDenied,
            CompactionError::Conflict => Self::Conflict,
            CompactionError::Storage(msg) => Self::Storage(msg),
            CompactionError::Config(_)
            | CompactionError::Capacity(_)
            | CompactionError::Inference(_) => Self::Internal(error.to_string()),
        }
    }
}
