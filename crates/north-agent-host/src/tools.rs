//! Explicit host selection of native SDK declarations and authorized executors.

use norte_core::{Cancellation, Error, FnTool, Result, ToolDeclaration, ToolOutput, ToolRegistry};
use std::{ffi::OsString, sync::Arc};
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "linux")]
const MAX_MATCHES: usize = 100;

#[derive(Clone)]
pub(super) enum Tools {
    Calculator,
    #[cfg(target_os = "linux")]
    Read(super::read_fs::Root),
}

impl Tools {
    pub(super) fn from_operator_root(root: Option<OsString>) -> Result<Self> {
        let Some(path) = root else {
            return Ok(Self::Calculator);
        };
        #[cfg(target_os = "linux")]
        {
            super::read_fs::Root::open(std::path::Path::new(&path)).map(Self::Read)
        }
        #[cfg(not(target_os = "linux"))]
        {
            drop(path);
            Err(Error::InvalidInput(
                "confined read is only available on Linux".to_owned(),
            ))
        }
    }

    pub(super) fn bind(
        self,
        grant: CancellationToken,
        cancelled: Cancellation,
    ) -> Result<ToolRegistry> {
        let allowed = move || !grant.is_cancelled() && !cancelled.is_cancelled();
        let mut registry = ToolRegistry::new();
        match self {
            Self::Calculator => {
                registry.register_tool_declaration(ToolDeclaration::new(
                    "multiply",
                    "Multiply two signed 32-bit integers exactly.",
                    Arc::new(FnTool::new(move |args: arguments::Factors| {
                        let granted = allowed();
                        async move {
                            if !granted {
                                return Err(Error::InvalidInput("tool not granted".to_owned()));
                            }
                            let product = i64::from(args.left)
                                .checked_mul(i64::from(args.right))
                                .ok_or_else(|| {
                                Error::InvalidInput("invalid factors".to_owned())
                            })?;
                            Ok(ToolOutput::text(product.to_string()))
                        }
                    })),
                ))?;
            }
            #[cfg(target_os = "linux")]
            Self::Read(root) => {
                let limits = norte_tools::ReadLimits {
                    max_file_bytes: 128 * 1024,
                    max_output_bytes: 8 * 1024,
                    max_lines: 100,
                    max_matches: MAX_MATCHES,
                    max_line_width: 512,
                };
                let access: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(allowed);
                let storage_access = Arc::clone(&access);
                let read = norte_tools::ReadTool::new()
                    .with_file_system(root.bind(move || storage_access()))
                    .with_limits(limits);
                let mut declaration = read.into_declaration();
                declaration.executor = Arc::new(ReadAccess {
                    inner: declaration.executor,
                    access,
                });
                registry.register_tool_declaration(declaration)?;
            }
        }
        Ok(registry)
    }
}

#[expect(
    clippy::disallowed_macros,
    clippy::disallowed_types,
    clippy::disallowed_methods,
    reason = "Schemars generates the SDK declaration schema for typed arguments"
)]
mod arguments {
    #[derive(Debug, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Factors {
        pub(super) left: i32,
        pub(super) right: i32,
    }
}

#[cfg(target_os = "linux")]
struct ReadAccess {
    inner: Arc<dyn norte_core::FnExecutor<norte_tools::ReadRequest, ToolOutput>>,
    access: Arc<dyn Fn() -> bool + Send + Sync>,
}

#[cfg(target_os = "linux")]
#[async_trait::async_trait]
impl norte_core::FnExecutor<norte_tools::ReadRequest, ToolOutput> for ReadAccess {
    async fn call(&self, request: norte_tools::ReadRequest) -> Result<ToolOutput> {
        self.call_with_context(&norte_core::ToolContext::new(), request)
            .await
    }

    async fn call_with_context(
        &self,
        context: &norte_core::ToolContext,
        request: norte_tools::ReadRequest,
    ) -> Result<ToolOutput> {
        self.check(context)?;
        // SDK 0.1.0 applies the requested value instead of capping it.
        if request
            .max_matches
            .is_some_and(|requested| requested > MAX_MATCHES)
        {
            return Err(Error::LimitExceeded {
                what: "read matches".to_owned(),
                limit: MAX_MATCHES,
            });
        }
        let output = self.inner.call_with_context(context, request).await?;
        self.check(context)?;
        Ok(output)
    }
}

#[cfg(target_os = "linux")]
impl ReadAccess {
    fn check(&self, context: &norte_core::ToolContext) -> Result<()> {
        if context.is_cancelled() || !(self.access)() {
            return Err(Error::InvalidInput("read not granted".to_owned()));
        }
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use norte_core::{CallId, ToolContext, ToolName};

    #[expect(
        clippy::disallowed_types,
        reason = "The SDK wire boundary accepts native JSON arguments"
    )]
    #[tokio::test]
    async fn bound_native_read_reports_text_and_refuses_after_revocation() -> Result<()> {
        let directory = tempfile::tempdir().map_err(Error::Io)?;
        std::fs::write(directory.path().join("allowed.txt"), b"authorized text")
            .map_err(Error::Io)?;
        let tools = Tools::Read(super::super::read_fs::Root::open(directory.path())?);
        let grant = CancellationToken::new();
        let context = ToolContext::new().with_call(CallId::new());
        let registry = tools.bind(grant.clone(), context.cancellation())?;
        let name = ToolName::new("read")?;
        let arguments: serde_json::Value = serde_json::from_str(r#"{"path":"allowed.txt"}"#)?;
        let output = registry.execute(&context, &name, arguments.clone()).await?;
        assert!(output.parts.iter().any(|part| matches!(part, norte_core::Part::Text(text) if text.text.contains("authorized text"))));
        assert!(output.structured.is_some());
        grant.cancel();
        assert!(registry.execute(&context, &name, arguments).await.is_err());
        Ok(())
    }
}
