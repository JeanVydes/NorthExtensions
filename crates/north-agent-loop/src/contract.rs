//! Canonical Agent Loop service contracts published to North.

use crate::{AgentLoop, ExternalInput};
use north_extension_api::ServiceContract;

/// Marker for the primary Agent Loop execution, control, and observation
/// service.
///
/// Consumers require this contract through the native extension context and
/// receive `Arc<dyn AgentLoop>`.
pub struct AgentLoopContract;

impl ServiceContract for AgentLoopContract {
    type Service = dyn AgentLoop;

    const ID: &'static str = "north.agent-loop.execute";
    const VERSION: &'static str = "0.2.0";
}

/// Marker for the consumer-scoped external input service.
///
/// Published with `ExtensionContext::publish_scoped`: every consuming extension
/// receives an `Arc<dyn ExternalInput>` permanently bound by the host to its
/// authentic `ExtensionId`. Consumers cannot supply or spoof application
/// provenance.
pub struct ExternalInputContract;

impl ServiceContract for ExternalInputContract {
    type Service = dyn ExternalInput;

    const ID: &'static str = "north.agent-loop.external-input";
    const VERSION: &'static str = "0.1.0";
}
