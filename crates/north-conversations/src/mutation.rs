//! Caller-supplied modification inputs.

use crate::history::MessageRef;
use crate::identity::{
    ContentRevision, ConversationId, ConversationName, ItemId, OperationId, SegmentId,
};

/// One new message with its caller-chosen stable identity.
#[derive(Clone, Debug, PartialEq)]
pub struct NewMessage {
    /// Identity assigned before the attempt; stable across retries.
    pub id: ItemId,
    /// Complete native message, stored without transformation.
    pub message: norte_core::Message,
    /// Mandatory semantic application origin of this message.
    pub provenance: crate::MessageProvenance,
    /// Optional evidence committed with this message.
    pub evidence: crate::MessageEvidence,
}

/// Create a new conversation, optionally with initial messages.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateConversation {
    /// Identity of the conversation to create.
    pub id: ConversationId,
    /// Identity of this logical operation.
    pub operation_id: OperationId,
    /// Initial conversation name.
    pub name: ConversationName,
    /// Initial messages, possibly empty.
    pub messages: Vec<NewMessage>,
}

/// Append messages to the active segment of a conversation.
#[derive(Clone, Debug, PartialEq)]
pub struct AppendMessages {
    /// Identity of this logical operation.
    pub operation_id: OperationId,
    /// Content revision the caller composed against.
    pub expected: ContentRevision,
    /// Messages to append; at least one is required.
    pub messages: Vec<NewMessage>,
}

/// Rename a conversation without changing its operative history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenameConversation {
    /// Identity of this logical operation.
    pub operation_id: OperationId,
    /// New effective name.
    pub name: ConversationName,
}

/// Publish a consumer-prepared successor segment with replacement messages.
#[derive(Clone, Debug, PartialEq)]
pub struct TransitionConversation {
    /// Identity of this logical operation.
    pub operation_id: OperationId,
    /// Content revision the caller composed against.
    pub expected: ContentRevision,
    /// Identity of the new segment.
    pub successor: SegmentId,
    /// Complete messages of the successor segment; may be empty.
    pub messages: Vec<NewMessage>,
}

/// Whether a selected message is included in a copied prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MessageBoundary {
    /// Include the selected message.
    Through,
    /// Exclude the selected message.
    Before,
}

/// Fork an independent conversation from a prefix ending at a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkConversation {
    /// Identity of this logical operation.
    pub operation_id: OperationId,
    /// Message in the source conversation to fork from.
    pub source: MessageRef,
    /// Whether `source` is included in the copy.
    pub boundary: MessageBoundary,
    /// Identity of the new independent conversation.
    pub destination: ConversationId,
    /// Name of the new conversation.
    pub name: ConversationName,
}

/// Revert a conversation to a prefix ending at one of its own messages,
/// by publishing the prefix as a new successor segment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevertConversation {
    /// Identity of this logical operation.
    pub operation_id: OperationId,
    /// Content revision the caller composed against.
    pub expected: ContentRevision,
    /// Message in the same conversation to revert to.
    pub source: MessageRef,
    /// Whether `source` is included in the copy.
    pub boundary: MessageBoundary,
    /// Identity of the new successor segment.
    pub successor: SegmentId,
}
