//! Shared typed doubles for the `north-agents` contract tests.
#![allow(dead_code, reason = "each test binary uses a subset of the fixtures")]
#![allow(
    clippy::disallowed_types,
    clippy::disallowed_methods,
    clippy::disallowed_macros,
    clippy::expect_used,
    reason = "tool doubles implement the SDK AnyFunction boundary, whose schemas are serde_json values"
)]

use norte_core::{
    AnyFunction, GenerationCapabilities, GenerationParams, Modality, ModelId, ModelRef, ProviderId,
    Reasoning, ReasoningEffort, ReasoningRequest, Result as SdkResult, ToolContext, ToolKind,
    ToolName, ToolOutput,
};
use north_agents::{AgentDefinition, AgentId, AgentName, Instructions};
use north_extension_api::{ExtensionId, ProvidedServiceRef};
use north_inference_api::{BindingDescriptor, ModelCatalog, ModelSelection, SelectionError};
use north_selection::BindingAlias;
use north_tools::{
    ToolContribution, ToolGroupId, ToolProvider, ToolProviderContract, ToolProviderError,
    ToolSnapshot,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A deterministic catalog double with one optional explicit default.
pub struct Catalog {
    bindings: Vec<BindingDescriptor>,
    default: Option<BindingDescriptor>,
}

impl Catalog {
    pub fn new(bindings: Vec<BindingDescriptor>, default: Option<BindingDescriptor>) -> Self {
        Self { bindings, default }
    }
}

impl ModelCatalog for Catalog {
    fn list(&self) -> Vec<BindingDescriptor> {
        self.bindings.clone()
    }

    fn resolve(&self, selection: &ModelSelection) -> Result<BindingDescriptor, SelectionError> {
        match selection {
            ModelSelection::Binding(alias) => self
                .bindings
                .iter()
                .find(|binding| &binding.alias == alias)
                .cloned()
                .ok_or_else(|| SelectionError::BindingUnavailable(alias.clone())),
            ModelSelection::Model { provider, model } => {
                let matching: Vec<&BindingDescriptor> = self
                    .bindings
                    .iter()
                    .filter(|binding| {
                        &binding.model.provider == provider && &binding.model.model == model
                    })
                    .collect();
                match matching.as_slice() {
                    [] => Err(SelectionError::ModelUnavailable {
                        provider: provider.clone(),
                        model: model.clone(),
                    }),
                    [one] => Ok((*one).clone()),
                    _ => Err(SelectionError::AmbiguousModel {
                        provider: provider.clone(),
                        model: model.clone(),
                    }),
                }
            }
        }
    }

    fn default_binding(&self) -> Option<BindingDescriptor> {
        self.default.clone()
    }
}

/// A binding with text-only capabilities.
pub fn binding(alias: &str, provider: &str, model: &str) -> BindingDescriptor {
    binding_with_capabilities(alias, provider, model, text_capabilities())
}

/// A binding with explicit effective capabilities.
pub fn binding_with_capabilities(
    alias: &str,
    provider: &str,
    model: &str,
    capabilities: GenerationCapabilities,
) -> BindingDescriptor {
    BindingDescriptor {
        alias: BindingAlias::new(alias).expect("fixture alias"),
        model: ModelRef::new(
            ProviderId::new(provider).expect("fixture provider"),
            ModelId::new(model).expect("fixture model"),
        ),
        capabilities,
    }
}

/// One validated extension identity.
pub fn extension_id(value: &str) -> ExtensionId {
    ExtensionId::new(value.to_owned()).expect("fixture extension")
}

/// Text input and output only.
pub fn text_capabilities() -> GenerationCapabilities {
    GenerationCapabilities::builder()
        .input(Modality::Text)
        .output(Modality::Text)
        .build()
        .expect("fixture capabilities")
}

/// Text plus host function tools and a forced tool choice.
pub fn tool_capabilities() -> GenerationCapabilities {
    GenerationCapabilities::builder()
        .input(Modality::Text)
        .output(Modality::Text)
        .tool_kind(ToolKind::Function)
        .feature(norte_core::Feature::ForcedToolChoice)
        .build()
        .expect("fixture capabilities")
}

/// Text plus the given reasoning efforts and optional budget support.
pub fn reasoning_capabilities(
    efforts: impl IntoIterator<Item = ReasoningEffort>,
    budget: bool,
) -> GenerationCapabilities {
    let mut reasoning = Reasoning::builder().supported(true).efforts(efforts);
    if budget {
        reasoning = reasoning.supports_budget(true).max_budget(16_384);
    }
    GenerationCapabilities::builder()
        .input(Modality::Text)
        .output(Modality::Text)
        .reasoning(reasoning.build().expect("fixture reasoning"))
        .build()
        .expect("fixture capabilities")
}

/// One host-executed function double.
struct StubTool {
    name: String,
    schema: Value,
    calls: Arc<AtomicUsize>,
}

impl std::fmt::Debug for StubTool {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("StubTool").field(&self.name).finish()
    }
}

#[async_trait::async_trait]
impl AnyFunction for StubTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &'static str {
        "fixture tool"
    }

    fn parameters_schema(&self) -> &Value {
        &self.schema
    }

    async fn execute(&self, _context: &ToolContext, _arguments: &Value) -> SdkResult<ToolOutput> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ToolOutput::text(format!("ran {}", self.name)))
    }
}

/// A tool contribution source publishing the given tool names.
#[derive(Clone)]
pub struct StubProvider {
    extension: ExtensionId,
    tools: Vec<Arc<dyn AnyFunction>>,
    groups: BTreeSet<ToolGroupId>,
    calls: Arc<AtomicUsize>,
}

/// Builds a provider double owning `names` under one extension identity.
pub fn provider(extension: &str, names: &[&str], groups: &[&str]) -> StubProvider {
    let calls = Arc::new(AtomicUsize::new(0));
    StubProvider {
        extension: ExtensionId::new(extension.to_owned()).expect("fixture extension"),
        tools: names
            .iter()
            .map(|name| {
                Arc::new(StubTool {
                    name: (*name).to_owned(),
                    schema: json!({"type": "object"}),
                    calls: Arc::clone(&calls),
                }) as Arc<dyn AnyFunction>
            })
            .collect(),
        groups: groups
            .iter()
            .map(|group| ToolGroupId::new(*group).expect("fixture group"))
            .collect(),
        calls,
    }
}

impl StubProvider {
    /// Executions observed by this provider's tools.
    pub fn executions(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl ToolProvider for StubProvider {
    async fn tools(&self) -> Result<Vec<ToolContribution>, ToolProviderError> {
        Ok(self
            .tools
            .iter()
            .map(|function| ToolContribution {
                function: Arc::clone(function),
                groups: self.groups.clone(),
            })
            .collect())
    }
}

/// Authenticated reference to one provider double.
pub fn provider_ref(provider: &StubProvider) -> ProvidedServiceRef<ToolProviderContract> {
    ProvidedServiceRef {
        provider: provider.extension.clone(),
        service: Arc::new(provider.clone()),
    }
}

/// Collects one snapshot from provider references.
pub async fn snapshot(providers: &[ProvidedServiceRef<ToolProviderContract>]) -> ToolSnapshot {
    ToolSnapshot::collect(providers)
        .await
        .expect("fixture providers compose")
}

/// One validated tool name.
pub fn tool_name(value: &str) -> ToolName {
    ToolName::new(value).expect("fixture tool name")
}

/// A definition with valid defaults; callers override the fields under test.
pub fn definition(id: &str) -> AgentDefinition {
    AgentDefinition {
        id: AgentId::new(id).expect("fixture id"),
        name: AgentName::new("Fixture Agent").expect("fixture name"),
        description: None,
        instructions: Instructions::new("Do the fixture task.").expect("fixture instructions"),
        model: None,
        generation: GenerationParams::default(),
        reasoning: ReasoningRequest::default(),
        tools: north_tools::ToolSelection::default(),
    }
}
