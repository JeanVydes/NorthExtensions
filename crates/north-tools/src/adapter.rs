//! Private adapter that exposes one captured declaration.
#![allow(
    clippy::disallowed_types,
    reason = "the SDK AnyFunction boundary requires serde_json::Value arguments"
)]

use crate::provider::ToolProvider;
use norte_core::{
    AnyFunction, Error, Result as SdkResult, ToolContext, ToolKind, ToolName, ToolOutput, ToolSpec,
};
use serde_json::Value;
use std::sync::Arc;

/// Wraps an executor with the validated specification captured when the
/// snapshot was collected.
///
/// Declaration properties are read from that captured specification, never
/// from the possibly changed provider function; execution, context,
/// cancellation, progress, arguments and results are delegated unchanged.
pub(super) struct CapturedFunction {
    inner: Arc<dyn AnyFunction>,
    spec: ToolSpec,
    access: ToolAccess,
}

/// Live access to one original tool under its captured provider.
#[derive(Clone)]
pub struct ToolAccess {
    pub(super) provider: Arc<dyn ToolProvider>,
    pub(super) name: ToolName,
}

impl ToolAccess {
    /// Rechecks both execution and disclosure grants for live progress.
    #[must_use]
    pub fn permits_progress(&self) -> bool {
        self.permitted() && self.provider.permits_disclosure(&self.name)
    }

    pub(super) fn permitted(&self) -> bool {
        self.provider.permits(&self.name)
    }
}

impl CapturedFunction {
    pub(super) fn new(inner: Arc<dyn AnyFunction>, spec: ToolSpec, access: ToolAccess) -> Self {
        Self {
            inner,
            spec,
            access,
        }
    }
}

impl std::fmt::Debug for CapturedFunction {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CapturedFunction")
            .field("name", &self.spec.name)
            .finish_non_exhaustive()
    }
}

#[async_trait::async_trait]
impl AnyFunction for CapturedFunction {
    fn name(&self) -> &str {
        self.spec.name.as_str()
    }

    fn description(&self) -> &str {
        &self.spec.description
    }

    fn parameters_schema(&self) -> &Value {
        &self.spec.parameters
    }

    fn kind(&self) -> ToolKind {
        self.spec.kind
    }

    fn declaration(&self) -> Option<Value> {
        self.spec.declaration.clone()
    }

    async fn execute(&self, context: &ToolContext, arguments: &Value) -> SdkResult<ToolOutput> {
        if !self.access.permitted() {
            return Err(Error::InvalidInput("tool access denied".to_owned()));
        }
        let result = self.inner.execute(context, arguments).await;
        if !self.access.permitted() {
            return Err(Error::InvalidInput("tool access denied".to_owned()));
        }
        result
    }
}
