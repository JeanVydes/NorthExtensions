//! Shared fixtures for the `north-tools` contract tests.
#![allow(dead_code, reason = "each test binary uses a subset of the fixtures")]
#![allow(
    clippy::disallowed_types,
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::expect_used,
    reason = "tool fixtures implement the SDK AnyFunction boundary, whose arguments and schemas are serde_json values, and use valid fixture constants"
)]

use norte_core::{
    AnyFunction, Result as SdkResult, ToolContext, ToolKind, ToolName, ToolOutput, ToolProgress,
    ToolStream,
};
use north_extension_api::{ExtensionId, ProvidedServiceRef};
use north_tools::{
    ToolContribution, ToolGroupId, ToolProvider, ToolProviderContract, ToolProviderError,
};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

/// What one executor observed during a call.
#[derive(Clone, Debug, Default)]
pub struct Observed {
    pub call_id: Option<String>,
    pub cancelled: bool,
    pub progress: usize,
}

pub struct StubTool {
    name: String,
    description: String,
    schema: Value,
    output: ToolOutput,
    observed: Arc<Mutex<Observed>>,
    emit_progress: bool,
}

impl StubTool {
    pub fn new(name: &str, output: ToolOutput) -> (Self, Arc<Mutex<Observed>>) {
        let observed = Arc::new(Mutex::new(Observed::default()));
        (
            Self {
                name: name.to_owned(),
                description: format!("stub {name}"),
                schema: json!({"type": "object"}),
                output,
                observed: Arc::clone(&observed),
                emit_progress: false,
            },
            observed,
        )
    }

    pub fn with_progress(mut self) -> Self {
        self.emit_progress = true;
        self
    }
}

impl std::fmt::Debug for StubTool {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("StubTool").field(&self.name).finish()
    }
}

#[async_trait::async_trait]
impl AnyFunction for StubTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters_schema(&self) -> &Value {
        &self.schema
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Function
    }

    async fn execute(&self, context: &ToolContext, _arguments: &Value) -> SdkResult<ToolOutput> {
        if let Ok(mut observed) = self.observed.lock() {
            observed.call_id = context.call_id.map(|id| id.to_string());
            observed.cancelled = context.is_cancelled();
        }
        if self.emit_progress {
            context.emit(ToolProgress {
                stream: ToolStream::Stdout,
                bytes: b"progress".to_vec(),
                last: false,
            });
        }
        Ok(self.output.clone())
    }
}

/// Progress sink counting emitted chunks.
#[derive(Default)]
pub struct CountingSink(pub AtomicUsize);

impl norte_core::ProgressSink for CountingSink {
    fn send(&self, _progress: ToolProgress) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

type StoredContribution = (
    Arc<dyn AnyFunction>,
    std::collections::BTreeSet<ToolGroupId>,
);

/// Provider with a mutable contribution set and optional failure.
#[derive(Default)]
pub struct StubProvider {
    contributions: Mutex<Vec<StoredContribution>>,
    failure: Mutex<Option<String>>,
    pub calls: AtomicUsize,
}

impl StubProvider {
    pub fn with(contributions: Vec<ToolContribution>) -> Arc<Self> {
        let provider = Self::default();
        provider.set(contributions);
        Arc::new(provider)
    }

    pub fn set(&self, contributions: Vec<ToolContribution>) {
        if let Ok(mut stored) = self.contributions.lock() {
            *stored = contributions
                .into_iter()
                .map(|contribution| (contribution.function, contribution.groups))
                .collect();
        }
    }

    pub fn fail(&self, message: &str) {
        if let Ok(mut failure) = self.failure.lock() {
            *failure = Some(message.to_owned());
        }
    }
}

#[async_trait::async_trait]
impl ToolProvider for StubProvider {
    async fn tools(&self) -> Result<Vec<ToolContribution>, ToolProviderError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(message) = self
            .failure
            .lock()
            .ok()
            .and_then(|mut failure| failure.take())
        {
            return Err(ToolProviderError::Unavailable(Box::new(
                std::io::Error::other(message),
            )));
        }
        let stored = self
            .contributions
            .lock()
            .map_err(|_| ToolProviderError::WorkerStopped)?;
        Ok(stored
            .iter()
            .map(|(function, groups)| ToolContribution {
                function: Arc::clone(function),
                groups: groups.clone(),
            })
            .collect())
    }
}

pub fn extension_id(name: &str) -> ExtensionId {
    ExtensionId::new(format!("example.{name}")).expect("fixture extension identity")
}

pub fn group(name: &str) -> ToolGroupId {
    ToolGroupId::new(name).expect("fixture group")
}

pub fn provider_ref(
    extension: &str,
    provider: Arc<StubProvider>,
) -> ProvidedServiceRef<ToolProviderContract> {
    ProvidedServiceRef {
        provider: extension_id(extension),
        service: provider,
    }
}

pub fn contribution(groups: &[&str], function: Arc<dyn AnyFunction>) -> ToolContribution {
    ToolContribution {
        function,
        groups: groups.iter().map(|name| group(name)).collect(),
    }
}

pub fn tool_name(name: &str) -> ToolName {
    ToolName::new(name).expect("fixture tool name")
}
