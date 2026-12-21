//! Typed agent definitions, the registry service contract and
//! consumer-scoped resolution.
//!
//! Agents are behavior definitions, not messages, models, sessions or
//! executions. Definitions are inert; resolution uses the consumer's own
//! authorized model catalog and authenticated tool snapshot; execution stays
//! with the host and the future agent loop.
//!
//! The `native` feature (default) adds the official extension lifecycle and
//! TOML configuration loading. With `--no-default-features` only the contracts
//! and resolution domain remain.

mod contract;
mod definition;
mod error;
mod identity;
mod instructions;
mod registry;
mod resolution;
mod resolved;

#[cfg(feature = "native")]
mod config;
#[cfg(feature = "native")]
mod extension;

pub use contract::AgentsContract;
pub use definition::AgentDefinition;
pub use error::{AgentResolutionError, InvalidAgentValue};
pub use identity::{AgentDescription, AgentId, AgentName};
pub use instructions::Instructions;
pub use registry::AgentRegistry;
pub use resolved::ResolvedAgent;

#[cfg(feature = "native")]
pub use error::AgentConfigError;
#[cfg(feature = "native")]
pub use extension::extension;
