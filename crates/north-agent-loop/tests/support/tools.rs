//! Functional tool provider extensions.
//!
//! Each installed provider is a real extension that publishes
//! [`ToolProviderContract`]. Invocations are recorded in its own extension
//! directory so an independent reader can inspect them.
#![allow(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "native SDK tool schemas and arguments are JSON by contract"
)]

use super::R;
use async_trait::async_trait;
use norte_core::{AnyFunction, Result as SdkResult, ToolContext, ToolKind, ToolName, ToolOutput};
use north_extension_api::{Extension, ExtensionContext, ExtensionError};
use north_tools::{
    ToolContribution, ToolGroupId, ToolProvider, ToolProviderContract, ToolProviderError,
};
use serde_json::Value;
use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

/// Declarative settings of one installed provider extension.
#[derive(Clone)]
pub struct ProviderConfig {
    /// Canonical extension identity.
    pub extension: String,
    /// Model-facing tool name.
    pub tool: String,
    /// Extension-local group label.
    pub group: String,
    /// Whether the executor reports a private infrastructure failure.
    pub fail: bool,
    /// Milliseconds the executor waits before returning.
    pub delay_ms: u64,
    /// Whether the executor cancels the run through its tool context.
    pub cancel: bool,
    /// Block in a physical worker until the gate is released.
    pub gate: bool,
}

/// The extension installed for one provider configuration.
pub struct ToolExtension;

#[async_trait]
impl Extension for ToolExtension {
    async fn initialize(
        &mut self,
        context: &mut ExtensionContext<'_>,
    ) -> Result<(), ExtensionError> {
        let directory = context.directory().root().to_path_buf();
        let text = std::fs::read_to_string(directory.join("provider.txt"))
            .map_err(|_| ExtensionError::message("provider settings are missing"))?;
        let mut tool = None;
        let mut group = None;
        let mut fail = false;
        let mut delay_ms = 0;
        let mut cancel = false;
        let mut gate = false;
        for line in text.lines() {
            match line.split_once('=') {
                Some(("tool", value)) => tool = Some(value.to_owned()),
                Some(("group", value)) => group = Some(value.to_owned()),
                Some(("fail", "1")) => fail = true,
                Some(("cancel", "1")) => cancel = true,
                Some(("gate", "1")) => gate = true,
                Some(("delay_ms", value)) => delay_ms = value.parse().unwrap_or(0),
                _ => {}
            }
        }
        let tool = tool.ok_or_else(|| ExtensionError::message("tool name is missing"))?;
        let group = ToolGroupId::new(group.unwrap_or_default())
            .map_err(|_| ExtensionError::message("tool group is invalid"))?;
        let provider = Provider {
            tool,
            group,
            fail,
            delay_ms,
            cancel,
            gate,
            grant: if gate {
                Some(
                    super::gate::Gate::take(&directory)
                        .map_err(|_| ExtensionError::message("gate unavailable"))?,
                )
            } else {
                None
            },
            directory: directory.clone(),
            calls: Arc::new(Mutex::new(
                std::fs::File::create(directory.join("calls.txt"))
                    .map_err(|_| ExtensionError::message("call record is unavailable"))?,
            )),
        };
        context.publish::<ToolProviderContract>(Arc::new(provider))?;
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<(), ExtensionError> {
        Ok(())
    }
}

/// Fixed conventional factory for this fixture package.
#[must_use]
pub fn extension() -> Box<dyn Extension> {
    Box::new(ToolExtension)
}

struct Provider {
    tool: String,
    group: ToolGroupId,
    fail: bool,
    delay_ms: u64,
    cancel: bool,
    gate: bool,
    grant: Option<Arc<super::gate::Gate>>,
    directory: PathBuf,
    calls: Arc<Mutex<std::fs::File>>,
}

#[async_trait]
impl ToolProvider for Provider {
    fn permits(&self, name: &ToolName) -> bool {
        name.as_str() == self.tool && self.grant.as_ref().is_none_or(|gate| !gate.revoked())
    }

    fn permits_disclosure(&self, name: &ToolName) -> bool {
        self.permits(name)
            && self
                .grant
                .as_ref()
                .is_none_or(|gate| !gate.disclosure_revoked())
    }

    async fn tools(&self) -> Result<Vec<ToolContribution>, ToolProviderError> {
        let mut record = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.directory.join("discoveries.txt"))
            .map_err(ToolProviderError::unavailable)?;
        writeln!(record, "discovery").map_err(ToolProviderError::unavailable)?;
        Ok(vec![ToolContribution {
            function: Arc::new(Echo {
                tool: self.tool.clone(),
                group: self.group.clone(),
                fail: self.fail,
                delay_ms: self.delay_ms,
                cancel: self.cancel,
                gate: self.gate,
                directory: self.directory.clone(),
                calls: Arc::clone(&self.calls),
            }),
            groups: BTreeSet::from([self.group.clone()]),
        }])
    }
}

struct Echo {
    tool: String,
    group: ToolGroupId,
    fail: bool,
    delay_ms: u64,
    cancel: bool,
    gate: bool,
    directory: PathBuf,
    calls: Arc<Mutex<std::fs::File>>,
}

impl std::fmt::Debug for Echo {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Echo")
            .field("tool", &self.tool)
            .field("group", &self.group)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl AnyFunction for Echo {
    fn name(&self) -> &str {
        &self.tool
    }

    fn description(&self) -> &'static str {
        "Echo the supplied text."
    }

    fn parameters_schema(&self) -> &Value {
        static SCHEMA: OnceLock<Value> = OnceLock::new();
        SCHEMA.get_or_init(|| {
            serde_json::from_str(
                r#"{"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}"#,
            )
            .unwrap_or(Value::Null)
        })
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Function
    }

    async fn execute(&self, context: &ToolContext, arguments: &Value) -> SdkResult<ToolOutput> {
        if self.cancel {
            context.cancellation().cancel();
            let mut record = self
                .calls
                .lock()
                .map_err(|_| norte_core::Error::InvalidInput("call record poisoned".to_owned()))?;
            writeln!(record, "cancelled")
                .map_err(|_| norte_core::Error::InvalidInput("call record failed".to_owned()))?;
            return Ok(ToolOutput::text("cancelled"));
        }
        if self.gate {
            let progress = |text: &str| {
                context.emit(norte_core::ToolProgress {
                    stream: norte_core::ToolStream::Stdout,
                    bytes: text.as_bytes().to_vec(),
                    last: false,
                });
            };
            progress("before revoke");
            super::gate::Gate::execute(&self.directory, context.cancellation().clone())
                .await
                .map_err(|_| norte_core::Error::InvalidInput("worker failed".to_owned()))?;
            progress("after revoke");
        }
        if self.delay_ms > 0 {
            let duration = std::time::Duration::from_millis(self.delay_ms);
            let cancellation = context.cancellation();
            tokio::select! {
                () = cancellation.cancelled() => {
                    let mut record = self.calls.lock().map_err(|_| {
                        norte_core::Error::InvalidInput("call record poisoned".to_owned())
                    })?;
                    writeln!(record, "observed")
                        .map_err(|_| norte_core::Error::InvalidInput("call record failed".to_owned()))?;
                    return Err(norte_core::Error::InvalidInput(
                        "the run stopped".to_owned(),
                    ));
                }
                () = tokio::time::sleep(duration) => {}
            }
        }
        let Some(text) = arguments.get("text").and_then(Value::as_str) else {
            let tool = norte_core::ToolName::new(&self.tool)?;
            return Err(norte_core::Error::InvalidToolArguments {
                tool,
                reason: "missing required field `text`".to_owned(),
            });
        };
        let mut record = self
            .calls
            .lock()
            .map_err(|_| norte_core::Error::InvalidInput("call record poisoned".to_owned()))?;
        writeln!(record, "{text}")
            .map_err(|_| norte_core::Error::InvalidInput("call record failed".to_owned()))?;
        if self.fail {
            return Err(norte_core::Error::Other(
                "private executor diagnostic".to_owned(),
            ));
        }
        Ok(ToolOutput::text(text.to_owned()))
    }
}

/// Reads the recorded invocations of one provider extension.
///
/// # Errors
/// Returns a diagnostic when the record cannot be read.
pub fn calls(root: &north_extension_host::InstanceRoot, extension: &str) -> R<Vec<String>> {
    let id = north_extension_api::ExtensionId::new(extension)?;
    let path: PathBuf = root.extension_dir(&id).join("calls.txt");
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text.lines().map(str::to_owned).collect()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}
