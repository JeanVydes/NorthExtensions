//! Effective agent instruction content.

use crate::error::InvalidAgentValue;
use std::fmt;

/// Effective instructions of one agent.
///
/// It holds text, not a path, message, template or variable system: once
/// loaded, no file inclusion, expansion, interpolation or shell execution
/// remains. The exact UTF-8 content is preserved without normalization.
#[derive(Clone)]
pub struct Instructions(String);

impl Instructions {
    /// Longest accepted instruction content in bytes.
    pub const MAX_BYTES: usize = 256 * 1024;

    /// Validates instruction content.
    ///
    /// # Errors
    /// Returns [`InvalidAgentValue::Instructions`] when the value is empty,
    /// only whitespace, longer than [`Self::MAX_BYTES`], or contains NUL.
    pub fn new(value: impl Into<String>) -> Result<Self, InvalidAgentValue> {
        let value = value.into();
        if value.is_empty()
            || value.len() > Self::MAX_BYTES
            || value.trim().is_empty()
            || value.contains('\0')
        {
            return Err(InvalidAgentValue::Instructions);
        }
        Ok(Self(value))
    }

    /// Borrows the exact content.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Instructions {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Instructions")
            .field("bytes", &self.0.len())
            .finish_non_exhaustive()
    }
}
