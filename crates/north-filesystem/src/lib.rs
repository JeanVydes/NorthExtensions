//! Official native filesystem contributions under the host's OS permissions.
//! The search root does not confine any other tool.

mod config;
mod provider;

use norte_tools::files::{FileSystem, LocalFileSystem};
use north_extension_api::{Extension, ExtensionContext, ExtensionError};
use north_tools::ToolProviderContract;
use std::sync::Arc;

struct Filesystem;

#[async_trait::async_trait]
impl Extension for Filesystem {
    async fn initialize(
        &mut self,
        context: &mut ExtensionContext<'_>,
    ) -> Result<(), ExtensionError> {
        let files: Arc<dyn FileSystem> = Arc::new(LocalFileSystem);
        let root = config::load(files.as_ref(), context.directory().root()).await?;
        let provider = provider::Provider::new(files, root)?;
        context.publish::<ToolProviderContract>(Arc::new(provider))?;
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<(), ExtensionError> {
        Ok(())
    }
}

/// Constructs the native extension without performing I/O.
#[must_use]
pub fn extension() -> Box<dyn Extension> {
    Box::new(Filesystem)
}
