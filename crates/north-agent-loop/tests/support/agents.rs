//! In-memory agent registry fixture.

use super::R;
use norte_core::{GenerationParams, ReasoningRequest};
use north_agents::{AgentDefinition, AgentId, AgentName, AgentRegistry, Instructions};
use north_tools::ToolSelection;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Deterministic registry with an explicit default.
#[derive(Default)]
pub struct Registry {
    entries: BTreeMap<AgentId, Arc<AgentDefinition>>,
    default: Option<AgentId>,
}

impl Registry {
    /// An empty registry without a default.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds one definition, replacing any definition with the same identity.
    pub fn add(&mut self, definition: AgentDefinition) {
        self.entries
            .insert(definition.id.clone(), Arc::new(definition));
    }

    /// Selects the default agent, which must already be registered.
    ///
    /// # Errors
    /// Returns a diagnostic for an unknown identity.
    pub fn with_default(mut self, id: &str) -> R<Self> {
        let id = AgentId::new(id)?;
        if !self.entries.contains_key(&id) {
            return Err(format!("default agent {id:?} is not registered").into());
        }
        self.default = Some(id);
        Ok(self)
    }
}

impl AgentRegistry for Registry {
    fn list(&self) -> Vec<Arc<AgentDefinition>> {
        self.entries.values().cloned().collect()
    }

    fn get(&self, id: &AgentId) -> Option<Arc<AgentDefinition>> {
        self.entries.get(id).cloned()
    }

    fn default_agent(&self) -> Option<Arc<AgentDefinition>> {
        self.default
            .as_ref()
            .and_then(|id| self.entries.get(id))
            .cloned()
    }
}

/// One inert definition with default model selection and no tools.
///
/// # Errors
/// Returns a diagnostic when an identity is invalid.
pub fn definition(id: &str) -> R<AgentDefinition> {
    Ok(AgentDefinition {
        id: AgentId::new(id)?,
        name: AgentName::new(id)?,
        description: None,
        instructions: Instructions::new(format!("{id} instructions"))?,
        model: None,
        generation: GenerationParams::default(),
        reasoning: ReasoningRequest::default(),
        tools: ToolSelection::default(),
    })
}
