//! Typed failures of agent identity, configuration and resolution.
//!
//! `Debug` is deliberately category-only: instruction text, TOML documents and
//! SDK payloads are never printed. Original typed causes remain reachable
//! through [`std::error::Error::source`] where a cause is safe to expose.

#[cfg(feature = "native")]
use crate::identity::AgentId;
use std::fmt;
use thiserror::Error;

/// An agent identity, name, description or instruction value was rejected.
///
/// The message never includes the rejected value: names and instructions may
/// carry private user content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidAgentValue {
    /// Invalid agent identity.
    #[error("invalid agent identity")]
    Identity,
    /// Invalid agent name.
    #[error("invalid agent name")]
    Name,
    /// Invalid agent description.
    #[error("invalid agent description")]
    Description,
    /// Invalid agent instructions.
    #[error("invalid agent instructions")]
    Instructions,
}

/// An agent definition could not be resolved against one consumer's
/// authorized catalog and tool snapshot.
#[derive(Error)]
pub enum AgentResolutionError {
    /// The definition names no model and the consumer has no authorized
    /// default binding.
    #[error("no authorized default binding")]
    MissingDefaultBinding,
    /// The requested model selection is not authorized or is ambiguous.
    #[error("agent model selection failed")]
    ModelSelection(#[source] north_inference_api::SelectionError),
    /// The definition's generation parameters are invalid on their own.
    #[error("invalid generation parameters")]
    InvalidGeneration(#[source] norte_core::Error),
    /// The effective binding cannot serve the composed request.
    #[error("agent capabilities are incompatible")]
    IncompatibleCapabilities(#[source] norte_core::Error),
    /// The selected tools could not be composed.
    #[error("agent tool composition failed")]
    ToolComposition(#[source] north_tools::ToolCompositionError),
}

impl fmt::Debug for AgentResolutionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let category = match self {
            Self::MissingDefaultBinding => "MissingDefaultBinding",
            Self::ModelSelection(_) => "ModelSelection",
            Self::InvalidGeneration(_) => "InvalidGeneration",
            Self::IncompatibleCapabilities(_) => "IncompatibleCapabilities",
            Self::ToolComposition(_) => "ToolComposition",
        };
        formatter
            .debug_struct("AgentResolutionError")
            .field("category", &category)
            .finish()
    }
}

/// Agent configuration could not be loaded into a complete registry.
///
/// Paths are relative to the assigned extension directory and control
/// characters are escaped. No variant prints or debugs the offending
/// document, prompt, schema or arbitrary user value.
#[cfg(feature = "native")]
pub enum AgentConfigError {
    /// A configuration or prompt file could not be read.
    Io {
        /// Assigned-directory-relative file.
        path: String,
        /// Original I/O failure.
        source: std::io::Error,
    },
    /// A TOML document is syntactically invalid or violates its DTO.
    InvalidDocument {
        /// Assigned-directory-relative file.
        path: String,
        /// One-based line, when the parser reported a span.
        line: Option<usize>,
        /// One-based column, when the parser reported a span.
        column: Option<usize>,
    },
    /// A TOML document carries a field no contract consumes.
    UnknownField {
        /// Assigned-directory-relative file.
        path: String,
        /// Dotted field path as reported by the deserializer.
        field: String,
    },
    /// A validated agent value was rejected.
    InvalidValue {
        /// Assigned-directory-relative file.
        path: String,
        /// Original validation category.
        source: InvalidAgentValue,
    },
    /// A model identity or binding alias was rejected.
    InvalidModel {
        /// Assigned-directory-relative file.
        path: String,
    },
    /// A tool selector or alias was rejected.
    InvalidToolSelection {
        /// Assigned-directory-relative file.
        path: String,
    },
    /// Generation parameters failed their own validation.
    InvalidGeneration {
        /// Assigned-directory-relative file.
        path: String,
        /// Original SDK failure.
        source: norte_core::Error,
    },
    /// The instruction source path is absolute or escapes `prompts/`.
    InvalidInstructionsPath {
        /// Sanitized configured path.
        path: String,
    },
    /// A configured file is not a regular file.
    NonRegularFile {
        /// Assigned-directory-relative entry.
        path: String,
    },
    /// A configured file is not valid UTF-8.
    InvalidUtf8 {
        /// Assigned-directory-relative entry.
        path: String,
    },
    /// A bounded resource was exhausted.
    LimitExceeded {
        /// Assigned-directory-relative file or directory.
        path: String,
    },
    /// Two definitions declare the same identity.
    DuplicateAgent {
        /// Repeated identity.
        id: AgentId,
        /// Assigned-directory-relative file of the second declaration.
        path: String,
    },
    /// The configured default names no definition.
    MissingDefault {
        /// Declared default identity.
        id: AgentId,
        /// Assigned-directory-relative configuration file.
        path: String,
    },
}

#[cfg(feature = "native")]
impl fmt::Display for AgentConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, .. } => write!(formatter, "agent configuration I/O failed at {path}"),
            Self::InvalidDocument { path, line, column } => {
                write!(formatter, "invalid agent configuration document at {path}")?;
                match (line, column) {
                    (Some(line), Some(column)) => write!(formatter, ":{line}:{column}"),
                    _ => Ok(()),
                }
            }
            Self::UnknownField { path, field } => {
                write!(
                    formatter,
                    "unknown agent configuration field {field} at {path}"
                )
            }
            Self::InvalidValue { path, source } => write!(formatter, "{source} at {path}"),
            Self::InvalidModel { path } => {
                write!(formatter, "invalid agent model identity at {path}")
            }
            Self::InvalidToolSelection { path } => {
                write!(formatter, "invalid agent tool selection at {path}")
            }
            Self::InvalidGeneration { path, .. } => {
                write!(formatter, "invalid agent generation parameters at {path}")
            }
            Self::InvalidInstructionsPath { path } => {
                write!(formatter, "invalid agent instructions path at {path}")
            }
            Self::NonRegularFile { path } => {
                write!(
                    formatter,
                    "agent configuration entry is not a regular file: {path}"
                )
            }
            Self::InvalidUtf8 { path } => {
                write!(formatter, "agent configuration entry is not UTF-8: {path}")
            }
            Self::LimitExceeded { path } => {
                write!(formatter, "agent configuration limit exceeded at {path}")
            }
            Self::DuplicateAgent { id, path } => {
                write!(formatter, "duplicate agent identity {id} at {path}")
            }
            Self::MissingDefault { id, path } => {
                write!(formatter, "default agent {id} is not defined in {path}")
            }
        }
    }
}

#[cfg(feature = "native")]
impl std::error::Error for AgentConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::InvalidValue { source, .. } => Some(source),
            Self::InvalidGeneration { source, .. } => Some(source),
            _ => None,
        }
    }
}

#[cfg(feature = "native")]
impl fmt::Debug for AgentConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let category = match self {
            Self::Io { .. } => "Io",
            Self::InvalidDocument { .. } => "InvalidDocument",
            Self::UnknownField { .. } => "UnknownField",
            Self::InvalidValue { .. } => "InvalidValue",
            Self::InvalidModel { .. } => "InvalidModel",
            Self::InvalidToolSelection { .. } => "InvalidToolSelection",
            Self::InvalidGeneration { .. } => "InvalidGeneration",
            Self::InvalidInstructionsPath { .. } => "InvalidInstructionsPath",
            Self::NonRegularFile { .. } => "NonRegularFile",
            Self::InvalidUtf8 { .. } => "InvalidUtf8",
            Self::LimitExceeded { .. } => "LimitExceeded",
            Self::DuplicateAgent { .. } => "DuplicateAgent",
            Self::MissingDefault { .. } => "MissingDefault",
        };
        formatter
            .debug_struct("AgentConfigError")
            .field("category", &category)
            .finish()
    }
}
