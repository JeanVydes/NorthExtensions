//! Per-execution agent selection and bounded tool discovery.

use crate::LoopError;
use crate::service::{LoopService, RunContext};
use north_agents::{AgentId, ResolvedAgent};
use north_tools::{DiscoveryLimits, ToolSnapshot};

/// Resolves exactly one effective agent and tool snapshot for this execution.
pub(super) async fn agent(
    service: &LoopService,
    agent: Option<&AgentId>,
    context: &RunContext,
) -> Result<(ResolvedAgent, ToolSnapshot), LoopError> {
    let agents = &service.inner.services.agents;
    let definition = match agent {
        Some(id) => agents.get(id).ok_or(LoopError::UnknownAgent)?,
        None => agents
            .default_agent()
            .ok_or(LoopError::MissingDefaultAgent)?,
    };
    let limits = DiscoveryLimits::default();
    let discovered = tokio::select! {
        biased;
        () = context.cancellation.cancelled() => return Err(context.stopped()),
        discovered = ToolSnapshot::collect_with(
            &service.inner.services.providers,
            &limits,
        ) => discovered,
    };
    let snapshot = discovered.map_err(|err| LoopError::Discovery(std::sync::Arc::new(err)))?;
    let resolved = definition
        .resolve(service.inner.services.models.as_ref(), &snapshot)
        .map_err(|err| LoopError::Resolution(std::sync::Arc::new(err)))?;
    Ok((resolved, snapshot))
}
