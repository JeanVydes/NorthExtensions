//! Commit records and receipts: the durable boundary of one modification.

use crate::identity::{ContentRevision, ConversationId, OperationId, Revision, SegmentId};
use jiff::Timestamp;
use norte_core::Digest;
use std::num::NonZeroU64;

/// One committed logical modification inside a segment file.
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

/// Semantics of one committed modification.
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
        /// Digest of the complete initial prefix of the successor file.
        seed_digest: Digest,
    },
    /// First commit of a non-root segment; shares the transition operation.
    Seed {
        /// Chronological predecessor segment.
        predecessor: SegmentId,
    },
}

/// Confirmation of one committed logical modification.
///
/// Reconstruction from the stored commit yields exactly this receipt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitReceipt {
    /// Operation that committed.
    pub operation_id: OperationId,
    /// Conversation that changed.
    pub conversation_id: ConversationId,
    /// Segment the receipt is anchored to; for a transition, the successor.
    pub segment_id: SegmentId,
    /// Resulting conversation revision.
    pub revision: Revision,
    /// Resulting content revision.
    pub content_revision: ContentRevision,
    /// Commit timestamp.
    pub committed_at: Timestamp,
}
