//! JSONL storage backend and native extension for the North
//! Conversations standard domain.
//!
//! This crate is only a backend implementation: the semantic contract
//! (`ConversationStore`, identities, records, commits and writer
//! ownership) lives in the North standard crate `north-conversations`.
//! The extension implements that trait on top of commit-grouped JSONL
//! segment files, publishes it through the standard service adapter,
//! and registers the standard remote conversation operations from the
//! adapted store. It executes no agents or inferences and stores no
//! agent configuration.

pub mod config;
pub mod storage;

mod extension;
pub(crate) mod model;

pub use config::{PluginConfig, StorageBackend, StorageConfig, initialize_config, read_config};
pub use extension::extension;
