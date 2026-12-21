//! The typed result of one loop execution.

use north_conversations::{ContentRevision, ConversationId, MessageRef};

/// Where the run committed its result and why it terminated.
pub struct RunOutcome {
    /// Conversation the run mutated.
    pub conversation: ConversationId,
    /// Content revision after the last committed mutation.
    pub revision: ContentRevision,
    /// The last committed assistant message, when one exists.
    pub last_assistant: Option<MessageRef>,
    /// Why the run terminated.
    pub termination: RunTermination,
    /// Supervised inferences performed.
    pub inferences: u32,
    /// Tool calls executed or explicitly closed as failed.
    pub tool_calls: u32,
}

/// Known settled reason for a run that committed sufficient state.
///
/// Failures that prevent reliable execution or determination of the outcome
/// are [`crate::LoopError`] values instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RunTermination {
    /// The assistant finished normally without pending tool calls.
    Completed,
    /// The model hit its output limit.
    OutputLimit,
    /// The model refused.
    Refused,
    /// The provider's content filter stopped the model.
    ContentFiltered,
    /// The configured inference budget was exhausted.
    InferenceLimit,
    /// The configured tool-call budget was exhausted.
    ToolCallLimit,
    /// The absolute run deadline elapsed.
    DeadlineExceeded,
    /// The caller or the loop cancelled the run.
    Cancelled,
    /// An effect or commit was interrupted without a trustworthy outcome.
    Interrupted,
}
