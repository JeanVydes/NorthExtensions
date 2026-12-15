//! Explicit host selection of native SDK declarations and authorized executors.

use norte_core::{
    Cancellation, Error, FnTool, Result, ToolDeclaration, ToolName, ToolOutput, ToolRegistry,
};
use std::{ffi::OsString, sync::Arc};
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "linux")]
const MAX_MATCHES: usize = 100;

// This host's operator settings, not a list of executable tools. Each run
// builds its own SDK registry with capability checks bound to that run.
#[derive(Clone)]
pub(super) struct Tools {
    calculator: Option<CancellationToken>,
    #[cfg(target_os = "linux")]
    read: Option<(super::confined_fs::ConfinedRoot, CancellationToken)>,
}

impl Tools {
    pub(super) fn from_operator(
        path: Option<OsString>,
        calculator: Option<OsString>,
        grants: &super::Grants,
    ) -> Result<Self> {
        let enabled = match calculator {
            None => path.is_none(),
            Some(value) if value == "1" => true,
            Some(value) if value == "0" => false,
            Some(_) => {
                return Err(Error::InvalidInput(
                    "NORTH_AGENT_CALCULATOR must be 0 or 1".to_owned(),
                ));
            }
        };
        #[cfg(not(target_os = "linux"))]
        if path.is_some() {
            return Err(Error::InvalidInput(
                "confined read requires Linux".to_owned(),
            ));
        }
        Ok(Self {
            calculator: enabled.then(|| grants.calculator.clone()),
            #[cfg(target_os = "linux")]
            read: path
                .map(|path| super::confined_fs::ConfinedRoot::open(std::path::Path::new(&path)))
                .transpose()?
                .map(|root| (root, grants.read.clone())),
        })
    }

    pub(super) fn bind(
        self,
        cancelled: Cancellation,
    ) -> Result<(
        ToolRegistry,
        impl Fn(&ToolName, ToolOutput) -> Option<ToolOutput> + Send + Sync,
    )> {
        let mut registry = ToolRegistry::new();
        if let Some(grant) = &self.calculator
            && !grant.is_cancelled()
        {
            register_calculator(&mut registry, grant.clone(), cancelled.clone())?;
        }
        #[cfg(target_os = "linux")]
        if let Some((root, grant)) = &self.read
            && !grant.is_cancelled()
        {
            register_read(&mut registry, root, grant.clone(), cancelled.clone())?;
        }
        Ok((registry, move |name: &ToolName, output: ToolOutput| {
            if cancelled.is_cancelled() {
                return None;
            }
            let grant = match name.as_str() {
                "multiply" => self.calculator.as_ref()?,
                #[cfg(target_os = "linux")]
                "read" => &self.read.as_ref()?.1,
                _ => return None,
            };
            if grant.is_cancelled() {
                return None;
            }
            // The two local executors expose only their documented text. In
            // particular, read's structured audit report is not model input.
            if output.is_error {
                return Some(ToolOutput::error(
                    "The tool could not complete the request.",
                ));
            }
            let [norte_core::Part::Text(text)] = output.parts.as_slice() else {
                return None;
            };
            (text.text.len() <= 16_384).then(|| ToolOutput::text(text.text.clone()))
        }))
    }
}

fn register_calculator(
    registry: &mut ToolRegistry,
    grant: CancellationToken,
    cancelled: Cancellation,
) -> Result<()> {
    registry.register_tool_declaration(ToolDeclaration::new(
        "multiply",
        "Multiply two signed 32-bit integers exactly.",
        Arc::new(FnTool::new(move |args: arguments::Factors| {
            let grant = grant.clone();
            let cancelled = cancelled.clone();
            async move {
                if grant.is_cancelled() || cancelled.is_cancelled() {
                    return Err(Error::InvalidInput("tool not granted".to_owned()));
                }
                let product = i64::from(args.left)
                    .checked_mul(i64::from(args.right))
                    .ok_or_else(|| Error::InvalidInput("invalid factors".to_owned()))?;
                Ok(ToolOutput::text(product.to_string()))
            }
        })),
    ))
}

#[cfg(target_os = "linux")]
fn register_read(
    registry: &mut ToolRegistry,
    root: &super::confined_fs::ConfinedRoot,
    grant: CancellationToken,
    cancelled: Cancellation,
) -> Result<()> {
    let limits = norte_tools::ReadLimits {
        max_file_bytes: 128 * 1024,
        max_output_bytes: 8 * 1024,
        max_lines: 100,
        max_matches: MAX_MATCHES,
        max_line_width: 512,
    };
    let access: Arc<dyn Fn() -> bool + Send + Sync> =
        Arc::new(move || !grant.is_cancelled() && !cancelled.is_cancelled());
    let storage_access = Arc::clone(&access);
    let mut declaration = norte_tools::ReadTool::new()
        .with_file_system(root.bind(move || storage_access()))
        .with_limits(limits)
        .into_declaration();
    declaration.executor = Arc::new(ReadAccess {
        inner: declaration.executor,
        access,
    });
    registry.register_tool_declaration(declaration)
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
mod tests;
