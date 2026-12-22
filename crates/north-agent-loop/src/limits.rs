//! Validated operational limits and fail-closed authority policy owned by the loop.
//!
//! Every value has an explicit finite upper bound. An operator setting is
//! never silently clamped: a value outside its range is a configuration
//! error.

use norte_core::StreamLimits;
use north_conversations::ConversationId;
use north_extension_api::ExtensionId;
use std::collections::{BTreeMap, BTreeSet};
use std::num::{NonZeroU32, NonZeroUsize};
use std::time::Duration;

/// Conversation grant assigned to one authenticated external extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ConversationGrant {
    /// Authorized for any conversation in this instance.
    All,
    /// Authorized strictly for these specific conversations.
    Specific(BTreeSet<ConversationId>),
}

/// Fail-closed operator authority policy for extension consumers of the loop.
///
/// By default, no extension may impersonate a human user through
/// `AgentLoopContract`, and no extension may deliver external inputs into any
/// conversation unless explicitly granted in `north.agent-loop`'s `config.toml`.
#[derive(Clone, Debug, Default)]
pub(crate) struct AuthorityPolicy {
    pub(crate) interactive_extensions: BTreeSet<ExtensionId>,
    pub(crate) external_inputs: BTreeMap<ExtensionId, ConversationGrant>,
}

impl AuthorityPolicy {
    /// Whether `extension` is explicitly authorized to act as an interactive
    /// human-user bridge on `AgentLoopContract`.
    pub(crate) fn allows_interactive(&self, extension: &ExtensionId) -> bool {
        self.interactive_extensions.contains(extension)
    }

    /// Whether `extension` is explicitly authorized to deliver external input
    /// to `conversation`.
    pub(crate) fn allows_external(
        &self,
        extension: &ExtensionId,
        conversation: ConversationId,
    ) -> bool {
        match self.external_inputs.get(extension) {
            Some(ConversationGrant::All) => true,
            Some(ConversationGrant::Specific(allowed)) => allowed.contains(&conversation),
            None => false,
        }
    }
}

/// Operational limits of one loop instance.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LoopLimits {
    pub(crate) max_concurrent_runs: NonZeroUsize,
    pub(crate) max_inferences: NonZeroU32,
    pub(crate) max_tool_calls: NonZeroU32,
    pub(crate) timeout: Duration,
    pub(crate) writer_wait: Duration,
    pub(crate) settlement_timeout: Duration,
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
    pub(crate) max_pending_per_conversation: NonZeroUsize,
    pub(crate) max_total_pending: NonZeroUsize,
    pub(crate) max_retained_executions: NonZeroUsize,
    pub(crate) max_observations_per_execution: NonZeroUsize,
    pub(crate) max_observation_bytes: NonZeroUsize,
    pub(crate) max_retries: u32,
    pub(crate) retry_base_delay: Duration,
    pub(crate) retry_max_delay: Duration,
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
    pub(crate) const TIMEOUT_MAX: Duration = Duration::from_hours(24);
    /// Largest accepted writer wait.
    pub(crate) const WRITER_WAIT_MAX: Duration = Duration::from_hours(1);
    /// Largest accepted settlement timeout.
    pub(crate) const SETTLEMENT_TIMEOUT_MAX: Duration = Duration::from_mins(5);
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
    /// Largest accepted pending queue per conversation.
    pub(crate) const PENDING_PER_CONVERSATION_MAX: usize = 1_024;
    /// Largest accepted global pending queue across conversations.
    pub(crate) const TOTAL_PENDING_MAX: usize = 16_384;
    /// Largest accepted retained terminal execution entries.
    pub(crate) const RETAINED_EXECUTIONS_MAX: usize = 8_192;
    /// Largest accepted retained observation events per execution.
    pub(crate) const OBSERVATIONS_PER_EXECUTION_MAX: usize = 8_192;
    /// Smallest accepted retained observation byte budget per execution.
    pub(crate) const OBSERVATION_BYTES_MIN: usize = 256;
    /// Largest accepted retained observation byte budget per execution.
    pub(crate) const OBSERVATION_BYTES_MAX: usize = 16 * 1024 * 1024;
    /// Largest accepted transient retry count per inference step.
    pub(crate) const RETRIES_MAX: u32 = 10;
    /// Largest accepted retry base delay.
    pub(crate) const RETRY_BASE_DELAY_MAX: Duration = Duration::from_secs(60);
    /// Largest accepted retry maximum delay.
    pub(crate) const RETRY_MAX_DELAY_MAX: Duration = Duration::from_mins(5);

    /// Validates every bound and cross-field ordering invariant.
    pub(crate) fn validate(self) -> Result<Self, InvalidLimit> {
        let core_ok = self.max_concurrent_runs.get() <= Self::RUNS_MAX
            && self.max_inferences.get() <= Self::INFERENCES_MAX
            && self.max_tool_calls.get() <= Self::TOOL_CALLS_MAX
            && !self.timeout.is_zero()
            && self.timeout <= Self::TIMEOUT_MAX
            && !self.writer_wait.is_zero()
            && self.writer_wait <= Self::WRITER_WAIT_MAX
            && self.writer_wait <= self.timeout
            && !self.settlement_timeout.is_zero()
            && self.settlement_timeout <= Self::SETTLEMENT_TIMEOUT_MAX
            && self.settlement_timeout <= self.writer_wait;
        let payload_ok = self.page_size.get() <= north_conversations::PageLimit::MAX
            && self.max_messages.get() <= Self::MESSAGES_MAX
            && self.max_history_bytes.get() <= Self::HISTORY_BYTES_MAX
            && self.max_part_bytes.get() <= Self::PART_BYTES_MAX
            && self.max_total_bytes.get() <= Self::TOTAL_BYTES_MAX
            && self.max_part_bytes.get() <= self.max_total_bytes.get()
            && self.max_parts.get() <= Self::PARTS_MAX
            && self.max_continuity_bytes.get() <= Self::CONTINUITY_BYTES_MAX
            && self.max_continuity_bytes.get() <= self.max_total_bytes.get()
            && self.max_tool_output_bytes.get() <= Self::TOOL_OUTPUT_BYTES_MAX
            && self.max_total_tool_output_bytes.get() <= Self::TOTAL_TOOL_OUTPUT_BYTES_MAX
            && self.max_tool_output_bytes.get() <= self.max_total_tool_output_bytes.get()
            && self.max_tool_output_parts.get() <= Self::TOOL_OUTPUT_PARTS_MAX;
        let lifecycle_ok = self.max_pending_per_conversation.get()
            <= Self::PENDING_PER_CONVERSATION_MAX
            && self.max_total_pending.get() <= Self::TOTAL_PENDING_MAX
            && self.max_pending_per_conversation.get() <= self.max_total_pending.get()
            && self.max_retained_executions.get() <= Self::RETAINED_EXECUTIONS_MAX
            && self.max_observations_per_execution.get() <= Self::OBSERVATIONS_PER_EXECUTION_MAX
            && self.max_observation_bytes.get() >= Self::OBSERVATION_BYTES_MIN
            && self.max_observation_bytes.get() <= Self::OBSERVATION_BYTES_MAX
            && self.max_retries <= Self::RETRIES_MAX
            && !self.retry_base_delay.is_zero()
            && self.retry_base_delay <= Self::RETRY_BASE_DELAY_MAX
            && !self.retry_max_delay.is_zero()
            && self.retry_max_delay <= Self::RETRY_MAX_DELAY_MAX
            && self.retry_base_delay <= self.retry_max_delay;
        if core_ok && payload_ok && lifecycle_ok {
            Ok(self)
        } else {
            Err(InvalidLimit)
        }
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
