//! Physical JSONL record model.
//!
//! These are line-oriented storage records owned exclusively by the JSONL
//! backend: one stored line envelope, its typed item set, and the commit
//! record/digests that make a group durable. They are deliberately not part
//! of the North Conversation standard domain: a different backend is free
//! to structure its physical storage entirely differently.

use jiff::Timestamp;
use norte_core::Digest;
use north_conversations::{
    ContentRevision, ConversationMetadata, ItemId, MessageEvidence, MessageProvenance, OperationId,
    Revision, SegmentId, Sequence,
};
use std::num::NonZeroU64;

/// One committed logical modification inside a JSONL segment file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    /// Caller-supplied identity of the modification.
    pub operation_id: OperationId,
    /// Conversation revision before this modification.
    pub previous_revision: Revision,
    /// Conversation revision resulting from this modification.
    pub revision: Revision,
    /// Operative-history revision resulting from this modification.
    pub content_revision: ContentRevision,
    /// When the modification was committed.
    pub committed_at: Timestamp,
    /// Records in this transaction, excluding the commit record itself.
    pub record_count: NonZeroU64,
    /// Exact semantics of the modification.
    pub kind: CommitKind,
    /// Identity of the requested modification content.
    pub request_digest: Digest,
    /// Integrity digest over the committed records and this header.
    pub digest: Digest,
}

/// Semantics of one committed JSONL modification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitKind {
    /// First commit of a root segment.
    Create,
    /// Appended messages.
    Append,
    /// Renamed the conversation; content revision is unchanged.
    Rename,
    /// Published `successor` as the next segment.
    Transition {
        /// Newly published segment.
        successor: SegmentId,
        /// Integrity digest of the successor segment's committed seed.
        seed_digest: Digest,
    },
    /// First commit of a non-root segment; shares the transition operation.
    Seed {
        /// Chronological predecessor segment.
        predecessor: SegmentId,
    },
}

/// One stored JSONL record: an identity, its segment-local position, and content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationRecord {
    /// Record identity, independent of its physical position.
    pub id: ItemId,
    /// Strictly consecutive position inside the segment file.
    pub sequence: Sequence,
    /// Typed record content.
    pub data: ConversationItem,
}

/// Content of a stored JSONL record. This is the complete version-2 item set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConversationItem {
    /// Segment metadata.
    Metadata(ConversationMetadata),
    /// A complete native message with mandatory application provenance and
    /// optional host evidence.
    Message {
        /// Complete native message, preserved without transformation.
        message: Box<norte_core::Message>,
        /// Semantic application origin committed with the message.
        provenance: MessageProvenance,
        /// Optional host evidence committed with the message.
        evidence: MessageEvidence,
    },
    /// Transaction boundary and integrity proof.
    Commit(Commit),
}

impl ConversationItem {
    /// Builds a message record item with mandatory application provenance.
    #[must_use]
    pub fn message(
        message: norte_core::Message,
        provenance: MessageProvenance,
        evidence: MessageEvidence,
    ) -> Self {
        Self::Message {
            message: Box::new(message),
            provenance,
            evidence,
        }
    }
}
