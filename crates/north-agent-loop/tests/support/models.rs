//! Deterministic model catalog fixture.

use super::R;
use norte_core::{
    GenerationCapabilities, GenerationSupport, Modality, ModelId, ModelRef, ProviderId, Reasoning,
    SupportedParam, ToolKind,
};
use north_inference_api::{BindingDescriptor, ModelCatalog, ModelSelection, SelectionError};
use north_selection::BindingAlias;
use std::collections::BTreeMap;

/// Catalog of explicitly installed bindings.
#[derive(Default)]
pub struct Catalog {
    entries: BTreeMap<BindingAlias, BindingDescriptor>,
    default: Option<BindingAlias>,
}

impl Catalog {
    /// An empty catalog without a default.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Installs one binding under a local alias.
    ///
    /// # Errors
    /// Returns a diagnostic when an identity is invalid.
    pub fn add(&mut self, alias: &str, provider: &str, model: &str) -> R<&mut Self> {
        let alias = BindingAlias::new(alias)?;
        let capabilities = GenerationCapabilities::builder()
            .input(Modality::Text)
            .output(Modality::Text)
            .tool_kind(ToolKind::Function)
            .reasoning(
                Reasoning::builder()
                    .supported(true)
                    .supports_budget(true)
                    .max_budget(1024)
                    .build()?,
            )
            .generation(
                GenerationSupport::builder()
                    .supported(SupportedParam::Temperature)
                    .supported(SupportedParam::TopP)
                    .supported(SupportedParam::MaxOutputTokens)
                    .supported(SupportedParam::Seed)
                    .supported(SupportedParam::StopSequences)
                    .build(),
            )
            .build()?;
        let descriptor = BindingDescriptor {
            alias: alias.clone(),
            model: ModelRef::new(ProviderId::new(provider)?, ModelId::new(model)?),
            capabilities,
        };
        self.entries.insert(alias, descriptor);
        Ok(self)
    }

    /// Installs one binding with custom capability metadata.
    ///
    /// # Errors
    /// Returns a diagnostic when an identity is invalid.
    pub fn add_with_capabilities(
        &mut self,
        alias: &str,
        provider: &str,
        model: &str,
        capabilities: GenerationCapabilities,
    ) -> R<&mut Self> {
        let alias = BindingAlias::new(alias)?;
        let descriptor = BindingDescriptor {
            alias: alias.clone(),
            model: ModelRef::new(ProviderId::new(provider)?, ModelId::new(model)?),
            capabilities,
        };
        self.entries.insert(alias, descriptor);
        Ok(self)
    }

    /// Selects the default binding, which must already be installed.
    ///
    /// # Errors
    /// Returns a diagnostic for an unknown alias.
    pub fn with_default(mut self, alias: &str) -> R<Self> {
        let alias = BindingAlias::new(alias)?;
        if !self.entries.contains_key(&alias) {
            return Err(format!("default binding {alias:?} is not installed").into());
        }
        self.default = Some(alias);
        Ok(self)
    }
}

impl ModelCatalog for Catalog {
    fn list(&self) -> Vec<BindingDescriptor> {
        self.entries.values().cloned().collect()
    }

    fn resolve(&self, selection: &ModelSelection) -> Result<BindingDescriptor, SelectionError> {
        match selection {
            ModelSelection::Binding(alias) => self
                .entries
                .get(alias)
                .cloned()
                .ok_or_else(|| SelectionError::BindingUnavailable(alias.clone())),
            ModelSelection::Model { provider, model } => {
                let mut matches = self.entries.values().filter(|entry| {
                    &entry.model.provider == provider && &entry.model.model == model
                });
                match (matches.next(), matches.next()) {
                    (Some(found), None) => Ok(found.clone()),
                    (None, _) => Err(SelectionError::ModelUnavailable {
                        provider: provider.clone(),
                        model: model.clone(),
                    }),
                    _ => Err(SelectionError::AmbiguousModel {
                        provider: provider.clone(),
                        model: model.clone(),
                    }),
                }
            }
        }
    }

    fn default_binding(&self) -> Option<BindingDescriptor> {
        self.default
            .as_ref()
            .and_then(|alias| self.entries.get(alias))
            .cloned()
    }
}
