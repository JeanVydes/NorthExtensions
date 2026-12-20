//! Private adapter that changes only a tool's exposed name.
#![allow(
    clippy::disallowed_types,
    reason = "the SDK AnyFunction boundary requires serde_json::Value arguments"
)]

use norte_core::{AnyFunction, Result, ToolContext, ToolKind, ToolName, ToolOutput};
use serde_json::Value;
use std::sync::Arc;

/// Delegates every property and the execution to the original function.
#[derive(Debug)]
pub(super) struct RenamedFunction {
    inner: Arc<dyn AnyFunction>,
    name: ToolName,
}

impl RenamedFunction {
    pub(super) fn new(inner: Arc<dyn AnyFunction>, name: ToolName) -> Self {
        Self { inner, name }
    }
}

#[async_trait::async_trait]
impl AnyFunction for RenamedFunction {
    fn name(&self) -> &str {
        self.name.as_str()
    }

    fn description(&self) -> &str {
        self.inner.description()
    }

    fn parameters_schema(&self) -> &Value {
        self.inner.parameters_schema()
    }

    fn kind(&self) -> ToolKind {
        self.inner.kind()
    }

    fn declaration(&self) -> Option<Value> {
        self.inner.declaration()
    }

    async fn execute(&self, context: &ToolContext, arguments: &Value) -> Result<ToolOutput> {
        self.inner.execute(context, arguments).await
    }
}
