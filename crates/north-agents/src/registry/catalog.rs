//! Immutable official registry implementation.

use crate::definition::AgentDefinition;
use crate::error::AgentConfigError;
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
    /// Builds a complete catalog, rejecting duplicates and a missing default.
    ///
    /// # Errors
    /// Returns [`AgentConfigError::DuplicateAgent`] or
    /// [`AgentConfigError::MissingDefault`]; a partially valid catalog is
    /// never produced.
    pub(crate) fn new(
        definitions: impl IntoIterator<Item = Arc<AgentDefinition>>,
        default: Option<AgentId>,
    ) -> Result<Self, AgentConfigError> {
        let mut ordered = BTreeMap::new();
        for definition in definitions {
            let id = definition.id.clone();
            if ordered.insert(id.clone(), definition).is_some() {
                return Err(AgentConfigError::DuplicateAgent(id));
            }
        }
        if let Some(id) = &default
            && !ordered.contains_key(id)
        {
            return Err(AgentConfigError::MissingDefault(id.clone()));
        }
        Ok(Self {
            definitions: ordered,
            default,
        })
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
