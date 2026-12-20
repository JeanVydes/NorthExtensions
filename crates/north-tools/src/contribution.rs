//! One tool offered by an extension.

use crate::error::ToolCompositionError;
use crate::identity::ToolGroupId;
use crate::identity::ToolId;
use norte_core::{AnyFunction, ToolKind};
use std::collections::BTreeSet;
use std::sync::Arc;

/// A function tool and the extension-local groups it belongs to.
///
/// Name, description, schema and kind live in the validated [`norte_core::ToolSpec`]
/// obtained from the function; they are never repeated here.
pub struct ToolContribution {
    /// Host-executable function.
    pub function: Arc<dyn AnyFunction>,
    /// Zero or more extension-local group labels.
    pub groups: BTreeSet<ToolGroupId>,
}

impl ToolContribution {
    /// Validates that this contribution is a host-executed function tool.
    ///
    /// # Errors
    /// Returns the SDK failure for an invalid declaration and the typed
    /// composition error for provider-executed or provider-schema tools.
    pub(crate) fn validate(
        &self,
        extension: &north_extension_api::ExtensionId,
    ) -> Result<(ToolId, norte_core::ToolSpec), ToolCompositionError> {
        let spec =
            self.function
                .spec()
                .map_err(|source| ToolCompositionError::InvalidContribution {
                    provider: extension.clone(),
                    source,
                })?;
        if spec.kind != ToolKind::Function {
            return Err(ToolCompositionError::UnsupportedToolKind {
                id: ToolId {
                    extension: extension.clone(),
                    name: spec.name.clone(),
                },
                kind: spec.kind,
            });
        }
        let id = ToolId {
            extension: extension.clone(),
            name: spec.name.clone(),
        };
        if spec.declaration.is_some() {
            // A provider-side declaration is not a host-executable function.
            return Err(ToolCompositionError::ProviderManagedDeclaration(id));
        }
        Ok((id, spec))
    }
}
