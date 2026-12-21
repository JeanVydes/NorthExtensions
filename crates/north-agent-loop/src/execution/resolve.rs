//! Per-run agent selection and bounded tool discovery.

use crate::LoopError;
use crate::RunRequest;
use crate::service::LoopService;
use north_agents::ResolvedAgent;
use north_tools::{DiscoveryLimits, ToolSnapshot};

/// Resolves exactly one effective agent and tool snapshot for this run.
pub(super) async fn agent(
    service: &LoopService,
    request: &RunRequest,
) -> Result<ResolvedAgent, LoopError> {
    let agents = &service.services.agents;
    let definition = match request.agent.as_ref() {
        Some(id) => agents.get(id).ok_or(LoopError::UnknownAgent)?,
        None => agents
            .default_agent()
            .ok_or(LoopError::MissingDefaultAgent)?,
    };
    let snapshot =
        ToolSnapshot::collect_with(&service.services.providers, &DiscoveryLimits::default())
            .await
            .map_err(LoopError::Discovery)?;
    definition
        .resolve(service.services.models.as_ref(), &snapshot)
        .map_err(LoopError::Resolution)
}
