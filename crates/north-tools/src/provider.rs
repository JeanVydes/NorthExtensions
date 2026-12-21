//! The tool provider contract extensions implement and publish.

use crate::contribution::ToolContribution;
pub use crate::error::ToolProviderError;
use norte_core::ToolName;
use north_extension_api::ServiceContract;

/// Supplies the tools an extension currently offers.
///
/// The provider owns its concurrency, workers and channels. It receives no
/// extension context here: service references are obtained during
/// initialization and retained.
#[async_trait::async_trait]
pub trait ToolProvider: Send + Sync {
    /// Returns a current contribution set.
    ///
    /// # Errors
    /// Returns a typed provider failure; consumers never treat it as an
    /// empty catalog.
    async fn tools(&self) -> Result<Vec<ToolContribution>, ToolProviderError>;

    /// Whether this provider still authorizes the named tool and its result.
    ///
    /// Static providers may use the default. Revocable providers must check
    /// their own live grant here and during execution. The name is the
    /// provider's original name, even when the consumer uses an alias.
    fn permits(&self, _name: &ToolName) -> bool {
        true
    }

    /// Whether a previously produced result may enter a new provider request.
    /// Providers with separate disclosure grants can override this check.
    fn permits_disclosure(&self, name: &ToolName) -> bool {
        self.permits(name)
    }
}

/// Marker for the multi-provider tool contribution service.
///
/// Consumers declare cardinality `zero-or-more`: an installation with no
/// providers is valid.
pub struct ToolProviderContract;

impl ServiceContract for ToolProviderContract {
    type Service = dyn ToolProvider;

    const ID: &'static str = "north.tools.provider";
    const VERSION: &'static str = "1.0.0";
}
