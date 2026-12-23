//! Effective agent instruction content.

use crate::error::InvalidAgentValue;
use std::fmt;

/// Effective instructions of one agent.
///
/// It holds text, not a path, message, template or variable system: once
/// loaded, no file inclusion, expansion, interpolation or shell execution
/// remains. The exact UTF-8 content is preserved without normalization.
#[derive(Clone, PartialEq, Eq)]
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

    /// Returns a new [`Instructions`] composed by appending `section` with a
    /// deterministic blank-line boundary without mutating or trimming `self`
    /// or `section`.
    ///
    /// # Errors
    /// Returns [`InvalidAgentValue::Instructions`] if `section` is empty,
    /// whitespace-only, contains NUL, or if the composed length exceeds
    /// [`Self::MAX_BYTES`].
    pub fn append(&self, section: impl AsRef<str>) -> Result<Self, InvalidAgentValue> {
        let section = section.as_ref();
        if section.is_empty() || section.trim().is_empty() || section.contains('\0') {
            return Err(InvalidAgentValue::Instructions);
        }
        let separator = if self.0.ends_with("\n\n") {
            ""
        } else if self.0.ends_with('\n') {
            "\n"
        } else {
            "\n\n"
        };
        let total = self
            .0
            .len()
            .checked_add(separator.len())
            .and_then(|len| len.checked_add(section.len()))
            .ok_or(InvalidAgentValue::Instructions)?;
        if total > Self::MAX_BYTES {
            return Err(InvalidAgentValue::Instructions);
        }
        let mut combined = String::with_capacity(total);
        combined.push_str(&self.0);
        combined.push_str(separator);
        combined.push_str(section);
        Ok(Self(combined))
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
