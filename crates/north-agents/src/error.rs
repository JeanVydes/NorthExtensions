//! Typed failures of agent identity, configuration and resolution.
//!
//! `Debug` is deliberately category-only: instruction text, TOML documents and
//! SDK payloads are never printed. Original typed causes remain reachable
//! through [`std::error::Error::source`] where a cause is safe to expose.

#[cfg(feature = "native")]
use crate::identity::AgentId;
use std::fmt;
#[cfg(feature = "native")]
use std::path::PathBuf;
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
/// No variant prints or debugs the offending document, prompt, schema or
/// arbitrary user value.
#[cfg(feature = "native")]
#[derive(Error)]
pub enum AgentConfigError {
    /// A configuration or prompt file could not be read.
    #[error("agent configuration I/O failed")]
    Io {
        /// File involved.
        path: PathBuf,
        /// Original I/O failure.
        #[source]
        source: std::io::Error,
    },
    /// A TOML document is syntactically invalid or violates its DTO.
    #[error("invalid agent configuration document")]
    InvalidDocument {
        /// File involved.
        path: PathBuf,
        /// One-based line, when the parser reported a span.
        line: Option<usize>,
        /// One-based column, when the parser reported a span.
        column: Option<usize>,
    },
    /// A TOML document carries a field no contract consumes.
    #[error("unknown agent configuration field")]
    UnknownField {
        /// File involved.
        path: PathBuf,
        /// Dotted field path as reported by the deserializer.
        field: String,
    },
    /// A validated agent value was rejected.
    #[error(transparent)]
    InvalidValue(#[from] InvalidAgentValue),
    /// A model identity or binding alias was rejected.
    #[error("invalid agent model identity")]
    InvalidModel,
    /// A tool selector or alias was rejected.
    #[error("invalid agent tool selection")]
    InvalidToolSelection,
    /// Generation parameters failed their own validation.
    #[error("invalid agent generation parameters")]
    InvalidGeneration(#[source] norte_core::Error),
    /// The instruction source path escapes the prompts tree or is absolute.
    #[error("invalid agent instructions path")]
    InvalidInstructionsPath,
    /// A configured file is not a regular file.
    #[error("agent configuration entry is not a regular file")]
    NonRegularFile {
        /// Entry involved.
        path: PathBuf,
    },
    /// A configured file is not valid UTF-8.
    #[error("agent configuration entry is not UTF-8")]
    InvalidUtf8 {
        /// Entry involved.
        path: PathBuf,
    },
    /// A bounded resource was exhausted.
    #[error("agent configuration limit exceeded")]
    LimitExceeded,
    /// Two definitions declare the same identity.
    #[error("duplicate agent identity {0}")]
    DuplicateAgent(AgentId),
    /// The configured default names no definition.
    #[error("default agent {0} is not defined")]
    MissingDefault(AgentId),
}

#[cfg(feature = "native")]
impl fmt::Debug for AgentConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let category = match self {
            Self::Io { .. } => "Io",
            Self::InvalidDocument { .. } => "InvalidDocument",
            Self::UnknownField { .. } => "UnknownField",
            Self::InvalidValue(_) => "InvalidValue",
            Self::InvalidModel => "InvalidModel",
            Self::InvalidToolSelection => "InvalidToolSelection",
            Self::InvalidGeneration(_) => "InvalidGeneration",
            Self::InvalidInstructionsPath => "InvalidInstructionsPath",
            Self::NonRegularFile { .. } => "NonRegularFile",
            Self::InvalidUtf8 { .. } => "InvalidUtf8",
            Self::LimitExceeded => "LimitExceeded",
            Self::DuplicateAgent(_) => "DuplicateAgent",
            Self::MissingDefault(_) => "MissingDefault",
        };
        formatter
            .debug_struct("AgentConfigError")
            .field("category", &category)
            .finish()
    }
}
