//! Native registry with the read-only identity of each exposed name.

use crate::identity::ToolId;
use norte_core::{ToolName, ToolRegistry};
use std::collections::BTreeMap;

/// A composed registry and the correspondence between each model-facing name
/// and the tool identity it came from.
///
/// It owns no second executor set: the registry is the SDK's, and the map is
/// read-only metadata derived from the same validated selection.
pub struct ComposedTools {
    registry: ToolRegistry,
    identities: BTreeMap<ToolName, ToolId>,
}

impl ComposedTools {
    pub(super) fn new(registry: ToolRegistry, identities: BTreeMap<ToolName, ToolId>) -> Self {
        Self {
            registry,
            identities,
        }
    }

    /// The native registry.
    #[must_use]
    pub fn registry(&self) -> &ToolRegistry {
        &self.registry
    }

    /// The original identity behind one exposed name.
    #[must_use]
    pub fn identity(&self, exposed: &ToolName) -> Option<&ToolId> {
        self.identities.get(exposed)
    }

    /// Takes the native registry.
    #[must_use]
    pub fn into_registry(self) -> ToolRegistry {
        self.registry
    }
}
