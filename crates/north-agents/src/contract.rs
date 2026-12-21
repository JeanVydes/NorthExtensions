//! The canonical Agents service contract published to North.

use crate::registry::AgentRegistry;
use north_extension_api::ServiceContract;

/// Marker for the agent registry service.
///
/// Consumers require this contract through the native extension context and
/// receive `Arc<dyn AgentRegistry>`.
pub struct AgentsContract;

impl ServiceContract for AgentsContract {
    type Service = dyn AgentRegistry;

    const ID: &'static str = "north.agents.registry";
    const VERSION: &'static str = "0.1.0";
}
