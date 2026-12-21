//! One definition resolved against a consumer's effective composition.

use crate::definition::AgentDefinition;
use north_inference_api::BindingDescriptor;
use north_tools::ComposedTools;
use std::sync::Arc;

/// Snapshot of one agent's effective model binding and composed tools.
///
/// It carries no inference service, catalog, provider, supervisor, owner,
/// grant, client, writer or cancellation token. It is a composition snapshot,
/// not an execution authorization: North still validates every inference
/// made with the binding.
pub struct ResolvedAgent {
    definition: Arc<AgentDefinition>,
    binding: BindingDescriptor,
    tools: ComposedTools,
}

impl ResolvedAgent {
    pub(crate) fn new(
        definition: Arc<AgentDefinition>,
        binding: BindingDescriptor,
        tools: ComposedTools,
    ) -> Self {
        Self {
            definition,
            binding,
            tools,
        }
    }

    /// The definition this snapshot resolved.
    #[must_use]
    pub fn definition(&self) -> &AgentDefinition {
        &self.definition
    }

    /// The effective authorized binding.
    #[must_use]
    pub fn binding(&self) -> &BindingDescriptor {
        &self.binding
    }

    /// The composed native tools and their identities.
    #[must_use]
    pub fn tools(&self) -> &ComposedTools {
        &self.tools
    }
}
