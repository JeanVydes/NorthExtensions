//! Segment metadata and provenance.

use crate::history::MessageRef;
use crate::identity::{ContentRevision, ConversationId, ConversationName, SegmentId};
use jiff::Timestamp;

/// Physical format version written by this implementation.
pub const SCHEMA_VERSION: u32 = 2;

/// Immutable-plus-renameable metadata stored at the head of a segment.
///
/// `name` changes through rename commits and `next` changes exactly once,
/// from `None` to a published successor, through a transition commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationMetadata {
    /// Physical format version, initially 1.
    pub schema_version: u32,
    /// Owning logical conversation.
    pub conversation_id: ConversationId,
    /// This segment.
    pub segment_id: SegmentId,
    /// Current effective name at this point of the segment history.
    pub name: ConversationName,
    /// Creation of the whole conversation.
    pub created_at: Timestamp,
    /// Creation of this segment.
    pub segment_created_at: Timestamp,
    /// Chronological predecessor segment.
    pub previous: Option<SegmentId>,
    /// Published successor segment, once established.
    pub next: Option<SegmentId>,
    /// How this segment originated.
    pub origin: SegmentOrigin,
}

/// Provenance of one segment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SegmentOrigin {
    /// Root segment of a conversation created without a fork.
    Original,
    /// New segment published by an explicit consumer transition.
    Compaction {
        /// Segment the active history was replaced from.
        source: SegmentId,
        /// Content revision resulting from the transition.
        content_revision: ContentRevision,
    },
    /// Root segment of a conversation forked from a message.
    Fork {
        /// Message the fork was taken from.
        source: MessageRef,
    },
    /// New segment inside a conversation reverted to a message.
    Revert {
        /// Message the revert was taken from.
        source: MessageRef,
    },
}
