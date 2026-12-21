//! Loading the official registry from the assigned configuration tree.

mod decode;
mod files;
mod model;
mod tools;

use crate::definition::AgentDefinition;
use crate::error::AgentConfigError;
use crate::identity::AgentId;
use crate::registry::AgentRegistry;
use crate::registry::catalog::Catalog;
use decode::{AgentDocument, decode_toml};
use files::{
    Budget, CONFIG_BYTES, DEFINITION_BYTES, MAX_ENTRIES, READ_BUDGET, display_path, read_bounded,
};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

/// Maximum agent definitions loaded into one registry.
const MAX_DEFINITIONS: usize = 128;

/// The only fields `config.toml` admits.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PluginConfig {
    default: Option<String>,
}

/// Loads every definition under `directory` into one complete registry.
///
/// An absent `config.toml` or `agents/` directory is an empty registry, not an
/// error. Any invalid file aborts the whole load: no partial registry is
/// published.
pub(crate) fn load_registry(directory: &Path) -> Result<Arc<dyn AgentRegistry>, AgentConfigError> {
    let mut budget = Budget::new(READ_BUDGET);
    let default = load_default(directory, &mut budget)?;
    let definitions = load_definitions(directory, &mut budget)?;
    if let Some(id) = &default
        && !definitions.contains_key(id)
    {
        return Err(AgentConfigError::MissingDefault {
            id: id.clone(),
            path: display_path(directory, &directory.join("config.toml")),
        });
    }
    Ok(Arc::new(Catalog::new(definitions, default)))
}

fn load_default(
    directory: &Path,
    budget: &mut Budget,
) -> Result<Option<AgentId>, AgentConfigError> {
    let path = directory.join("config.toml");
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(AgentConfigError::Io {
                path: display_path(directory, &path),
                source,
            });
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(AgentConfigError::NonRegularFile {
            path: display_path(directory, &path),
        });
    }
    let text = read_bounded(directory, &path, CONFIG_BYTES, budget)?;
    let config: PluginConfig = decode_toml(directory, &path, &text)?;
    config
        .default
        .map(AgentId::new)
        .transpose()
        .map_err(|source| AgentConfigError::InvalidValue {
            path: display_path(directory, &path),
            source,
        })
}

fn load_definitions(
    directory: &Path,
    budget: &mut Budget,
) -> Result<BTreeMap<AgentId, Arc<AgentDefinition>>, AgentConfigError> {
    let agents = directory.join("agents");
    let metadata = match std::fs::symlink_metadata(&agents) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(source) => {
            return Err(AgentConfigError::Io {
                path: display_path(directory, &agents),
                source,
            });
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(AgentConfigError::NonRegularFile {
            path: display_path(directory, &agents),
        });
    }

    let mut names = Vec::new();
    for entry in std::fs::read_dir(&agents).map_err(|source| AgentConfigError::Io {
        path: display_path(directory, &agents),
        source,
    })? {
        let entry = entry.map_err(|source| AgentConfigError::Io {
            path: display_path(directory, &agents),
            source,
        })?;
        if names.len() >= MAX_ENTRIES {
            return Err(AgentConfigError::LimitExceeded {
                path: display_path(directory, &agents),
            });
        }
        names.push(entry.file_name());
    }
    names.sort();

    let mut definitions = BTreeMap::new();
    for name in names {
        let path = agents.join(&name);
        if path.extension().and_then(std::ffi::OsStr::to_str) != Some("toml") {
            continue;
        }
        let metadata = std::fs::symlink_metadata(&path).map_err(|source| AgentConfigError::Io {
            path: display_path(directory, &path),
            source,
        })?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(AgentConfigError::NonRegularFile {
                path: display_path(directory, &path),
            });
        }
        if definitions.len() >= MAX_DEFINITIONS {
            return Err(AgentConfigError::LimitExceeded {
                path: display_path(directory, &path),
            });
        }
        let text = read_bounded(directory, &path, DEFINITION_BYTES, budget)?;
        let document: AgentDocument = decode_toml(directory, &path, &text)?;
        let definition = Arc::new(document.into_definition(directory, &path, budget)?);
        let id = definition.id.clone();
        if definitions.insert(id.clone(), definition).is_some() {
            return Err(AgentConfigError::DuplicateAgent {
                id,
                path: display_path(directory, &path),
            });
        }
    }
    Ok(definitions)
}
