//! Per-execution agent, model/reasoning override validation, and bounded tool discovery.

use crate::LoopError;
use crate::service::{LoopService, RunContext};
use norte_core::ReasoningRequest;
use north_agents::{AgentId, AgentResolutionError, ResolvedAgent};
use north_inference_api::ModelSelection;
use north_tools::{DiscoveryLimits, ToolSnapshot};
use std::sync::Arc;

/// Resolves exactly one effective agent, optional model/reasoning overrides,
/// and tool snapshot for this execution.
pub(super) async fn agent(
    service: &LoopService,
    agent: Option<&AgentId>,
    model_override: Option<&ModelSelection>,
    reasoning_override: Option<ReasoningRequest>,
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
    let snapshot = discovered.map_err(|err| LoopError::Discovery(Arc::new(err)))?;
    let effective = if model_override.is_some() || reasoning_override.is_some() {
        let mut cloned = (*definition).clone();
        if let Some(model) = model_override {
            cloned.model = Some(model.clone());
        }
        if let Some(reasoning) = reasoning_override {
            cloned.reasoning = reasoning;
        }
        Arc::new(cloned)
    } else {
        definition
    };
    let selected_model = effective.model.clone();
    let has_override = model_override.is_some() || reasoning_override.is_some();
    match effective.resolve(service.inner.services.models.as_ref(), &snapshot) {
        Ok(resolved) => Ok((resolved, snapshot)),
        Err(AgentResolutionError::IncompatibleCapabilities(_)) if has_override => {
            let detail = describe_reasoning_options(
                service.inner.services.models.as_ref(),
                selected_model.as_ref(),
                reasoning_override,
            );
            Err(LoopError::IncompatibleOverride(detail))
        }
        Err(err) => Err(LoopError::Resolution(Arc::new(err))),
    }
}

/// Validates requested overrides synchronously against the host catalog before admission.
pub(crate) fn prevalidate_override(
    service: &LoopService,
    agent: Option<&AgentId>,
    model_override: Option<&ModelSelection>,
    reasoning_override: Option<ReasoningRequest>,
) -> Result<(), LoopError> {
    if model_override.is_none() && reasoning_override.is_none() {
        return Ok(());
    }
    let agents = &service.inner.services.agents;
    let definition = match agent {
        Some(id) => agents.get(id).ok_or(LoopError::UnknownAgent)?,
        None => agents
            .default_agent()
            .ok_or(LoopError::MissingDefaultAgent)?,
    };
    let models = service.inner.services.models.as_ref();
    let target = model_override.or(definition.model.as_ref());
    let binding = match target {
        Some(sel) => models
            .resolve(sel)
            .map_err(|err| LoopError::IncompatibleOverride(format!("model unavailable: {err}")))?,
        None => models.default_binding().ok_or_else(|| {
            LoopError::IncompatibleOverride("no default model binding configured".to_owned())
        })?,
    };
    let requested = reasoning_override.unwrap_or(definition.reasoning);
    if let Err(err) = binding
        .capabilities
        .check_reasoning(&binding.model, requested)
    {
        return Err(LoopError::IncompatibleOverride(format!(
            "reasoning override rejected ({err}); {}",
            format_options(&binding.capabilities)
        )));
    }
    Ok(())
}

fn describe_reasoning_options(
    models: &dyn north_inference_api::ModelCatalog,
    selection: Option<&ModelSelection>,
    _override: Option<ReasoningRequest>,
) -> String {
    let binding = match selection {
        Some(sel) => models.resolve(sel).ok(),
        None => models.default_binding(),
    };
    match binding {
        Some(desc) => format!(
            "override incompatible with {}/{}; {}",
            desc.model.provider,
            desc.model.model,
            format_options(&desc.capabilities)
        ),
        None => "override incompatible with selected model capabilities".to_owned(),
    }
}

pub(crate) fn effort_name(effort: norte_core::ReasoningEffort) -> &'static str {
    use norte_core::ReasoningEffort as E;
    match effort {
        E::Minimal => "minimal",
        E::Low => "low",
        E::Medium => "medium",
        E::High => "high",
        E::XHigh => "xhigh",
        E::Max => "max",
        _ => "unknown",
    }
}

pub(crate) fn format_options(caps: &norte_core::GenerationCapabilities) -> String {
    let r = caps.reasoning();
    let efforts: Vec<&str> = r.efforts().iter().map(|e| effort_name(*e)).collect();
    let budget = if r.supports_budget() {
        match r.max_budget() {
            Some(max) => format!("budget(max={max})"),
            None => "budget".to_owned(),
        }
    } else {
        "no-budget".to_owned()
    };
    format!(
        "supported={}, can_disable={}, efforts=[{}], {}",
        r.supported(),
        r.can_disable(),
        efforts.join(", "),
        budget
    )
}
