//! Validated agent identities and descriptive values.

use crate::error::InvalidAgentValue;
use std::fmt;
use std::str::FromStr;

/// Stable identity of one agent definition.
///
/// The identity is independent of the descriptive name and of the file that
/// stores the definition. It is never generated automatically and never
/// normalized.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AgentId(String);

/// Human-readable agent name.
#[derive(Clone, PartialEq, Eq)]
pub struct AgentName(String);

/// Optional longer agent description.
#[derive(Clone, PartialEq, Eq)]
pub struct AgentDescription(String);

fn bounded(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.trim().is_empty()
}

impl AgentId {
    /// Longest accepted identity in bytes.
    pub const MAX_BYTES: usize = 128;

    /// Validates an identity without normalizing it.
    ///
    /// # Errors
    /// Returns [`InvalidAgentValue::Identity`] when the value is empty, longer
    /// than [`Self::MAX_BYTES`], not ASCII, contains a character outside
    /// lowercase letters, digits, `-`, `_` and `.`, or does not start with a
    /// lowercase letter or digit.
    pub fn new(value: impl Into<String>) -> Result<Self, InvalidAgentValue> {
        let value = value.into();
        let mut characters = value.chars();
        let starts = characters
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit());
        let shaped = value.chars().all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '-' | '_' | '.')
        });
        if !starts || !shaped || value.len() > Self::MAX_BYTES {
            return Err(InvalidAgentValue::Identity);
        }
        Ok(Self(value))
    }

    /// Borrows the exact validated identity.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AgentId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for AgentId {
    type Err = InvalidAgentValue;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value.to_owned())
    }
}

impl TryFrom<String> for AgentId {
    type Error = InvalidAgentValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl AsRef<str> for AgentId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl AgentName {
    /// Longest accepted name in bytes.
    pub const MAX_BYTES: usize = 256;

    /// Validates a descriptive name without trimming it.
    ///
    /// # Errors
    /// Returns [`InvalidAgentValue::Name`] when the value is empty, only
    /// whitespace, longer than [`Self::MAX_BYTES`], or contains a control
    /// character.
    pub fn new(value: impl Into<String>) -> Result<Self, InvalidAgentValue> {
        let value = value.into();
        if !bounded(&value, Self::MAX_BYTES) || value.chars().any(char::is_control) {
            return Err(InvalidAgentValue::Name);
        }
        Ok(Self(value))
    }

    /// Borrows the exact validated name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AgentDescription {
    /// Longest accepted description in bytes.
    pub const MAX_BYTES: usize = 4096;

    /// Validates a description without normalizing it.
    ///
    /// Line breaks and tabs are accepted; other control characters and NUL
    /// are rejected.
    ///
    /// # Errors
    /// Returns [`InvalidAgentValue::Description`] when the value is empty,
    /// only whitespace, longer than [`Self::MAX_BYTES`], or contains a
    /// forbidden control character.
    pub fn new(value: impl Into<String>) -> Result<Self, InvalidAgentValue> {
        let value = value.into();
        let forbidden = value
            .chars()
            .any(|character| character.is_control() && !matches!(character, '\n' | '\t'));
        if !bounded(&value, Self::MAX_BYTES) || forbidden {
            return Err(InvalidAgentValue::Description);
        }
        Ok(Self(value))
    }

    /// Borrows the exact validated description.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
