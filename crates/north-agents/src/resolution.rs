//! Consumer-scoped resolution of one definition.

use crate::definition::AgentDefinition;
use crate::error::AgentResolutionError;
use crate::resolved::ResolvedAgent;
use north_inference_api::ModelCatalog;
use north_tools::ToolSnapshot;
use norte_core::ModelRequest;
use std::sync::Arc;

impl AgentDefinition {
    /// Resolves this definition against one consumer's authorized catalog and
    /// authenticated tool snapshot.
    ///
    /// The operation performs no I/O, consults no provider, builds no
    /// snapshot and runs no inference: the consumer supplies both views. The
    /// minimal native request validates only properties known from the
    /// definition; it makes no claim about a future conversation, its tokens,
    /// context or continuity.
    ///
    /// # Errors
    /// Returns a typed resolution error for invalid generation parameters, an
    /// unavailable or ambiguous model selection, a missing default binding, a
    /// tool composition failure, or a binding whose capabilities cannot serve
    /// the composed request.
    pub fn resolve(
        self: Arc<Self>,
        models: &dyn ModelCatalog,
        tools: &ToolSnapshot,
    ) -> Result<ResolvedAgent, AgentResolutionError> {
        self.generation
            .validate()
            .map_err(AgentResolutionError::InvalidGeneration)?;

        let binding = match &self.model {
            Some(selection) => models
                .resolve(selection)
                .map_err(AgentResolutionError::ModelSelection)?,
            None => models
                .default_binding()
                .ok_or(AgentResolutionError::MissingDefaultBinding)?,
        };

        let composed = tools
            .compose_resolved(&self.tools)
            .map_err(AgentResolutionError::ToolComposition)?;

        let mut request = ModelRequest::new(binding.model.clone(), Vec::new());
        request.reasoning = self.reasoning;
        request.params = self.generation.clone();
        request.tools = composed.registry().specs();

        binding
            .capabilities
            .check_request(&binding.model, &request)
            .map_err(AgentResolutionError::IncompatibleCapabilities)?;
        binding
            .capabilities
            .validate_request(&request)
            .map_err(AgentResolutionError::IncompatibleCapabilities)?;

        Ok(ResolvedAgent::new(self, binding, composed))
    }
}
