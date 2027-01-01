//! Tool provider exposing `shell` (using the native `ShellRequest` schema
//! with `detach: bool`) and `manage_jobs` (status, output, wait, detach,
//! cancel, list) under the `shell` group.

use crate::action::JobAction;
use crate::jobs::JobRegistry;
use norte_core::{
    AnyFunction, FnExecutor, Result as SdkResult, ToolContext, ToolDeclaration, ToolOutput,
};
use norte_tools::ShellRequest;
use north_tools::context_scope::ToolSessionScope;
use north_tools::{ToolContribution, ToolGroupId, ToolProvider, ToolProviderError};
use std::collections::BTreeSet;
use std::sync::Arc;

struct ShellExec {
    registry: Arc<JobRegistry>,
}

#[async_trait::async_trait]
impl FnExecutor<ShellRequest, ToolOutput> for ShellExec {
    async fn call(&self, request: ShellRequest) -> SdkResult<ToolOutput> {
        self.call_with_context(&ToolContext::new(), request).await
    }

    async fn call_with_context(
        &self,
        context: &ToolContext,
        request: ShellRequest,
    ) -> SdkResult<ToolOutput> {
        let settled = self
            .registry
            .execute_shell(context, &request)
            .await
            .map_err(|err| norte_core::Error::InvalidInput(err.to_string()))?;
        Ok(settled.output)
    }
}

struct ManageJobsExec {
    registry: Arc<JobRegistry>,
}

#[async_trait::async_trait]
impl FnExecutor<JobAction, ToolOutput> for ManageJobsExec {
    async fn call(&self, action: JobAction) -> SdkResult<ToolOutput> {
        self.call_with_context(&ToolContext::new(), action).await
    }

    async fn call_with_context(
        &self,
        context: &ToolContext,
        action: JobAction,
    ) -> SdkResult<ToolOutput> {
        let scope = ToolSessionScope::from_context(context);
        let response = self
            .registry
            .handle_action(
                scope.as_ref(),
                context.correlation,
                &context.cancellation(),
                action,
            )
            .await
            .map_err(|err| norte_core::Error::InvalidInput(err.to_string()))?;
        #[expect(
            clippy::disallowed_methods,
            reason = "ToolOutput.structured encodes typed JobResponse at the tool boundary"
        )]
        let structured = serde_json::to_value(&response)?;
        let text = serde_json::to_string(&response)?;
        Ok(ToolOutput {
            parts: vec![norte_core::Part::text(text)],
            structured: Some(structured),
            is_error: false,
        })
    }
}

/// Tool provider publishing `shell` and `manage_jobs` under group `shell`.
pub(crate) struct ShellProvider {
    group: ToolGroupId,
    functions: [Arc<dyn AnyFunction>; 2],
}

impl ShellProvider {
    /// Builds the provider backed by one shared [`JobRegistry`].
    pub(crate) fn new(registry: Arc<JobRegistry>) -> Result<Self, ToolProviderError> {
        let group = ToolGroupId::new("shell").map_err(ToolProviderError::unavailable)?;
        let shell = ToolDeclaration::<ShellRequest>::new(
            "shell",
            "Run a shell script as a supervised job. Pass detach=true to return immediately with its job_id while it keeps running; attached jobs may also be detached later.",
            Arc::new(ShellExec {
                registry: Arc::clone(&registry),
            }),
        );
        let manage = ToolDeclaration::<JobAction>::new(
            "manage_jobs",
            "Inspect, read terminal output, wait for output or exit, write/send keys/interrupt/resize PTY jobs, hot-detach, cancel, or list supervised shell jobs.",
            Arc::new(ManageJobsExec { registry }),
        );
        Ok(Self {
            group,
            functions: [Arc::new(shell), Arc::new(manage)],
        })
    }
}

#[async_trait::async_trait]
impl ToolProvider for ShellProvider {
    async fn tools(&self) -> Result<Vec<ToolContribution>, ToolProviderError> {
        Ok(self
            .functions
            .iter()
            .map(|function| ToolContribution {
                function: Arc::clone(function),
                groups: BTreeSet::from([self.group.clone()]),
            })
            .collect())
    }
}
