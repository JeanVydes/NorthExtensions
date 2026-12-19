//! Public typed errors and corruption diagnostics for conversation storage.

use crate::identity::{ConversationId, OperationId, Sequence};
use thiserror::Error;

/// Maximum length of a conversation name in bytes, inclusive.
pub const MAX_NAME_BYTES: usize = 256;

/// Why a caller-supplied value was rejected before any storage access.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InvalidInput {
    /// Append carried no messages.
    EmptyAppend,
    /// A conversation name violated the naming rules.
    InvalidName,
    /// An identity was nil or not representable.
    InvalidIdentity,
    /// A message boundary was inconsistent with the selected message.
    InvalidBoundary,
    /// A revision value cannot represent the requested state.
    InvalidRevision,
    /// A page limit fell outside the supported range.
    InvalidPageLimit,
    /// A successor segment identity is not usable for a new segment.
    InvalidSuccessor,
    /// A source reference does not belong to the expected conversation.
    InvalidSource,
    /// A snapshot does not identify a visible commit of its segment.
    InconsistentSnapshot,
}

/// A configured resource bound that a request would exceed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResourceLimit {
    /// One serialized record exceeds the record bound.
    RecordBytes,
    /// One transaction exceeds the transaction bound.
    TransactionBytes,
    /// One segment exceeds its record bound.
    SegmentRecords,
    /// One read page exceeds the page bound.
    PageBytes,
    /// JSON decoding would exceed the decoder depth bound.
    DecoderDepth,
    /// JSON decoding would exceed the decoder allocation bound.
    DecoderAllocation,
}

/// Why stored bytes do not describe a valid committed conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CorruptionReason {
    /// Bytes are not valid UTF-8.
    InvalidUtf8,
    /// A line is not a well-formed record envelope.
    InvalidRecord,
    /// A record payload does not decode to its declared item type.
    InvalidItem,
    /// Metadata contradicts the segment invariants.
    InvalidMetadata,
    /// A message payload is invalid.
    InvalidMessage,
    /// A segment has no metadata record.
    MissingMetadata,
    /// A committed-looking group has no valid commit record.
    MissingCommit,
    /// Record sequences are not strictly consecutive from zero.
    InvalidSequence,
    /// Revisions do not progress by exactly one per logical modification.
    InvalidRevision,
    /// A record identity or operation identity appears twice.
    DuplicateIdentity,
    /// A commit record count does not match its transaction group.
    InvalidRecordCount,
    /// A stored digest does not match the committed bytes.
    DigestMismatch,
    /// Transition records contradict each other or the segment chain.
    InvalidTransition,
    /// A committed next link points at a missing segment file.
    MissingSuccessor,
    /// A segment previous link is inconsistent.
    InvalidPrevious,
    /// Segment links form a cycle.
    Cycle,
    /// A segment belongs to a different conversation.
    ForeignSegment,
    /// A record item type is not part of format version 1.
    UnsupportedItem,
    /// An unexpected entry exists inside a conversation directory.
    UnexpectedFile,
    /// A filesystem path cannot be derived safely from an identity.
    InvalidPath,
    /// Stored bytes could not be read.
    Unreadable,
}

/// Precise location of corruption inside one conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationIssue {
    /// Conversation that failed validation.
    pub conversation: ConversationId,
    /// Segment in which the problem was found, when known.
    pub segment: Option<crate::identity::SegmentId>,
    /// Sequence at which the problem was found, when known.
    pub sequence: Option<Sequence>,
    /// Classification of the problem.
    pub reason: CorruptionReason,
}

/// A backend operation that failed without a more specific classification.
///
/// The cause is preserved for the authorized composition boundary; it is
/// not rendered into diagnostic messages by this crate.
#[derive(Debug)]
pub struct BackendFailure {
    /// Operation that was attempted.
    pub operation: StorageOperation,
    /// Original failure.
    pub source: Box<dyn std::error::Error + Send + Sync>,
}

/// A physical storage operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StorageOperation {
    /// Opening the storage directory or a segment.
    Open,
    /// Reading stored bytes.
    Read,
    /// Writing stored bytes.
    Write,
    /// Acquiring an OS lock.
    Lock,
    /// Synchronizing a file or directory.
    Synchronize,
    /// Renaming a file or directory.
    Rename,
    /// Removing stored entries.
    Remove,
    /// Enumerating directory entries.
    Enumerate,
}

/// Every failure a conversation store can report.
#[derive(Debug, Error)]
pub enum StoreError {
    /// The caller supplied an invalid value.
    #[error("invalid conversation input: {0:?}")]
    InvalidInput(InvalidInput),
    /// The conversation does not exist.
    #[error("conversation not found")]
    NotFound {
        /// Missing conversation.
        conversation: ConversationId,
    },
    /// A snapshot no longer identifies readable committed state.
    #[error("snapshot unavailable")]
    SnapshotUnavailable,
    /// A conversation with this identity already exists.
    #[error("conversation already exists")]
    AlreadyExists {
        /// Existing conversation.
        conversation: ConversationId,
    },
    /// The identity was explicitly deleted and must not be recreated.
    #[error("conversation was deleted")]
    RetiredConversation {
        /// Deleted conversation.
        conversation: ConversationId,
    },
    /// The expected content revision does not match the stored revision.
    #[error("content revision conflict")]
    RevisionConflict {
        /// Revision the caller expected.
        expected: crate::identity::ContentRevision,
        /// Revision currently stored.
        actual: crate::identity::ContentRevision,
    },
    /// An operation identity was reused with different content.
    #[error("operation conflict")]
    OperationConflict {
        /// Conflicting operation.
        operation: OperationId,
    },
    /// A writer handle does not belong to this store or conversation.
    #[error("invalid writer")]
    InvalidWriter,
    /// A new item identity collides with a stored record identity.
    #[error("duplicate item identity")]
    DuplicateItem {
        /// Colliding item.
        item: crate::identity::ItemId,
    },
    /// The caller cancelled while waiting.
    #[error("cancelled while waiting")]
    Cancelled,
    /// The wait deadline elapsed.
    #[error("timed out while waiting")]
    TimedOut,
    /// A configured resource bound would be exceeded.
    #[error("resource limit exceeded")]
    LimitExceeded(ResourceLimit),
    /// A checked counter overflowed.
    #[error("counter overflow")]
    Overflow,
    /// Stored bytes are corrupt; no repair was attempted.
    #[error("stored conversation is corrupt")]
    Corrupt(ConversationIssue),
    /// Stored format version is newer than this implementation supports.
    #[error("unsupported storage format version")]
    UnsupportedFormat {
        /// Version found in storage.
        version: u32,
    },
    /// A physical write may or may not have committed.
    #[error("operation outcome unknown")]
    OutcomeUnknown {
        /// Operation whose outcome is unknown.
        operation: OperationId,
    },
    /// Deletion was decided and recorded but physical removal is incomplete.
    #[error("deletion incomplete")]
    DeleteIncomplete {
        /// Conversation being deleted.
        conversation: ConversationId,
    },
    /// Stored configuration values are invalid or inconsistent.
    #[error("invalid storage configuration")]
    InvalidConfig,
    /// An underlying backend failure.
    #[error("storage backend failure")]
    Backend(BackendFailure),
}
