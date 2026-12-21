//! Optional Linux read-only filesystem tool provider.
//!
//! The operator supplies an absolute dedicated directory in the extension's
//! config.toml. Reads are confined to its pinned identity. Installation
//! grants no write authority, and shutdown revokes previously issued tools.
#![cfg(target_os = "linux")]

mod filesystem;

use filesystem::Root;
use norte_core::{Error, FnExecutor, Result as SdkResult, ToolContext, ToolOutput};
use norte_tools::{ReadLimits, ReadRequest, ReadTool};
use north_extension_api::{Extension, ExtensionContext, ExtensionError};
use north_tools::{
    ToolContribution, ToolGroupId, ToolProvider, ToolProviderContract, ToolProviderError,
};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const MAX_MATCHES: usize = 100;
const MAX_OUTPUT: usize = 8192;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    root: PathBuf,
}

struct Provider {
    root: Root,
    revoked: CancellationToken,
}

#[async_trait::async_trait]
impl ToolProvider for Provider {
    fn permits(&self, name: &norte_core::ToolName) -> bool {
        name.as_str() == "read" && !self.revoked.is_cancelled()
    }

    async fn tools(&self) -> Result<Vec<ToolContribution>, ToolProviderError> {
        if self.revoked.is_cancelled() {
            return Err(ToolProviderError::WorkerStopped);
        }
        let mut declaration = ReadTool::new().into_declaration();
        declaration.executor = Arc::new(ReadAccess {
            root: self.root.clone(),
            revoked: self.revoked.clone(),
        });
        Ok(vec![ToolContribution {
            function: Arc::new(declaration),
            groups: BTreeSet::from([
                ToolGroupId::new("filesystem").map_err(|_| ToolProviderError::WorkerStopped)?
            ]),
        }])
    }
}

struct ReadAccess {
    root: Root,
    revoked: CancellationToken,
}

#[async_trait::async_trait]
impl FnExecutor<ReadRequest, ToolOutput> for ReadAccess {
    async fn call(&self, request: ReadRequest) -> SdkResult<ToolOutput> {
        self.call_with_context(&ToolContext::new(), request).await
    }

    async fn call_with_context(
        &self,
        context: &ToolContext,
        request: ReadRequest,
    ) -> SdkResult<ToolOutput> {
        let revoked = self.revoked.clone();
        let cancelled = context.cancellation();
        let allowed = move || !revoked.is_cancelled() && !cancelled.is_cancelled();
        if !allowed() || request.max_matches.is_some_and(|n| n > MAX_MATCHES) {
            return Err(Error::InvalidInput(
                "read not granted or outside limits".into(),
            ));
        }
        let revoked = self.revoked.clone();
        let cancelled = context.cancellation();
        let declaration = ReadTool::new()
            .with_file_system(
                self.root
                    .bind(move || !revoked.is_cancelled() && !cancelled.is_cancelled()),
            )
            .with_limits(ReadLimits {
                max_file_bytes: 128 * 1024,
                max_output_bytes: MAX_OUTPUT,
                max_lines: 100,
                max_matches: MAX_MATCHES,
                max_line_width: 512,
            })
            .into_declaration();
        let output = declaration
            .executor
            .call_with_context(context, request)
            .await;
        if !allowed() {
            return Err(Error::InvalidInput("read not granted".into()));
        }
        let output = output.map_err(|_| Error::InvalidInput("read unavailable".into()))?;
        if output.is_error {
            return Ok(ToolOutput::error("read unavailable"));
        }
        let [norte_core::Part::Text(text)] = output.parts.as_slice() else {
            return Err(Error::InvalidInput("read result unavailable".into()));
        };
        if text.text.len() > MAX_OUTPUT {
            return Err(Error::InvalidInput("read result exceeds limit".into()));
        }
        Ok(ToolOutput::text(text.text.clone()))
    }
}

struct FilesExtension {
    revoked: CancellationToken,
    root: Option<Root>,
}

#[async_trait::async_trait]
impl Extension for FilesExtension {
    async fn initialize(
        &mut self,
        context: &mut ExtensionContext<'_>,
    ) -> Result<(), ExtensionError> {
        let config_path = context.directory().root().join("config.toml");
        let root = tokio::task::spawn_blocking(move || -> Result<Root, ExtensionError> {
            use std::io::Read as _;
            let file = std::fs::File::open(config_path)
                .map_err(|_| ExtensionError::message("filesystem configuration unavailable"))?;
            let mut text = String::new();
            file.take(4097)
                .read_to_string(&mut text)
                .map_err(|_| ExtensionError::message("filesystem configuration unavailable"))?;
            if text.len() > 4096 {
                return Err(ExtensionError::message(
                    "filesystem configuration exceeds limit",
                ));
            }
            let config: Config = toml::from_str(&text)
                .map_err(|_| ExtensionError::message("invalid filesystem configuration"))?;
            Root::open(&config.root)
                .map_err(|_| ExtensionError::message("filesystem root unavailable"))
        })
        .await
        .map_err(|_| ExtensionError::message("filesystem initialization failed"))??;
        self.root = Some(root.clone());
        context.publish::<ToolProviderContract>(Arc::new(Provider {
            root,
            revoked: self.revoked.clone(),
        }))?;
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<(), ExtensionError> {
        self.revoked.cancel();
        if let Some(root) = self.root.take() {
            root.shutdown().await;
        }
        Ok(())
    }
}

/// Constructs the optional read-only filesystem extension.
#[must_use]
pub fn extension() -> Box<dyn Extension> {
    Box::new(FilesExtension {
        revoked: CancellationToken::new(),
        root: None,
    })
}
