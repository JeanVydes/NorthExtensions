//! Tool selection document.

use crate::error::AgentConfigError;
use norte_core::ToolName;
use north_extension_api::ExtensionId;
use north_tools::{ToolAlias, ToolGroupId, ToolId, ToolSelection, ToolSelector};
use serde::Deserialize;

/// Maximum selectors in one inclusion or exclusion list.
pub(crate) const MAX_SELECTORS: usize = 256;
/// Maximum aliases of one agent.
pub(crate) const MAX_ALIASES: usize = 256;

/// The tool section of one agent definition.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ToolsDocument {
    #[serde(default)]
    include: Vec<SelectorDocument>,
    #[serde(default)]
    exclude: Vec<SelectorDocument>,
    #[serde(default)]
    aliases: Vec<AliasDocument>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SelectorDocument {
    Exact(ExactToolDocument),
    Group(GroupDocument),
    Extension(ExtensionDocument),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExactToolDocument {
    extension: String,
    tool: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupDocument {
    extension: String,
    group: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExtensionDocument {
    extension: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AliasDocument {
    extension: String,
    tool: String,
    name: String,
}

fn extension(value: &str, file: &str) -> Result<ExtensionId, AgentConfigError> {
    ExtensionId::new(value.to_owned()).map_err(|_| AgentConfigError::InvalidToolSelection {
        path: file.to_owned(),
    })
}

fn tool_name(value: &str, file: &str) -> Result<ToolName, AgentConfigError> {
    ToolName::new(value.to_owned()).map_err(|_| AgentConfigError::InvalidToolSelection {
        path: file.to_owned(),
    })
}

fn tool_id(extension_name: &str, tool: &str, file: &str) -> Result<ToolId, AgentConfigError> {
    Ok(ToolId {
        extension: extension(extension_name, file)?,
        name: tool_name(tool, file)?,
    })
}

impl SelectorDocument {
    fn into_selector(self, file: &str) -> Result<ToolSelector, AgentConfigError> {
        match self {
            Self::Exact(document) => Ok(ToolSelector::Tool(tool_id(
                &document.extension,
                &document.tool,
                file,
            )?)),
            Self::Group(document) => Ok(ToolSelector::Group {
                extension: extension(&document.extension, file)?,
                group: ToolGroupId::new(document.group).map_err(|_| {
                    AgentConfigError::InvalidToolSelection {
                        path: file.to_owned(),
                    }
                })?,
            }),
            Self::Extension(document) => Ok(ToolSelector::Extension(extension(
                &document.extension,
                file,
            )?)),
        }
    }
}

impl ToolsDocument {
    /// Converts the DTO into the native selection.
    pub(crate) fn into_selection(self, file: &str) -> Result<ToolSelection, AgentConfigError> {
        if self.include.len() > MAX_SELECTORS
            || self.exclude.len() > MAX_SELECTORS
            || self.aliases.len() > MAX_ALIASES
        {
            return Err(AgentConfigError::LimitExceeded {
                path: file.to_owned(),
            });
        }
        let include = self
            .include
            .into_iter()
            .map(|document| document.into_selector(file))
            .collect::<Result<Vec<_>, _>>()?;
        let exclude = self
            .exclude
            .into_iter()
            .map(|document| document.into_selector(file))
            .collect::<Result<Vec<_>, _>>()?;
        let aliases = self
            .aliases
            .into_iter()
            .map(|document| {
                Ok(ToolAlias {
                    tool: tool_id(&document.extension, &document.tool, file)?,
                    exposed_name: tool_name(&document.name, file)?,
                })
            })
            .collect::<Result<Vec<_>, AgentConfigError>>()?;
        Ok(ToolSelection {
            include,
            exclude,
            aliases,
        })
    }
}
