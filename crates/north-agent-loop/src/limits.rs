//! Validated operational limits owned by the loop.
//!
//! Every value has an explicit finite upper bound. An operator setting is
//! never silently clamped: a value outside its range is a configuration
//! error.

use norte_core::StreamLimits;
use std::num::{NonZeroU32, NonZeroUsize};
use std::time::Duration;

/// Operational limits of one loop instance.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LoopLimits {
    pub(crate) max_concurrent_runs: NonZeroUsize,
    pub(crate) max_inferences: NonZeroU32,
    pub(crate) max_tool_calls: NonZeroU32,
    pub(crate) timeout: Duration,
    pub(crate) writer_wait: Duration,
    pub(crate) page_size: NonZeroUsize,
    pub(crate) max_messages: NonZeroUsize,
    pub(crate) max_history_bytes: NonZeroUsize,
    pub(crate) max_part_bytes: NonZeroUsize,
    pub(crate) max_total_bytes: NonZeroUsize,
    pub(crate) max_parts: NonZeroUsize,
    pub(crate) max_continuity_bytes: NonZeroUsize,
    pub(crate) max_tool_output_bytes: NonZeroUsize,
    pub(crate) max_total_tool_output_bytes: NonZeroUsize,
    pub(crate) max_tool_output_parts: NonZeroUsize,
}

/// A limit is outside its accepted range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InvalidLimit;

impl LoopLimits {
    /// Largest accepted concurrent runs.
    pub(crate) const RUNS_MAX: usize = 1_024;
    /// Largest accepted inferences per run.
    pub(crate) const INFERENCES_MAX: u32 = 1_000;
    /// Largest accepted tool calls per run.
    pub(crate) const TOOL_CALLS_MAX: u32 = 10_000;
    /// Largest accepted run deadline.
    pub(crate) const TIMEOUT_MAX: Duration = Duration::from_secs(24 * 60 * 60);
    /// Largest accepted writer wait.
    pub(crate) const WRITER_WAIT_MAX: Duration = Duration::from_secs(60 * 60);
    /// Largest accepted message count.
    pub(crate) const MESSAGES_MAX: usize = 1_000_000;
    /// Largest accepted aggregate history size.
    pub(crate) const HISTORY_BYTES_MAX: usize = 1024 * 1024 * 1024;
    /// Largest accepted single-part inference bound.
    pub(crate) const PART_BYTES_MAX: usize = 64 * 1024 * 1024;
    /// Largest accepted aggregate inference bound.
    pub(crate) const TOTAL_BYTES_MAX: usize = 256 * 1024 * 1024;
    /// Largest accepted inference part count.
    pub(crate) const PARTS_MAX: usize = 65_536;
    /// Largest accepted continuity bound.
    pub(crate) const CONTINUITY_BYTES_MAX: usize = 64 * 1024 * 1024;
    /// Largest accepted single tool output.
    pub(crate) const TOOL_OUTPUT_BYTES_MAX: usize = 16 * 1024 * 1024;
    /// Largest accepted aggregate tool output.
    pub(crate) const TOTAL_TOOL_OUTPUT_BYTES_MAX: usize = 64 * 1024 * 1024;
    /// Largest accepted tool output part count.
    pub(crate) const TOOL_OUTPUT_PARTS_MAX: usize = 4_096;

    /// Validates every bound and the cross-field ordering.
    pub(crate) fn validate(self) -> Result<Self, InvalidLimit> {
        let runs = self.max_concurrent_runs.get();
        let messages = self.max_messages.get();
        let history = self.max_history_bytes.get();
        let part = self.max_part_bytes.get();
        let total = self.max_total_bytes.get();
        let parts = self.max_parts.get();
        let continuity = self.max_continuity_bytes.get();
        let output = self.max_tool_output_bytes.get();
        let output_total = self.max_total_tool_output_bytes.get();
        let output_parts = self.max_tool_output_parts.get();
        let valid = runs <= Self::RUNS_MAX
            && self.max_inferences.get() <= Self::INFERENCES_MAX
            && self.max_tool_calls.get() <= Self::TOOL_CALLS_MAX
            && !self.timeout.is_zero()
            && self.timeout <= Self::TIMEOUT_MAX
            && !self.writer_wait.is_zero()
            && self.writer_wait <= Self::WRITER_WAIT_MAX
            && self.writer_wait <= self.timeout
            && self.page_size.get() <= north_conversations::PageLimit::MAX
            && messages <= Self::MESSAGES_MAX
            && history <= Self::HISTORY_BYTES_MAX
            && part <= Self::PART_BYTES_MAX
            && total <= Self::TOTAL_BYTES_MAX
            && part <= total
            && parts <= Self::PARTS_MAX
            && continuity <= Self::CONTINUITY_BYTES_MAX
            && continuity <= total
            && output <= Self::TOOL_OUTPUT_BYTES_MAX
            && output_total <= Self::TOTAL_TOOL_OUTPUT_BYTES_MAX
            && output <= output_total
            && output_parts <= Self::TOOL_OUTPUT_PARTS_MAX;
        if valid { Ok(self) } else { Err(InvalidLimit) }
    }

    /// Native request stream limits derived from the same bounds.
    pub(crate) fn stream_limits(self) -> StreamLimits {
        StreamLimits {
            max_part_bytes: self.max_part_bytes.get(),
            max_total_bytes: self.max_total_bytes.get(),
            max_parts: self.max_parts.get(),
            max_continuity_bytes: self.max_continuity_bytes.get(),
        }
    }
}
