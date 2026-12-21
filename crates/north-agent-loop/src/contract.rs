//! The canonical Agent Loop service contract published to North.

use crate::AgentLoop;
use north_extension_api::ServiceContract;

/// Marker for the agent-loop execution service.
///
/// Consumers require this contract through the native extension context and
/// receive `Arc<dyn AgentLoop>`.
pub struct AgentLoopContract;

impl ServiceContract for AgentLoopContract {
    type Service = dyn AgentLoop;

    const ID: &'static str = "north.agent-loop.execute";
    const VERSION: &'static str = "0.1.0";
}
