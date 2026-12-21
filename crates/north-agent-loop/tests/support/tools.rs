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
use north_extension_api::{Extension, ExtensionContext, ExtensionError};
use north_tools::{
    ToolContribution, ToolGroupId, ToolProvider, ToolProviderContract, ToolProviderError,
};
use norte_core::{
    AnyFunction, Result as SdkResult, ToolContext, ToolKind, ToolOutput,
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
        for line in text.lines() {
            match line.split_once('=') {
                Some(("tool", value)) => tool = Some(value.to_owned()),
                Some(("group", value)) => group = Some(value.to_owned()),
                Some(("fail", "1")) => fail = true,
                _ => {}
            }
        }
        let tool = tool.ok_or_else(|| ExtensionError::message("tool name is missing"))?;
        let group =
            ToolGroupId::new(group.unwrap_or_default()).map_err(|_| {
                ExtensionError::message("tool group is invalid")
            })?;
        let provider = Provider {
            tool,
            group,
            fail,
            calls: Arc::new(Mutex::new(
                std::fs::File::create(directory.join("calls.txt")).map_err(|_| {
                    ExtensionError::message("call record is unavailable")
                })?,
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
    calls: Arc<Mutex<std::fs::File>>,
}

#[async_trait]
impl ToolProvider for Provider {
    async fn tools(&self) -> Result<Vec<ToolContribution>, ToolProviderError> {
        Ok(vec![ToolContribution {
            function: Arc::new(Echo {
                tool: self.tool.clone(),
                group: self.group.clone(),
                fail: self.fail,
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
            serde_json::from_str(r#"{"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}"#)
                .unwrap_or(Value::Null)
        })
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Function
    }

    async fn execute(&self, _context: &ToolContext, arguments: &Value) -> SdkResult<ToolOutput> {
        let text = arguments
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| norte_core::Error::InvalidInput("missing text".to_owned()))?;
        let mut record = self.calls.lock().map_err(|_| {
            norte_core::Error::InvalidInput("call record poisoned".to_owned())
        })?;
        writeln!(record, "{text}")
            .map_err(|_| norte_core::Error::InvalidInput("call record failed".to_owned()))?;
        if self.fail {
            return Err(norte_core::Error::InvalidInput(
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
