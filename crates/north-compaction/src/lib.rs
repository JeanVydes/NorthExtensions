//! Official optional context-budget and compaction extension for North.
//!
//! `north-compaction` provides one unified pipeline covering:
//! - Synchronous boundary compaction at a configured threshold.
//! - Seamless background compaction (default prepare at `0.70`, apply at `0.90`,
//!   with explicit configurable fallback and full suffix preservation).
//! - Manual compaction via generic RAEP operations (`north.compaction.compact`
//!   and `north.compaction.status`).
//!
//! It composes strictly over North's public contracts (`north-agent-loop`
//! contract-only `ContextManagerContract`, `north-conversations`,
//! `north-inference-api`, and `north-operation-api`) with zero circular
//! dependencies and zero provider-specific code.

mod boundary;
mod budget;
mod candidate;
mod config;
mod config_io;
mod config_parse;
pub mod contract;
mod engine;
mod engine_manual;
mod engine_manual_io;
mod engine_meta;
mod engine_prepare;
mod engine_state;
mod error;
mod extension;
mod infer;
mod manager;
mod observe;
mod operation;
mod operation_wire;

pub use boundary::{SafeBoundary, is_prefix_balanced, select_boundary};
pub use budget::{estimate_messages_tokens, evaluate_budget, reached, threshold_bps};
pub use candidate::{
    CompactionCandidate, PrefixDigest, compute_prefix_digest, strip_message_continuity,
    validate_reduction,
};
pub use config::{BackgroundFallback, CompactionAuthority, CompactionConfig, StrategyMode};
pub use engine::CompactionEngine;
pub use engine_manual::ManualOutcome;
pub use error::CompactionError;
pub use extension::{CompactionExtension, extension};
pub use manager::ManagedContext;
pub use observe::{CompactionEvent, CompactionStatus, Observer};
pub use operation::CompactionOperationSource;
