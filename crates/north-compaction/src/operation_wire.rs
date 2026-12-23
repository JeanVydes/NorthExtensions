//! Typed RAEP wire DTOs and safe static error mapping for `north-compaction`.

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Schemars generates the wire schema for typed boundary DTOs"
)]

use crate::error::CompactionError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Wire request for `north.compaction.compact`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompactWireInput {
    /// Target conversation identifier.
    pub conversation: String,
}

/// Wire response for `north.compaction.compact`.
#[derive(Serialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CompactWireOutput {
    /// Transition committed atomically on an idle conversation.
    Applied {
        /// Target conversation identifier.
        conversation: String,
        /// Predecessor segment identifier.
        from_segment: String,
        /// Newly committed successor segment identifier.
        to_segment: String,
        /// Number of leading messages replaced.
        covered_prefix_len: usize,
    },
    /// Conversation writer is busy; validated candidate is queued for next turn boundary.
    Prepared {
        /// Target conversation identifier.
        conversation: String,
        /// Pre-allocated successor segment identifier.
        successor: String,
        /// Number of leading messages covered.
        covered_prefix_len: usize,
    },
}

/// Wire request for `north.compaction.status`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatusWireInput {}

/// Prompt-free wire response for `north.compaction.status`.
#[derive(Serialize, JsonSchema)]
pub struct StatusWireOutput {
    /// Total preparations started.
    pub preparations_started: u64,
    /// Total candidates validated and ready.
    pub candidates_ready: u64,
    /// Total candidates invalidated.
    pub candidates_invalidated: u64,
    /// Total transitions committed.
    pub compactions_applied: u64,
    /// Total fallbacks executed.
    pub fallbacks_executed: u64,
    /// Total failed attempts.
    pub failures: u64,
    /// Currently active background preparations.
    pub active_preparations: usize,
    /// Currently retained candidates.
    pub retained_candidates: usize,
    /// Currently retained candidate bytes.
    pub retained_bytes: usize,
    /// Cumulative compaction input tokens.
    pub compaction_input_tokens: Option<u64>,
    /// Cumulative compaction output tokens.
    pub compaction_output_tokens: Option<u64>,
}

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
