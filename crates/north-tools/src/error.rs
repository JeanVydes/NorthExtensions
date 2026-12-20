//! Typed provider and composition failures.

use crate::identity::{ToolGroupId, ToolId};
use norte_core::ToolName;
use north_extension_api::ExtensionId;
use thiserror::Error;

/// A tool provider could not answer.
#[derive(Debug, Error)]
pub enum ToolProviderError {
    /// The provider is temporarily unavailable.
    #[error("tool provider is unavailable")]
    Unavailable(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// The provider produced a contribution that violates the contract.
    #[error("tool provider produced an invalid contribution")]
    InvalidContribution(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// The provider's internal worker stopped.
    #[error("tool provider worker stopped")]
    WorkerStopped,
}

impl ToolProviderError {
    /// Wraps an original unavailable cause.
    #[must_use]
    pub fn unavailable(source: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Unavailable(Box::new(source))
    }

    /// Wraps an original invalid-contribution cause.
    #[must_use]
    pub fn invalid(source: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::InvalidContribution(Box::new(source))
    }
}

/// A snapshot or selection could not be composed.
#[derive(Debug, Error)]
pub enum ToolCompositionError {
    /// One consulted provider failed; the snapshot is not silently empty.
    #[error("tool provider {provider} is unavailable")]
    ProviderUnavailable {
        /// Failing provider extension.
        provider: ExtensionId,
        /// Original provider failure.
        #[source]
        source: ToolProviderError,
    },
    /// A contribution's validated declaration could not be derived.
    #[error("invalid tool contribution from {provider}")]
    InvalidContribution {
        /// Contributing extension.
        provider: ExtensionId,
        /// Original SDK failure.
        #[source]
        source: norte_core::Error,
    },
    /// The same extension contributed the same tool name twice.
    #[error("duplicate tool identity {0:?}")]
    DuplicateToolIdentity(ToolId),
    /// The contribution is not a host-executed function tool.
    #[error("tool {id:?} has unsupported kind {kind:?}")]
    UnsupportedToolKind {
        /// Rejected tool.
        id: ToolId,
        /// Declared kind.
        kind: norte_core::ToolKind,
    },
    /// A selector named an absent tool.
    #[error("unknown tool {0:?}")]
    UnknownTool(ToolId),
    /// A selector named an extension that contributed nothing.
    #[error("unknown extension {0}")]
    UnknownExtension(ExtensionId),
    /// A selector named an absent group of a present extension.
    #[error("unknown group {group} of extension {extension}")]
    UnknownGroup {
        /// Present extension.
        extension: ExtensionId,
        /// Absent group.
        group: ToolGroupId,
    },
    /// An alias targeted a tool that the selection does not include.
    #[error("alias targets unselected tool {0:?}")]
    AliasForUnselectedTool(ToolId),
    /// One tool received more than one alias.
    #[error("duplicate alias for tool {0:?}")]
    DuplicateAlias(ToolId),
    /// Two selected tools would expose the same model-facing name.
    #[error("exposed tool name collision: {0}")]
    NameCollision(ToolName),
    /// The native registry rejected a declaration.
    #[error("tool registry rejected the composition")]
    RegistryRejected(#[source] norte_core::Error),
}
