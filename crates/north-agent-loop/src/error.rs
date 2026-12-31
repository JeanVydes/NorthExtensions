//! Typed failures of the agent loop.
//!
//! `Debug` is category-only: messages, instructions, tool arguments, provider
//! payloads and executor diagnostics are never printed.

use std::fmt;
use std::sync::Arc;
use thiserror::Error;

/// One loop execution, control action, or the loop service failed.
#[derive(Clone, Error)]
#[non_exhaustive]
pub enum LoopError {
    /// The request or its native message is not a valid user input.
    #[error("invalid run input")]
    InvalidInput,
    /// The combination of delivery policy, wake policy, and conversation state
    /// is invalid.
    #[error("invalid delivery policy")]
    InvalidDeliveryPolicy,
    /// A previously admitted `InputId` was reused with semantically different
    /// content, provenance, agent, identity, or delivery/wake policy.
    #[error("input identity reused with conflicting content or policy")]
    InputConflict,
    /// The caller is not authorized to perform this action or deliver to the
    /// target conversation.
    #[error("caller is not authorized")]
    Unauthorized,
    /// The requested agent identity is not registered.
    #[error("unknown agent")]
    UnknownAgent,
    /// No default agent is configured.
    #[error("no default agent")]
    MissingDefaultAgent,
    /// The conversation identity does not exist.
    #[error("conversation not found")]
    ConversationNotFound,
    /// The requested execution identifier is unknown or has been evicted.
    #[error("execution not found")]
    ExecutionNotFound,
    /// The conversation storage is unavailable or corrupt.
    #[error("conversation unavailable")]
    ConversationUnavailable,
    /// The initial user-message operation was already committed with conflicting
    /// state.
    #[error("initial submission was already committed")]
    AlreadySubmitted,
    /// The committed history violates native message invariants.
    #[error("invalid conversation history")]
    InvalidHistory,
    /// The settled model response is malformed or lacks a terminal reason.
    #[error("invalid model response")]
    InvalidModelResponse,
    /// The model repeated a tool-call identifier.
    #[error("duplicate tool call")]
    DuplicateToolCall,
    /// A requested tool is not in the effective snapshot.
    #[error("tool unavailable")]
    ToolUnavailable,
    /// Tool output was not authorized for model disclosure.
    #[error("tool disclosure denied")]
    DisclosureDenied,
    /// The completed inference could not produce continuity evidence.
    #[error("continuity evidence unavailable")]
    ContinuityEvidence(#[source] Arc<north_inference_api::EvidenceError>),
    /// The configured history bound was exhausted.
    #[error("history limit exceeded")]
    HistoryLimit,
    /// The configured request bound was exhausted.
    #[error("request limit exceeded")]
    RequestLimit,
    /// Active execution capacity is exhausted.
    #[error("loop capacity exhausted")]
    Capacity,
    /// Per-conversation or global pending input capacity is exhausted.
    #[error("pending input queue full")]
    PendingQueueFull,
    /// The loop is shutting down.
    #[error("agent loop is shutting down")]
    ShuttingDown,
    /// The execution was cancelled.
    #[error("agent loop run cancelled")]
    Cancelled,
    /// The absolute run deadline elapsed.
    #[error("agent loop deadline exceeded")]
    DeadlineExceeded,
    /// A commit, settlement, or external effect has an unknown outcome.
    #[error("agent loop outcome is unknown")]
    OutcomeUnknown,

    /// An agent definition could not be resolved.
    #[error("agent resolution failed")]
    Resolution(#[source] Arc<north_agents::AgentResolutionError>),
    /// A requested model or reasoning override is incompatible with the
    /// resolved binding's capabilities.
    #[error("{0}")]
    IncompatibleOverride(String),
    /// Tool discovery or composition failed.
    #[error("tool discovery failed")]
    Discovery(#[source] Arc<north_tools::ToolCompositionError>),
    /// Supervised inference failed.
    #[error("inference failed")]
    Inference(#[source] Arc<north_inference_api::InferenceError>),
    /// A native tool executor failed.
    #[error("tool execution failed")]
    ToolExecution(#[source] Arc<norte_core::Error>),
    /// Conversation storage failed.
    #[error("conversation storage failed")]
    Storage(#[source] Arc<north_conversations::StoreError>),
}

impl fmt::Debug for LoopError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let category = match self {
            Self::InvalidInput => "InvalidInput",
            Self::InvalidDeliveryPolicy => "InvalidDeliveryPolicy",
            Self::InputConflict => "InputConflict",
            Self::Unauthorized => "Unauthorized",
            Self::UnknownAgent => "UnknownAgent",
            Self::MissingDefaultAgent => "MissingDefaultAgent",
            Self::ConversationNotFound => "ConversationNotFound",
            Self::ExecutionNotFound => "ExecutionNotFound",
            Self::ConversationUnavailable => "ConversationUnavailable",
            Self::AlreadySubmitted => "AlreadySubmitted",
            Self::InvalidHistory => "InvalidHistory",
            Self::InvalidModelResponse => "InvalidModelResponse",
            Self::DuplicateToolCall => "DuplicateToolCall",
            Self::ToolUnavailable => "ToolUnavailable",
            Self::DisclosureDenied => "DisclosureDenied",
            Self::ContinuityEvidence(_) => "ContinuityEvidence",
            Self::HistoryLimit => "HistoryLimit",
            Self::RequestLimit => "RequestLimit",
            Self::Capacity => "Capacity",
            Self::PendingQueueFull => "PendingQueueFull",
            Self::ShuttingDown => "ShuttingDown",
            Self::Cancelled => "Cancelled",
            Self::DeadlineExceeded => "DeadlineExceeded",
            Self::OutcomeUnknown => "OutcomeUnknown",
            Self::Resolution(_) => "Resolution",
            Self::IncompatibleOverride(_) => "IncompatibleOverride",
            Self::Discovery(_) => "Discovery",
            Self::Inference(_) => "Inference",
            Self::ToolExecution(_) => "ToolExecution",
            Self::Storage(_) => "Storage",
        };
        formatter
            .debug_struct("LoopError")
            .field("category", &category)
            .finish()
    }
}
