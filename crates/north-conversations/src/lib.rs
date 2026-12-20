//! Provider-neutral conversational history contract.
//!
//! `ConversationStore` is the canonical API consumers use. This crate owns
//! identities, metadata, records, commits, reads, mutations, writer waiting,
//! and typed errors. It has no serialization or filesystem dependency.

pub mod commit;
pub mod error;
pub mod history;
pub mod identity;
pub mod metadata;
pub mod mutation;
pub mod record;
pub mod store;
pub mod writer;

pub use commit::{Commit, CommitKind, CommitReceipt};
pub use error::{
    BackendFailure, ConversationIssue, CorruptionReason, InvalidInput, MAX_NAME_BYTES,
    ResourceLimit, StorageOperation, StoreError,
};
pub use history::{
    ConversationInfo, ConversationListing, ConversationPage, ConversationQuery,
    ConversationSnapshot, ConversationVersion, MessageEntry, MessagePage, MessageRef, ReadRequest,
};
pub use identity::{
    ContentRevision, ConversationId, ConversationName, ItemId, OperationId, PageLimit, Revision,
    SegmentId, Sequence,
};
pub use metadata::{ConversationMetadata, SCHEMA_VERSION, SegmentOrigin};
pub use mutation::{
    AppendMessages, CreateConversation, ForkConversation, MessageBoundary, NewMessage,
    RenameConversation, RevertConversation, TransitionConversation,
};
pub use record::{ConversationItem, ConversationRecord};
pub use store::ConversationStore;
pub use writer::Wait;
