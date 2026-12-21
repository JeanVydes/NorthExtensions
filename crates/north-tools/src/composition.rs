//! Immutable snapshot of available tools and native registry composition.

use crate::adapter::{CapturedFunction, ToolAccess};
use crate::discovery::{DiscoveryLimits, declaration_bytes};
use crate::error::{DiscoveryResource, ToolCompositionError};
use crate::identity::{ToolGroupId, ToolId};
use crate::provider::{ToolProvider, ToolProviderContract, ToolProviderError};
use crate::resolved::ComposedTools;
use crate::selection::{ToolSelection, ToolSelector};
use norte_core::{AnyFunction, ToolName, ToolRegistry, ToolSpec};
use north_extension_api::{ExtensionId, ProvidedServiceRef};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Public descriptive view of one available tool.
///
/// It never exposes the executor.
#[derive(Clone, Debug)]
pub struct AvailableTool {
    /// Identity with authentic extension provenance.
    pub id: ToolId,
    /// Extension-local groups.
    pub groups: BTreeSet<ToolGroupId>,
    /// Validated declaration captured at collection.
    pub spec: ToolSpec,
}

struct Entry {
    groups: BTreeSet<ToolGroupId>,
    spec: ToolSpec,
    function: Arc<dyn AnyFunction>,
    provider: Arc<dyn ToolProvider>,
}

/// Immutable view of the contributions one consumer received.
///
/// It is not an execution registry: composition builds the native
/// [`ToolRegistry`] from this same snapshot, whose declarations and executors
/// never change when a provider updates later.
pub struct ToolSnapshot {
    extensions: BTreeSet<ExtensionId>,
    entries: BTreeMap<ToolId, Entry>,
}

impl ToolSnapshot {
    /// Consults every authenticated provider exactly once with default bounds.
    ///
    /// # Errors
    /// Returns a typed error for a failed, cancelled or blocked provider
    /// (never an empty catalog), an exhausted bound, an invalid contribution
    /// or a duplicate local identity.
    pub async fn collect(
        providers: &[ProvidedServiceRef<ToolProviderContract>],
    ) -> Result<Self, ToolCompositionError> {
        Self::collect_with(providers, &DiscoveryLimits::default()).await
    }

    /// Consults every authenticated provider with explicit bounds.
    ///
    /// # Errors
    /// As [`Self::collect`].
    pub async fn collect_with(
        providers: &[ProvidedServiceRef<ToolProviderContract>],
        limits: &DiscoveryLimits,
    ) -> Result<Self, ToolCompositionError> {
        limits.check(DiscoveryResource::Providers, providers.len())?;
        let mut extensions = BTreeSet::new();
        let mut entries: BTreeMap<ToolId, Entry> = BTreeMap::new();
        let mut retained_bytes = 0_usize;
        for provider in providers {
            extensions.insert(provider.provider.clone());
            let contributions =
                match tokio::time::timeout(limits.wait(), provider.service.tools()).await {
                    Err(_) => {
                        return Err(ToolCompositionError::DiscoveryTimeout {
                            provider: provider.provider.clone(),
                        });
                    }
                    Ok(Err(ToolProviderError::Cancelled)) => {
                        return Err(ToolCompositionError::ProviderCancelled {
                            provider: provider.provider.clone(),
                        });
                    }
                    Ok(Err(source)) => {
                        return Err(ToolCompositionError::ProviderUnavailable {
                            provider: provider.provider.clone(),
                            source,
                        });
                    }
                    Ok(Ok(contributions)) => contributions,
                };
            limits.check(
                DiscoveryResource::ProviderContributions,
                contributions.len(),
            )?;
            for contribution in contributions {
                limits.check(DiscoveryResource::Groups, contribution.groups.len())?;
                let (id, spec) = contribution.validate(&provider.provider)?;
                retained_bytes = retained_bytes.saturating_add(declaration_bytes(&spec));
                limits.check(DiscoveryResource::DeclarationBytes, retained_bytes)?;
                if entries.contains_key(&id) {
                    return Err(ToolCompositionError::DuplicateToolIdentity(id));
                }
                entries.insert(
                    id,
                    Entry {
                        groups: contribution.groups,
                        spec,
                        function: contribution.function,
                        provider: Arc::clone(&provider.service),
                    },
                );
            }
            limits.check(DiscoveryResource::Contributions, entries.len())?;
        }
        Ok(Self {
            extensions,
            entries,
        })
    }

    /// Every available tool in identity order.
    #[must_use]
    pub fn list(&self) -> Vec<AvailableTool> {
        self.entries
            .iter()
            .map(|(id, entry)| AvailableTool {
                id: id.clone(),
                groups: entry.groups.clone(),
                spec: entry.spec.clone(),
            })
            .collect()
    }

    /// Rechecks disclosure against the original provider, independently of selection.
    #[must_use]
    pub fn permits_disclosure(&self, id: &ToolId) -> bool {
        self.entries
            .get(id)
            .is_some_and(|entry| entry.provider.permits_disclosure(&id.name))
    }

    /// One available tool by identity.
    #[must_use]
    pub fn find(&self, id: &ToolId) -> Option<AvailableTool> {
        self.entries.get(id).map(|entry| AvailableTool {
            id: id.clone(),
            groups: entry.groups.clone(),
            spec: entry.spec.clone(),
        })
    }

    /// Builds the native registry from an explicit selection.
    ///
    /// # Errors
    /// As [`Self::compose_resolved`].
    pub fn compose(&self, selection: &ToolSelection) -> Result<ToolRegistry, ToolCompositionError> {
        Ok(self.compose_resolved(selection)?.into_registry())
    }

    /// Builds the native registry together with its identity correspondence.
    ///
    /// Includes resolve first and are unified by identity; excludes then
    /// remove; aliases rename only selected tools; exposed names must be
    /// unique. An empty selection contains zero tools.
    ///
    /// # Errors
    /// Returns a typed error for unknown selectors, aliases outside the
    /// selection, duplicate aliases, exposed-name collisions or a registry
    /// rejection.
    pub fn compose_resolved(
        &self,
        selection: &ToolSelection,
    ) -> Result<ComposedTools, ToolCompositionError> {
        let included = self.resolve_selectors(&selection.include)?;
        let excluded = self.resolve_selectors(&selection.exclude)?;
        let selected: BTreeSet<ToolId> = included.difference(&excluded).cloned().collect();
        let aliases = validated_aliases(selection, &selected)?;
        let mut identities: BTreeMap<ToolName, ToolId> = BTreeMap::new();
        let mut access = BTreeMap::new();
        let mut functions: Vec<Arc<dyn AnyFunction>> = Vec::with_capacity(selected.len());
        for id in &selected {
            let entry = self
                .entries
                .get(id)
                .ok_or_else(|| ToolCompositionError::UnknownTool(id.clone()))?;
            let mut spec = entry.spec.clone();
            if let Some(exposed) = aliases.get(id) {
                spec.name = exposed.clone();
            }
            if identities.insert(spec.name.clone(), id.clone()).is_some() {
                return Err(ToolCompositionError::NameCollision(spec.name));
            }
            let grant = ToolAccess {
                provider: Arc::clone(&entry.provider),
                name: id.name.clone(),
            };
            access.insert(spec.name.clone(), grant.clone());
            functions.push(Arc::new(CapturedFunction::new(
                entry.function.clone(),
                spec,
                grant,
            )));
        }
        let registry =
            ToolRegistry::with_tools(functions).map_err(ToolCompositionError::RegistryRejected)?;
        Ok(ComposedTools::new(registry, identities, access))
    }

    fn resolve_selectors(
        &self,
        selectors: &[ToolSelector],
    ) -> Result<BTreeSet<ToolId>, ToolCompositionError> {
        let mut selected: BTreeSet<ToolId> = BTreeSet::new();
        for selector in selectors {
            match selector {
                ToolSelector::Tool(id) => {
                    if !self.entries.contains_key(id) {
                        return Err(ToolCompositionError::UnknownTool(id.clone()));
                    }
                    selected.insert(id.clone());
                }
                ToolSelector::Extension(extension) => {
                    if !self.extensions.contains(extension) {
                        return Err(ToolCompositionError::UnknownExtension(extension.clone()));
                    }
                    selected.extend(
                        self.entries
                            .keys()
                            .filter(|id| &id.extension == extension)
                            .cloned(),
                    );
                }
                ToolSelector::Group { extension, group } => {
                    if !self.extensions.contains(extension) {
                        return Err(ToolCompositionError::UnknownExtension(extension.clone()));
                    }
                    let matching: Vec<ToolId> = self
                        .entries
                        .iter()
                        .filter(|(id, entry)| {
                            &id.extension == extension && entry.groups.contains(group)
                        })
                        .map(|(id, _)| id.clone())
                        .collect();
                    if matching.is_empty() {
                        return Err(ToolCompositionError::UnknownGroup {
                            extension: extension.clone(),
                            group: group.clone(),
                        });
                    }
                    selected.extend(matching);
                }
            }
        }
        Ok(selected)
    }
}

fn validated_aliases(
    selection: &ToolSelection,
    selected: &BTreeSet<ToolId>,
) -> Result<BTreeMap<ToolId, ToolName>, ToolCompositionError> {
    let mut aliases: BTreeMap<ToolId, ToolName> = BTreeMap::new();
    for alias in &selection.aliases {
        if !selected.contains(&alias.tool) {
            return Err(ToolCompositionError::AliasForUnselectedTool(
                alias.tool.clone(),
            ));
        }
        if aliases
            .insert(alias.tool.clone(), alias.exposed_name.clone())
            .is_some()
        {
            return Err(ToolCompositionError::DuplicateAlias(alias.tool.clone()));
        }
    }
    Ok(aliases)
}
