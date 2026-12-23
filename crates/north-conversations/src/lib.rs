//! Conversational history contract, JSONL backend and native extension.
//!
//! `ConversationStore` is the canonical API consumers use. This crate owns
//! identities, metadata, records, commits, reads, mutations, writer waiting,
//! and typed errors. The JSONL backend is an optional implementation behind
//! the `jsonl` feature; the native extension factory requires it.

pub mod commit;
#[cfg(feature = "jsonl")]
pub mod config;
pub mod error;
pub mod evidence;
#[cfg(feature = "jsonl")]
pub mod extension;
pub mod history;
pub mod identity;
pub mod metadata;
pub mod mutation;
#[cfg(feature = "jsonl")]
mod operation;
pub mod provenance;
pub mod record;
pub mod service;
pub mod storage;
pub mod store;
pub mod writer;

pub use commit::{Commit, CommitKind, CommitReceipt};
pub use error::{
    BackendFailure, ConversationIssue, CorruptionReason, InvalidInput, MAX_NAME_BYTES,
    ResourceLimit, StorageOperation, StoreError,
};
pub use evidence::{MessageEvidence, ToolDisclosure, ToolDisclosures};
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
pub use provenance::MessageProvenance;
pub use record::{ConversationItem, ConversationRecord};
pub use service::contract::ConversationsContract;
pub use service::writer::ConversationWriter;
pub use store::ConversationStore;
pub use writer::Wait;

#[cfg(feature = "jsonl")]
pub use config::{PluginConfig, StorageBackend, StorageConfig, initialize_config, read_config};
#[cfg(feature = "jsonl")]
pub use extension::extension;
