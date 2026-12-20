//! Real execution through the native registry: context, output, arguments.
#![allow(
    clippy::disallowed_types,
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::expect_used,
    reason = "tool fixtures implement the SDK AnyFunction boundary, whose arguments and schemas are serde_json values, and use valid fixture constants"
)]

#[path = "common/mod.rs"]
mod common;

use common::{CountingSink, StubProvider, contribution, extension_id, provider_ref, tool_name};
use norte_core::{
    AnyFunction, CallId, Error, Result as SdkResult, ToolContext, ToolKind, ToolOutput,
    ToolProgress,
};
use north_tools::{ToolContribution, ToolId, ToolSelection, ToolSelector, ToolSnapshot};
use serde_json::{Value, json};
use std::sync::Arc;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn stub(
    name: &str,
    output: ToolOutput,
) -> (ToolContribution, Arc<std::sync::Mutex<common::Observed>>) {
    let (tool, observed) = common::StubTool::new(name, output);
    (contribution(&[], Arc::new(tool)), observed)
}

#[tokio::test]
async fn execute_reaches_the_original_executor_with_its_context() -> Check {
    let output = ToolOutput {
        parts: vec![
            norte_core::Part::Text(norte_core::TextPart::new("first")),
            norte_core::Part::Text(norte_core::TextPart::new("second")),
        ],
        structured: Some(json!({"answer": 42})),
        is_error: false,
    };
    let (contribution, observed) = stub("witness", output.clone());
    let provider = StubProvider::with(vec![contribution]);
    let snapshot = ToolSnapshot::collect(&[provider_ref("executor", provider)]).await?;
    let registry = snapshot.compose(&ToolSelection {
        include: vec![ToolSelector::Extension(extension_id("executor"))],
        ..ToolSelection::default()
    })?;
    let sink = Arc::new(CountingSink::default());
    let cancellation = norte_core::Cancellation::new();
    cancellation.cancel();
    let context = ToolContext::new()
        .with_call(CallId::new())
        .with_cancellation(cancellation)
        .with_progress(Arc::clone(&sink) as Arc<dyn norte_core::ProgressSink>);
    let result = registry
        .execute(&context, &tool_name("witness"), json!({}))
        .await?;
    assert_eq!(result, output);
    let seen = observed.lock().map_err(|_| "lock")?.clone();
    assert!(seen.call_id.is_some());
    assert!(seen.cancelled);
    Ok(())
}

#[derive(serde::Deserialize)]
struct TypedArgs {
    count: u64,
}

#[derive(Debug)]
struct TypedTool;

#[async_trait::async_trait]
impl AnyFunction for TypedTool {
    fn name(&self) -> &'static str {
        "typed"
    }
    fn description(&self) -> &'static str {
        "typed arguments"
    }
    fn parameters_schema(&self) -> &Value {
        static SCHEMA: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
        SCHEMA.get_or_init(|| json!({"type": "object", "required": ["count"]}))
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Function
    }
    async fn execute(&self, _context: &ToolContext, arguments: &Value) -> SdkResult<ToolOutput> {
        let parsed: TypedArgs = serde_json::from_value(arguments.clone()).map_err(|error| {
            Error::InvalidToolArguments {
                tool: tool_name("typed"),
                reason: error.to_string(),
            }
        })?;
        Ok(ToolOutput::text(parsed.count.to_string()))
    }
}

#[tokio::test]
async fn invalid_typed_arguments_are_rejected() -> Check {
    let provider = StubProvider::with(vec![contribution(&[], Arc::new(TypedTool))]);
    let snapshot = ToolSnapshot::collect(&[provider_ref("typed", provider)]).await?;
    let registry = snapshot.compose(&ToolSelection {
        include: vec![ToolSelector::Extension(extension_id("typed"))],
        ..ToolSelection::default()
    })?;
    let context = ToolContext::new();
    let ok = registry
        .execute(&context, &tool_name("typed"), json!({"count": 3}))
        .await?;
    assert_eq!(ok.parts.len(), 1);
    let invalid = registry
        .execute(&context, &tool_name("typed"), json!({"count": "three"}))
        .await;
    assert!(
        matches!(invalid, Err(Error::InvalidToolArguments { .. })),
        "{invalid:?}"
    );
    Ok(())
}

#[tokio::test]
async fn two_registries_compose_simultaneously_from_one_snapshot() -> Check {
    let (first, _) = stub("alpha", ToolOutput::text("alpha"));
    let (second, _) = stub("beta", ToolOutput::text("beta"));
    let provider = StubProvider::with(vec![first, second]);
    let snapshot = ToolSnapshot::collect(&[provider_ref("shared", provider)]).await?;
    let left = snapshot.compose(&ToolSelection {
        include: vec![ToolSelector::Tool(ToolId {
            extension: extension_id("shared"),
            name: tool_name("alpha"),
        })],
        ..ToolSelection::default()
    })?;
    let right = snapshot.compose(&ToolSelection {
        include: vec![ToolSelector::Tool(ToolId {
            extension: extension_id("shared"),
            name: tool_name("beta"),
        })],
        ..ToolSelection::default()
    })?;
    let context = ToolContext::new();
    assert!(
        left.execute(&context, &tool_name("alpha"), json!({}))
            .await
            .is_ok()
    );
    assert!(
        left.execute(&context, &tool_name("beta"), json!({}))
            .await
            .is_err()
    );
    assert!(
        right
            .execute(&context, &tool_name("beta"), json!({}))
            .await
            .is_ok()
    );
    assert!(
        right
            .execute(&context, &tool_name("alpha"), json!({}))
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn canonical_identity_is_not_a_local_alias() -> Check {
    let first = StubProvider::with(vec![
        (contribution(
            &[],
            Arc::new({
                let (tool, _) = common::StubTool::new("alpha", ToolOutput::text("one"));
                tool
            }),
        )),
    ]);
    let second = StubProvider::with(vec![
        (contribution(
            &[],
            Arc::new({
                let (tool, _) = common::StubTool::new("alpha", ToolOutput::text("two"));
                tool
            }),
        )),
    ]);
    let left = ToolSnapshot::collect(&[provider_ref("same", first)]).await?;
    let right = ToolSnapshot::collect(&[provider_ref("same", second)]).await?;
    let left_id = left.list().first().ok_or("tool")?.id.clone();
    let right_id = right.list().first().ok_or("tool")?.id.clone();
    assert_eq!(left_id, right_id);
    Ok(())
}

#[tokio::test]
async fn progress_reaches_the_host_sink() -> Check {
    let (tool, _) = common::StubTool::new("noisy", ToolOutput::text("done"));
    let provider = StubProvider::with(vec![contribution(&[], Arc::new(tool.with_progress()))]);
    let snapshot = ToolSnapshot::collect(&[provider_ref("progress", provider)]).await?;
    let registry = snapshot.compose(&ToolSelection {
        include: vec![ToolSelector::Extension(extension_id("progress"))],
        ..ToolSelection::default()
    })?;
    let sink = Arc::new(CountingSink::default());
    let context =
        ToolContext::new().with_progress(Arc::clone(&sink) as Arc<dyn norte_core::ProgressSink>);
    registry
        .execute(&context, &tool_name("noisy"), json!({}))
        .await?;
    assert_eq!(sink.0.load(std::sync::atomic::Ordering::SeqCst), 1);
    let _ = ToolProgress {
        stream: norte_core::ToolStream::Stdout,
        bytes: Vec::new(),
        last: true,
    };
    Ok(())
}
