//! Tool identities, re-exported from the North standard Tools domain.
//!
//! The canonical `ToolId`/`ToolGroupId` types are owned by North
//! (`crates/north-tools` in the North repository), where the
//! Conversations evidence contract already references them. This module
//! re-exports that single source so every `NorthExtensions` consumer
//! shares one identity type.

pub use north_tools_domain::{InvalidGroupId, ToolGroupId, ToolId};
