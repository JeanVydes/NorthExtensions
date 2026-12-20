//! Immutable snapshot of available tools and native registry composition.

use crate::error::ToolCompositionError;
use crate::identity::{ToolGroupId, ToolId};
use crate::provider::ToolProviderContract;
use crate::rename::RenamedFunction;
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
    /// Validated declaration.
    pub spec: ToolSpec,
}

struct Entry {
    groups: BTreeSet<ToolGroupId>,
    spec: ToolSpec,
    function: Arc<dyn AnyFunction>,
}

/// Immutable view of the contributions one consumer received.
///
/// It is not an execution registry: [`Self::compose`] builds the native
/// [`ToolRegistry`], whose declarations and executors always come from this
/// same snapshot. A later provider update never changes an existing snapshot.
pub struct ToolSnapshot {
    extensions: BTreeSet<ExtensionId>,
    entries: BTreeMap<ToolId, Entry>,
}

impl ToolSnapshot {
    /// Consults every authenticated provider exactly once.
    ///
    /// # Errors
    /// Returns a typed error for a failed provider (never an empty catalog),
    /// an invalid contribution, an unsupported tool kind or a duplicate
    /// local identity.
    pub async fn collect(
        providers: &[ProvidedServiceRef<ToolProviderContract>],
    ) -> Result<Self, ToolCompositionError> {
        let mut extensions = BTreeSet::new();
        let mut entries: BTreeMap<ToolId, Entry> = BTreeMap::new();
        for provider in providers {
            extensions.insert(provider.provider.clone());
            let contributions = provider.service.tools().await.map_err(|source| {
                ToolCompositionError::ProviderUnavailable {
                    provider: provider.provider.clone(),
                    source,
                }
            })?;
            for contribution in contributions {
                let (id, spec) = contribution.validate(&provider.provider)?;
                if entries.contains_key(&id) {
                    return Err(ToolCompositionError::DuplicateToolIdentity(id));
                }
                entries.insert(
                    id,
                    Entry {
                        groups: contribution.groups,
                        spec,
                        function: contribution.function,
                    },
                );
            }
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

    /// One available tool by identity.
    #[must_use]
    pub fn find(&self, id: &ToolId) -> Option<AvailableTool> {
        self.entries.get(id).map(|entry| AvailableTool {
            id: id.clone(),
            groups: entry.groups.clone(),
            spec: entry.spec.clone(),
        })
    }

    /// Builds a native registry from an explicit selection.
    ///
    /// Includes resolve first and are unified by identity; excludes then
    /// remove; aliases rename only selected tools; exposed names must be
    /// unique. An empty selection contains zero tools.
    ///
    /// # Errors
    /// Returns a typed error for unknown selectors, aliases outside the
    /// selection, duplicate aliases, exposed-name collisions or a registry
    /// rejection.
    pub fn compose(&self, selection: &ToolSelection) -> Result<ToolRegistry, ToolCompositionError> {
        let included = self.resolve_selectors(&selection.include)?;
        let excluded = self.resolve_selectors(&selection.exclude)?;
        let selected: BTreeSet<ToolId> = included.difference(&excluded).cloned().collect();
        let aliases = validated_aliases(selection, &selected)?;
        let functions = self.exposed_functions(&selected, &aliases)?;
        ToolRegistry::with_tools(functions).map_err(ToolCompositionError::RegistryRejected)
    }

    fn exposed_functions(
        &self,
        selected: &BTreeSet<ToolId>,
        aliases: &BTreeMap<ToolId, ToolName>,
    ) -> Result<Vec<Arc<dyn AnyFunction>>, ToolCompositionError> {
        let mut names: BTreeMap<ToolName, ToolId> = BTreeMap::new();
        let mut functions: Vec<Arc<dyn AnyFunction>> = Vec::with_capacity(selected.len());
        for id in selected {
            let entry = self
                .entries
                .get(id)
                .ok_or_else(|| ToolCompositionError::UnknownTool(id.clone()))?;
            let exposed = aliases
                .get(id)
                .cloned()
                .unwrap_or_else(|| entry.spec.name.clone());
            if names.insert(exposed.clone(), id.clone()).is_some() {
                return Err(ToolCompositionError::NameCollision(exposed));
            }
            functions.push(match aliases.get(id) {
                Some(name) => Arc::new(RenamedFunction::new(entry.function.clone(), name.clone())),
                None => entry.function.clone(),
            });
        }
        Ok(functions)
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
