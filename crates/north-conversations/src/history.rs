//! Read-side references, snapshots, pages, and listings.

use crate::error::ConversationIssue;
use crate::identity::{
    ContentRevision, ConversationId, ItemId, PageLimit, Revision, SegmentId, Sequence,
};
use crate::metadata::ConversationMetadata;
use jiff::Timestamp;
use norte_core::Digest;

/// Non-owning reference to one message in one segment of one conversation.
///
/// Resolution is `Ok(None)` when the conversation, segment, or message is
/// absent; a dangling reference is never by itself corruption.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MessageRef {
    /// Conversation containing the message.
    pub conversation_id: ConversationId,
    /// Segment containing the message.
    pub segment_id: SegmentId,
    /// Stored record identity of the message.
    pub item_id: ItemId,
}

/// Logical versions of a conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ConversationVersion {
    /// Whole-conversation revision.
    pub revision: Revision,
    /// Operative-history revision.
    pub content_revision: ContentRevision,
}

/// Metadata and versions of the active segment, with its last commit time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationInfo {
    /// Effective metadata of the active segment.
    pub metadata: ConversationMetadata,
    /// Current logical versions.
    pub version: ConversationVersion,
    /// Timestamp of the last committed modification.
    pub updated_at: Timestamp,
}

/// A stored message with its persistence identity and position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageEntry {
    /// Reference to this stored message.
    pub reference: MessageRef,
    /// Position inside its segment.
    pub sequence: Sequence,
    /// The complete native message.
    pub message: norte_core::Message,
    /// Semantic application origin committed with the native message.
    pub provenance: crate::MessageProvenance,
    /// Evidence committed with the native message.
    pub evidence: crate::MessageEvidence,
}

/// A consistent committed position inside one segment.
///
/// The snapshot is not a lock or an authorization; later commits remain
/// invisible through it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationSnapshot {
    /// Conversation the snapshot belongs to.
    pub conversation_id: ConversationId,
    /// Segment the snapshot belongs to.
    pub segment_id: SegmentId,
    /// Versions at the snapshot commit.
    pub version: ConversationVersion,
    /// Sequence of the snapshot commit record.
    pub through: Sequence,
    /// Digest of the snapshot commit.
    pub commit_digest: Digest,
    /// Total committed records currently persisted in this segment.
    pub record_count: u64,
    /// Number of messages committed in the segment's initial compaction
    /// transition transaction (`0` for root or non-compaction segments).
    pub transition_seed_messages: u64,
}

/// One bounded read through a snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadRequest {
    /// Consistent position to read through.
    pub snapshot: ConversationSnapshot,
    /// Resume after this sequence; `None` reads from the segment start.
    pub after: Option<Sequence>,
    /// Maximum entries to return.
    pub limit: PageLimit,
}

/// One page of messages read through a snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessagePage {
    /// Entries in segment order.
    pub entries: Vec<MessageEntry>,
    /// Resume token after the last returned entry, when more remain.
    pub next: Option<Sequence>,
}

/// Keyset query over conversation identities, ordered by identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationQuery {
    /// Resume after this identity; `None` starts at the first identity.
    pub after: Option<ConversationId>,
    /// Maximum listings to return.
    pub limit: PageLimit,
}

/// One page of conversation listings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationPage {
    /// Listings in conversation-identity order.
    pub entries: Vec<ConversationListing>,
    /// Resume token after the last returned listing, when more remain.
    pub next: Option<ConversationId>,
}

/// Listing state of one conversation identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConversationListing {
    /// The conversation is readable; carries its active information.
    Available(ConversationInfo),
    /// The conversation exists but is unavailable, with the reason.
    Unavailable {
        /// Conversation identity.
        id: ConversationId,
        /// Why it is unavailable.
        reason: ConversationIssue,
    },
}
