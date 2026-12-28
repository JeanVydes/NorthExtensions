//! Unified interactive and external input requests, delivery policies, and
//! control outcomes.

#[cfg(feature = "native")]
use crate::LoopError;
use crate::identity::{InputId, LoopExecutionId};
use crate::outcome::{ExecutionPhase, RunOutcome, RunTermination};
use norte_core::Message;
#[cfg(feature = "native")]
use norte_core::{Part, Role};
use north_agents::AgentId;
use north_conversations::{ConversationId, ItemId, MessageRef, OperationId};

/// How a submitted input interacts with any currently active execution on the
/// target conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeliveryPolicy {
    /// Start a fresh execution when the conversation is idle; if the
    /// conversation already has an active execution, queue behind it to run
    /// after completion when [`WakePolicy::WakeIfIdle`] is set, or reject with
    /// capacity/busy semantics if [`WakePolicy::None`].
    Submit,
    /// Inject at the next valid transcript boundary of an active execution
    /// (after any committed tool batch or before terminal finalization); when
    /// idle, start a fresh execution if [`WakePolicy::WakeIfIdle`] or hold in
    /// pending if [`WakePolicy::None`].
    Steer,
    /// Queue for a subsequent execution after the active execution settles;
    /// when idle, start immediately if [`WakePolicy::WakeIfIdle`] or hold if
    /// [`WakePolicy::None`].
    Enqueue,
    /// Cancel any active execution, wait for its bounded settlement and writer
    /// release, and run a replacement execution with this input.
    Interrupt,
}

/// Whether an input should wake an idle conversation into a new execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WakePolicy {
    /// Do not start a new execution if the conversation is idle; hold pending
    /// until another execution consumes or drains it.
    None,
    /// Start a fresh execution immediately if the conversation is idle (or
    /// immediately after the active execution reaches its terminal boundary).
    WakeIfIdle,
}

/// Canonical human/user interactive submission to the Agent Loop.
#[derive(Clone, Debug)]
pub struct SubmitRequest {
    /// Existing conversation selected by the caller.
    pub conversation: ConversationId,
    /// Explicit agent identity; `None` uses the registry default.
    pub agent: Option<AgentId>,
    /// Optional per-request model override (separate provider/model or alias).
    pub model_override: Option<north_inference_api::ModelSelection>,
    /// Optional per-request reasoning override.
    pub reasoning_override: Option<norte_core::ReasoningRequest>,
    /// Stable input identity for deduplication, reconciliation, and removal.
    pub input: InputId,
    /// Stable identity of the conversation append operation.
    pub operation: OperationId,
    /// Stable identity of the committed message item.
    pub item: ItemId,
    /// Complete native user message (text and/or media parts).
    pub message: Message,
    /// How this input interacts with active execution on the conversation.
    pub delivery: DeliveryPolicy,
    /// Whether this input wakes an idle conversation.
    pub wake: WakePolicy,
}

/// Authenticated extension-originated input delivered through
/// [`crate::ExternalInputContract`].
///
/// Contains no caller-supplied provenance or extension identity: the host-bound
/// service handle stamps `MessageProvenance::Extension(authenticated_id)`
/// automatically while preserving native `Role::User`.
#[derive(Clone, Debug)]
pub struct ExternalInputRequest {
    /// Existing target conversation.
    pub conversation: ConversationId,
    /// Explicit agent identity; `None` uses the registry default.
    pub agent: Option<AgentId>,
    /// Stable input identity for deduplication, reconciliation, and removal.
    pub input: InputId,
    /// Stable identity of the conversation append operation.
    pub operation: OperationId,
    /// Stable identity of the committed message item.
    pub item: ItemId,
    /// Complete native `Role::User` message (text and/or media parts).
    pub message: Message,
    /// How this input interacts with active execution on the conversation.
    pub delivery: DeliveryPolicy,
    /// Whether this input wakes an idle conversation.
    pub wake: WakePolicy,
}

/// Receipt returned immediately upon admitting an interactive or external
/// input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubmitReceipt {
    /// Input identifier echoed from the request.
    pub input: InputId,
    /// Target conversation.
    pub conversation: ConversationId,
    /// Exact admission or reconciliation disposition.
    pub disposition: SubmitDisposition,
}

/// Exact admission or deduplication outcome of a submitted input.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SubmitDisposition {
    /// A fresh execution was started immediately.
    Started {
        /// Newly admitted execution identifier.
        execution: LoopExecutionId,
    },
    /// Accepted as steering for the currently active execution.
    Steered {
        /// Active execution that will consume this input at a valid boundary.
        active: LoopExecutionId,
    },
    /// Enqueued in the conversation's bounded pending queue.
    Queued {
        /// Active execution currently running on the conversation, if any.
        active: Option<LoopExecutionId>,
    },
    /// Active execution cancellation has been requested and this input is
    /// scheduled as its interrupting replacement.
    Interrupting {
        /// Active execution being cancelled and settled.
        cancelling: LoopExecutionId,
        /// Replacement execution identifier that will run after settlement.
        replacement: LoopExecutionId,
    },
    /// An input with this identity was already admitted or committed; no
    /// duplicate work was created.
    Duplicate(ReconciliationState),
}

/// Reconciled state of a previously submitted [`InputId`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReconciliationState {
    /// The message survived its execution's retention window.
    Historical {
        /// Durable reference without a retained execution result.
        reference: MessageRef,
    },
    /// Committed input whose retained execution settled with an error.
    Failed {
        /// Original execution, available through observation and await.
        execution: LoopExecutionId,
        /// Terminal failure classification.
        termination: crate::RunTermination,
        /// Durable input reference.
        reference: MessageRef,
    },
    /// The input is currently executing.
    Active {
        /// Active execution identifier.
        execution: LoopExecutionId,
        /// Current lifecycle phase.
        phase: ExecutionPhase,
    },
    /// The input is currently queued awaiting a boundary or idle wake.
    Pending {
        /// Active execution ahead of this input, if any.
        active: Option<LoopExecutionId>,
    },
    /// The input was already committed (and its execution finished, when
    /// retained).
    Committed {
        /// Committed conversation message reference, when known.
        reference: Option<MessageRef>,
        /// Retained terminal outcome of its execution, when available.
        outcome: Option<Box<RunOutcome>>,
    },
}

/// Target of an explicit cancellation request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CancelTarget {
    /// Cancel one specific execution. Stale identifiers never cancel newer
    /// executions on the same conversation.
    Execution(LoopExecutionId),
    /// Cancel whichever execution is currently active on this conversation.
    ActiveConversation(ConversationId),
}

/// Result of an explicit cancellation request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CancelOutcome {
    /// Cancellation was signalled to the active execution.
    Signalled {
        /// Execution that received the cancellation signal.
        execution: LoopExecutionId,
    },
    /// The targeted execution had already reached terminal state.
    AlreadyTerminal {
        /// Targeted execution identifier.
        execution: LoopExecutionId,
        /// Settled terminal reason.
        termination: RunTermination,
    },
    /// No matching active or retained execution was found.
    NotFound,
}

/// Result of removing an unconsumed pending input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RemovePendingOutcome {
    /// The pending input was removed before consumption.
    Removed,
    /// The input was already consumed by an execution and could not be removed.
    AlreadyConsumed,
    /// No pending or recent input with this identity exists for the caller.
    NotFound,
}

#[cfg(feature = "native")]
pub(crate) const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;
#[cfg(feature = "native")]
pub(crate) const MAX_PARTS: usize = 64;

#[cfg(feature = "native")]
pub(crate) fn validate_user_message(message: &Message) -> Result<(), LoopError> {
    if message.role != Role::User || message.origin.is_some() {
        return Err(LoopError::InvalidInput);
    }
    if message.parts.is_empty() || message.parts.len() > MAX_PARTS {
        return Err(LoopError::InvalidInput);
    }
    let mut bytes = 0usize;
    for part in &message.parts {
        let size = match part {
            Part::Text(text) => text.text.len(),
            Part::Media(media) => match &media.source {
                norte_core::MediaSource::Inline(data) => data.len(),
                norte_core::MediaSource::Url(url) => url.len(),
                _ => 0,
            },
            _ => return Err(LoopError::InvalidInput),
        };
        bytes = bytes.saturating_add(size);
        if bytes > MAX_INPUT_BYTES {
            return Err(LoopError::InvalidInput);
        }
    }
    let mut has_content = false;
    for part in &message.parts {
        match part {
            Part::Text(text) => {
                if text.continuity.is_some() {
                    return Err(LoopError::InvalidInput);
                }
                if !text.text.trim().is_empty() {
                    has_content = true;
                }
            }
            Part::Media(_) => has_content = true,
            _ => return Err(LoopError::InvalidInput),
        }
    }
    if has_content {
        Ok(())
    } else {
        Err(LoopError::InvalidInput)
    }
}

#[cfg(feature = "native")]
pub(crate) fn validate_policy(delivery: DeliveryPolicy, wake: WakePolicy) -> Result<(), LoopError> {
    match (delivery, wake) {
        (DeliveryPolicy::Interrupt | DeliveryPolicy::Submit, WakePolicy::None) => {
            Err(LoopError::InvalidDeliveryPolicy)
        }
        _ => Ok(()),
    }
}
