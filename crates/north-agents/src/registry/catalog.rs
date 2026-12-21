//! Immutable official registry implementation.

use crate::definition::AgentDefinition;
use crate::identity::AgentId;
use crate::registry::AgentRegistry;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Immutable identity-ordered definitions with one optional explicit default.
pub(crate) struct Catalog {
    definitions: BTreeMap<AgentId, Arc<AgentDefinition>>,
    default: Option<AgentId>,
}

impl Catalog {
    /// Builds a catalog from already validated unique definitions.
    pub(crate) fn new(
        definitions: BTreeMap<AgentId, Arc<AgentDefinition>>,
        default: Option<AgentId>,
    ) -> Self {
        Self {
            definitions,
            default,
        }
    }
}

impl AgentRegistry for Catalog {
    fn list(&self) -> Vec<Arc<AgentDefinition>> {
        self.definitions.values().cloned().collect()
    }

    fn get(&self, id: &AgentId) -> Option<Arc<AgentDefinition>> {
        self.definitions.get(id).cloned()
    }

    fn default_agent(&self) -> Option<Arc<AgentDefinition>> {
        self.default.as_ref().and_then(|id| self.get(id))
    }
}
