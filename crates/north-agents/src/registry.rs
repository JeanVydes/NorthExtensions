//! The read-only agent registry contract.

use crate::definition::AgentDefinition;
use crate::identity::AgentId;
use std::sync::Arc;

/// Definitions published by an installed agent registry.
///
/// Implementations are immutable after publication and safe for concurrent
/// readers. The trait performs no I/O, resolves no models, consults no
/// provider and executes no inference.
pub trait AgentRegistry: Send + Sync {
    /// Every definition, ordered deterministically by identity.
    fn list(&self) -> Vec<Arc<AgentDefinition>>;

    /// The definition with this identity, if present.
    ///
    /// Absence is [`Option::None`]; there is no fallback.
    fn get(&self, id: &AgentId) -> Option<Arc<AgentDefinition>>;

    /// The explicitly configured default agent, if any.
    ///
    /// It never picks the first definition arbitrarily.
    fn default_agent(&self) -> Option<Arc<AgentDefinition>>;
}

#[cfg(feature = "native")]
pub(crate) mod catalog;
