//! Native agent loop extension.
//!
//! The loop orchestrates one conversational execution: it selects an inert
//! agent definition, resolves it against the consumer's authorized model
//! catalog and authenticated tool snapshot, owns one conversation writer,
//! loads committed history, drives supervised inference, executes selected
//! native tools and commits every result before continuing.
//!
//! North owns model authority, admission, supervision and settlement; the
//! Norte SDK owns native messages and requests; Agents owns definitions;
//! Conversations owns persistence; tool providers own executors. The loop
//! owns only the orchestration between them and exposes it through
//! [`AgentLoopContract`].
//!
//! The `native` feature (default) adds the official extension lifecycle,
//! configuration loading and the execution implementation. Without default
//! features only the public contract and its typed inputs and results remain.

mod contract;
mod error;

#[cfg(feature = "native")]
mod config;
#[cfg(feature = "native")]
mod disclosure;
#[cfg(feature = "native")]
mod execution;
#[cfg(feature = "native")]
mod extension;
#[cfg(feature = "native")]
mod limits;
#[cfg(feature = "native")]
mod operation;
#[cfg(feature = "native")]
mod persistence;
#[cfg(feature = "native")]
mod projection;
#[cfg(feature = "native")]
mod service;

#[cfg(feature = "native")]
pub use extension::extension;
mod outcome;
mod request;

pub use contract::AgentLoopContract;
pub use error::LoopError;
pub use outcome::{RunOutcome, RunTermination};
pub use request::RunRequest;


use tokio_util::sync::CancellationToken;

/// One installed agent loop, usable by another extension.
#[async_trait::async_trait]
pub trait AgentLoop: Send + Sync {
    /// Executes one bounded conversational run.
    ///
    /// The caller supplies the conversation, the initial user message and the
    /// stable identities of its first commit. Agent, model and tool selection
    /// are resolved for this run only.
    ///
    /// # Errors
    /// Returns a typed error when the request is invalid, the agent or
    /// conversation is unavailable, the model or tools cannot be resolved,
    /// inference or storage fails, capacity is exhausted, or the run is
    /// cancelled or reaches its deadline.
    async fn run(
        &self,
        request: RunRequest,
        cancellation: CancellationToken,
    ) -> Result<RunOutcome, LoopError>;
}
