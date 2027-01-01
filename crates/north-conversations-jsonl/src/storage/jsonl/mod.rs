//! Transactional JSONL backend for [`north_conversations::ConversationStore`].
//!
//!
//! Segment files are append-only JSONL under validated UUID names. Every
//! mutation is one durable commit group; see `docs/conversations.md` for
//! the format, digest algorithm, and recovery rules.

mod artifacts;
mod artifacts_ops;
mod cache;
mod codec;
mod create;
mod delete;
pub(crate) mod filesystem;
mod fork;
mod history;
mod layout;
mod listing;
mod locking;
mod migrate;
mod migrate_plan;
mod navigation;
mod prefix;
mod recovery;
mod resolve;
mod revert;
mod store;
mod store_open;
mod transaction;
mod transition;

pub use locking::JsonlWriter;
pub use store::JsonlStore;
