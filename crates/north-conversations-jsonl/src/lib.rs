//! Transactional JSONL backend for [`north_conversations::ConversationStore`].
//!
//! Segment files are append-only JSONL under validated UUID names. Every
//! mutation is one durable commit group; see `docs/conversations.md` for
//! the format, digest algorithm, and recovery rules.

mod codec;
pub mod config;
mod create;
mod delete;
mod filesystem;
mod fork;
mod history;
mod layout;
mod listing;
mod locking;
mod navigation;
mod prefix;
mod recovery;
mod revert;
mod store;
mod transaction;
mod transition;

pub use config::{PluginConfig, StorageBackend, StorageConfig, initialize_config, read_config};
pub use locking::JsonlWriter;
pub use store::JsonlStore;
