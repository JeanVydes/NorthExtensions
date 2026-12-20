//! Explicit inclusion, exclusion and renaming of available tools.

use crate::identity::{ToolGroupId, ToolId};
use norte_core::ToolName;
use north_extension_api::ExtensionId;

/// One way to name tools in a snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolSelector {
    /// One exact tool identity.
    Tool(ToolId),
    /// Every current tool of one extension.
    Extension(ExtensionId),
    /// Every current tool of one extension-local group.
    Group {
        /// Providing extension.
        extension: ExtensionId,
        /// Extension-local group label.
        group: ToolGroupId,
    },
}

/// An explicit model-facing name for one selected tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolAlias {
    /// Selected tool identity.
    pub tool: ToolId,
    /// Name exposed to the model instead of the tool's own name.
    pub exposed_name: ToolName,
}

/// A complete selection request.
///
/// An empty `include` selects nothing; it does not mean every tool.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolSelection {
    /// Selectors whose tools enter the selection.
    pub include: Vec<ToolSelector>,
    /// Selectors whose tools leave the selection after inclusion.
    pub exclude: Vec<ToolSelector>,
    /// Explicit exposed-name overrides for selected tools.
    pub aliases: Vec<ToolAlias>,
}
