//! Tool identities: canonical extension provenance plus local tool name.

use norte_core::ToolName;
use north_extension_api::ExtensionId;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// A tool's identity inside the extension that publishes it.
///
/// The extension half is the authentic provenance established by the host
/// registry, never a string returned by the tool provider itself.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ToolId {
    /// Publishing extension, from host provenance.
    pub extension: ExtensionId,
    /// Local tool name inside that extension.
    pub name: ToolName,
}

/// A local, extension-defined grouping label for tools.
///
/// Groups are not reserved and have no central catalog.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ToolGroupId(String);

/// A group identity was empty, oversized, or contained whitespace or controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidGroupId;

impl fmt::Display for InvalidGroupId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("invalid tool group identity")
    }
}

impl std::error::Error for InvalidGroupId {}

impl ToolGroupId {
    /// Longest accepted group identity in bytes.
    pub const MAX_BYTES: usize = 256;

    /// Validates an extension-defined group label without normalizing it.
    ///
    /// # Errors
    /// Returns [`InvalidGroupId`] when empty, longer than the bound, or
    /// containing whitespace or control characters.
    pub fn new(value: impl Into<String>) -> Result<Self, InvalidGroupId> {
        let value = value.into();
        if value.is_empty()
            || value.len() > Self::MAX_BYTES
            || value
                .chars()
                .any(|character| character.is_whitespace() || character.is_control())
        {
            return Err(InvalidGroupId);
        }
        Ok(Self(value))
    }

    /// Borrows the exact label.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ToolGroupId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for ToolGroupId {
    type Err = InvalidGroupId;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value.to_owned())
    }
}

impl TryFrom<String> for ToolGroupId {
    type Error = InvalidGroupId;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl AsRef<str> for ToolGroupId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}
