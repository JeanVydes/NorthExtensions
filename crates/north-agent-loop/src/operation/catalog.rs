//! Read-only RAEP operation `north.agent-loop.catalog` (`0.1.0`).

use crate::service::LoopService;
use crate::wire_contract::{
    WireAgentInfo, WireBindingInfo, WireCatalogRequest, WireCatalogResponse, WireModalityLimit,
    WireReasoningCaps, WireSessionPolicy, WireToolInfo, catalog_input_schema,
    catalog_output_schema,
};
use norte_core::{Modality, ReasoningRequest};
use north_inference_api::{BindingDescriptor, ModelSelection};
use north_operation_api::{
    CapabilitySet, InvocationContext, InvocationMode, InvocationOutcome, InvocationView,
    NorthDomain, OperationContractId, OperationDescriptor, OperationHandler, OperationSpec,
    ResourceKind, ResourceRef, RuntimeError, RuntimeFuture, Scope, SessionAgentPolicy,
    SessionBinding, SideEffect,
};
use north_tools::{DiscoveryLimits, ToolSnapshot};
use std::sync::Arc;

pub(super) struct CatalogOperation {
    pub(super) service: Arc<LoopService>,
    pub(super) id: OperationContractId,
    pub(super) session_binding: Arc<dyn SessionBinding>,
}

impl OperationSpec<NorthDomain> for CatalogOperation {
    type Input = WireCatalogRequest;
    type Output = WireCatalogResponse;

    fn descriptor(&self) -> OperationDescriptor {
        OperationDescriptor {
            id: self.id.clone(),
            title: "Read agents, authorized model bindings, capabilities, and tools".to_owned(),
            description: None,
            input_schema: catalog_input_schema().into(),
            output_schema: catalog_output_schema().into(),
            scope: Scope::Extension(self.id.name.clone()),
            resources: vec![ResourceKind::Session],
            requires: CapabilitySet::new(),
            side_effect: SideEffect::ReadOnly,
            mode: InvocationMode::Immediate,
            idempotency: north_operation_api::Idempotency::Natural,
        }
    }
}

impl OperationHandler<NorthDomain> for CatalogOperation {
    fn invoke<'a>(
        &'a self,
        context: &'a InvocationContext,
        resource: &'a ResourceRef,
        _input: WireCatalogRequest,
    ) -> RuntimeFuture<'a, InvocationOutcome<WireCatalogResponse>> {
        Box::pin(async move {
            let invocation = InvocationView::from_context(context);
            let ResourceRef::Session(session) = resource else {
                return Err(RuntimeError::NotFound);
            };
            let policy = self
                .session_binding
                .session_agent_policy(invocation.principal(), session)
                .await?;
            let session_policy = match policy {
                Some(SessionAgentPolicy::Fixed(agent)) => WireSessionPolicy::Fixed { agent },
                Some(SessionAgentPolicy::WorkspaceAllowList(agents)) => {
                    WireSessionPolicy::WorkspaceAllowList { agents }
                }
                Some(SessionAgentPolicy::WorkspaceAllAuthorized) => {
                    WireSessionPolicy::WorkspaceAllAuthorized
                }
                None => WireSessionPolicy::None,
            };
            let services = &self.service.inner.services;
            let default_agent = services
                .agents
                .default_agent()
                .map(|def| def.id.as_str().to_owned());
            let agents = services
                .agents
                .list()
                .into_iter()
                .map(|def| {
                    let (default_binding, default_provider, default_model) = match &def.model {
                        None => (None, None, None),
                        Some(ModelSelection::Binding(alias)) => {
                            (Some(alias.as_str().to_owned()), None, None)
                        }
                        Some(ModelSelection::Model { provider, model }) => (
                            None,
                            Some(provider.as_str().to_owned()),
                            Some(model.as_str().to_owned()),
                        ),
                    };
                    let default_reasoning = Some(match def.reasoning {
                        ReasoningRequest::Disabled => "off".to_owned(),
                        ReasoningRequest::Effort(e) => {
                            format!("effort:{}", crate::execution::effort_name(e))
                        }
                        ReasoningRequest::Budget(tokens) => format!("budget:{tokens}"),
                        _ => "auto".to_owned(),
                    });
                    WireAgentInfo {
                        id: def.id.as_str().to_owned(),
                        name: def.name.as_str().to_owned(),
                        description: def.description.as_ref().map(|d| d.as_str().to_owned()),
                        default_binding,
                        default_provider,
                        default_model,
                        default_reasoning,
                    }
                })
                .collect();
            let default_binding = services
                .models
                .default_binding()
                .map(|b| b.alias.as_str().to_owned());
            let bindings = services
                .models
                .list()
                .into_iter()
                .map(|b| project_binding(&b, default_binding.as_deref()))
                .collect();
            let tools =
                ToolSnapshot::collect_with(&services.providers, &DiscoveryLimits::default())
                    .await
                    .map(|snapshot| {
                        snapshot
                            .list()
                            .into_iter()
                            .map(|entry| WireToolInfo {
                                name: entry.spec.name.as_str().to_owned(),
                                extension: entry.id.extension.as_str().to_owned(),
                                description: entry.spec.description,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
            Ok(InvocationOutcome::Returned(WireCatalogResponse {
                session_policy,
                default_agent,
                default_binding,
                agents,
                bindings,
                tools,
            }))
        })
    }
}

fn project_binding(desc: &BindingDescriptor, default_alias: Option<&str>) -> WireBindingInfo {
    let caps = &desc.capabilities;
    let r = caps.reasoning();
    let input_modalities = caps
        .modalities()
        .input()
        .iter()
        .map(|(modality, limits)| WireModalityLimit {
            modality: modality_name(*modality).to_owned(),
            mime_types: limits
                .mime_types()
                .iter()
                .map(|m| m.as_str().to_owned())
                .collect(),
            max_bytes: limits.max_bytes(),
            max_count: limits.max_count(),
        })
        .collect();
    WireBindingInfo {
        alias: desc.alias.as_str().to_owned(),
        provider: desc.model.provider.as_str().to_owned(),
        model: desc.model.model.as_str().to_owned(),
        is_default: default_alias == Some(desc.alias.as_str()),
        max_context: caps.max_context(),
        max_input: caps.max_input(),
        max_output: caps.max_output(),
        min_output: caps.min_output(),
        input_modalities,
        reasoning: WireReasoningCaps {
            supported: r.supported(),
            can_disable: r.can_disable(),
            efforts: r
                .efforts()
                .iter()
                .map(|e| crate::execution::effort_name(*e).to_owned())
                .collect(),
            default_effort: r
                .default_effort()
                .map(|e| crate::execution::effort_name(e).to_owned()),
            supports_budget: r.supports_budget(),
            max_budget: r.max_budget(),
        },
    }
}

fn modality_name(modality: Modality) -> &'static str {
    match modality {
        Modality::Text => "text",
        Modality::Image => "image",
        Modality::Audio => "audio",
        Modality::Video => "video",
        Modality::Document => "document",
        _ => "other",
    }
}
