//! Typed provider and composition failures.
//!
//! `Debug` is deliberately category-only: arbitrary provider payloads are
//! never printed. Original causes remain reachable through [`std::error::Error::source`]
//! at deliberate diagnostic boundaries.

use crate::identity::{ToolGroupId, ToolId};
use norte_core::ToolName;
use north_extension_api::ExtensionId;
use thiserror::Error;

/// A tool provider could not answer.
#[derive(Error)]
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
    /// The provider cancelled the discovery.
    #[error("tool provider cancelled discovery")]
    Cancelled,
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

impl std::fmt::Debug for ToolProviderError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let category = match self {
            Self::Unavailable(_) => "Unavailable",
            Self::InvalidContribution(_) => "InvalidContribution",
            Self::WorkerStopped => "WorkerStopped",
            Self::Cancelled => "Cancelled",
        };
        formatter
            .debug_struct("ToolProviderError")
            .field("category", &category)
            .finish()
    }
}

/// One bounded discovery resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiscoveryResource {
    /// Number of providers consulted.
    Providers,
    /// Contributions from one provider.
    ProviderContributions,
    /// Contributions from the whole discovery.
    Contributions,
    /// Group labels attached to one tool.
    Groups,
    /// Aggregate declaration bytes.
    DeclarationBytes,
}

/// A bounded discovery resource was exhausted.
#[derive(Debug, Error)]
#[error("tool discovery limit exceeded: {resource:?}")]
pub struct DiscoveryLimit {
    /// Exhausted resource.
    pub resource: DiscoveryResource,
}

/// A snapshot or selection could not be composed.
#[derive(Error)]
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
    /// One consulted provider did not answer within the discovery wait.
    #[error("tool provider {provider} did not answer in time")]
    DiscoveryTimeout {
        /// Slow provider extension.
        provider: ExtensionId,
    },
    /// One consulted provider cancelled discovery.
    #[error("tool provider {provider} cancelled discovery")]
    ProviderCancelled {
        /// Cancelling provider extension.
        provider: ExtensionId,
    },
    /// A discovery bound was exhausted.
    #[error(transparent)]
    DiscoveryLimit(#[from] DiscoveryLimit),
    /// A contribution's validated declaration could not be derived.
    #[error("invalid tool contribution from {provider}")]
    InvalidContribution {
        /// Contributing extension.
        provider: ExtensionId,
        /// Original SDK failure.
        #[source]
        source: norte_core::Error,
    },
    /// A contribution is a provider-managed declaration, not a host function.
    #[error("tool {0:?} is provider-managed, not host-executed")]
    ProviderManagedDeclaration(ToolId),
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

impl std::fmt::Debug for ToolCompositionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let category = match self {
            Self::ProviderUnavailable { .. } => "ProviderUnavailable",
            Self::DiscoveryTimeout { .. } => "DiscoveryTimeout",
            Self::ProviderCancelled { .. } => "ProviderCancelled",
            Self::DiscoveryLimit(_) => "DiscoveryLimit",
            Self::InvalidContribution { .. } => "InvalidContribution",
            Self::ProviderManagedDeclaration(_) => "ProviderManagedDeclaration",
            Self::DuplicateToolIdentity(_) => "DuplicateToolIdentity",
            Self::UnsupportedToolKind { .. } => "UnsupportedToolKind",
            Self::UnknownTool(_) => "UnknownTool",
            Self::UnknownExtension(_) => "UnknownExtension",
            Self::UnknownGroup { .. } => "UnknownGroup",
            Self::AliasForUnselectedTool(_) => "AliasForUnselectedTool",
            Self::DuplicateAlias(_) => "DuplicateAlias",
            Self::NameCollision(_) => "NameCollision",
            Self::RegistryRejected(_) => "RegistryRejected",
        };
        formatter
            .debug_struct("ToolCompositionError")
            .field("category", &category)
            .finish()
    }
}
