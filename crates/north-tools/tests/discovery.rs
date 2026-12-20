//! Corrective findings CT-02 and CT-04: bounded discovery and identity.
#![allow(
    clippy::disallowed_types,
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::expect_used,
    reason = "tool fixtures implement the SDK AnyFunction boundary, whose arguments and schemas are serde_json values, and use valid fixture constants"
)]

#[path = "common/mod.rs"]
mod common;

use common::{StubProvider, contribution, extension_id, provider_ref, tool_name};
use norte_core::{AnyFunction, Result as SdkResult, ToolContext, ToolKind, ToolOutput, ToolSpec};
use north_tools::{
    DiscoveryLimits, ToolAlias, ToolCompositionError, ToolContribution, ToolId, ToolProvider,
    ToolProviderError, ToolSelection, ToolSelector, ToolSnapshot,
};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Blocked;

#[async_trait::async_trait]
impl ToolProvider for Blocked {
    async fn tools(&self) -> Result<Vec<ToolContribution>, ToolProviderError> {
        std::future::pending::<()>().await;
        Ok(Vec::new())
    }
}

struct Cancelling;

#[async_trait::async_trait]
impl ToolProvider for Cancelling {
    async fn tools(&self) -> Result<Vec<ToolContribution>, ToolProviderError> {
        Err(ToolProviderError::Cancelled)
    }
}

fn provider_of<P: ToolProvider + 'static>(
    extension: &str,
    provider: Arc<P>,
) -> north_extension_api::ProvidedServiceRef<north_tools::ToolProviderContract> {
    north_extension_api::ProvidedServiceRef {
        provider: extension_id(extension),
        service: provider,
    }
}

#[tokio::test]
async fn discovery_is_bounded_and_failures_stay_distinct() -> Check {
    let limits = DiscoveryLimits::default().with_wait(Duration::from_millis(50));
    let blocked =
        ToolSnapshot::collect_with(&[provider_of("blocked", Arc::new(Blocked))], &limits).await;
    assert!(matches!(
        blocked,
        Err(ToolCompositionError::DiscoveryTimeout { .. })
    ));

    let cancelling =
        ToolSnapshot::collect_with(&[provider_of("cancelling", Arc::new(Cancelling))], &limits)
            .await;
    assert!(matches!(
        cancelling,
        Err(ToolCompositionError::ProviderCancelled { .. })
    ));

    let failing = StubProvider::with(vec![]);
    failing.fail("down");
    let failing = ToolSnapshot::collect_with(&[provider_ref("failing", failing)], &limits).await;
    assert!(matches!(
        failing,
        Err(ToolCompositionError::ProviderUnavailable { .. })
    ));

    let many: Vec<ToolContribution> = (0..300)
        .map(|index| {
            let (tool, _) = common::StubTool::new(&format!("tool{index}"), ToolOutput::text("x"));
            contribution(&[], Arc::new(tool))
        })
        .collect();
    let excessive =
        ToolSnapshot::collect_with(&[provider_ref("many", StubProvider::with(many))], &limits)
            .await;
    assert!(matches!(
        excessive,
        Err(ToolCompositionError::DiscoveryLimit(_))
    ));

    let huge = ToolContribution {
        function: Arc::new(HugeSchema),
        groups: std::collections::BTreeSet::new(),
    };
    let oversized = ToolSnapshot::collect_with(
        &[provider_ref("huge", StubProvider::with(vec![huge]))],
        &limits,
    )
    .await;
    assert!(matches!(
        oversized,
        Err(ToolCompositionError::DiscoveryLimit(_))
    ));
    Ok(())
}

#[derive(Debug)]
struct HugeSchema;

#[async_trait::async_trait]
impl AnyFunction for HugeSchema {
    fn name(&self) -> &str {
        "huge"
    }
    fn description(&self) -> &str {
        "huge"
    }
    fn parameters_schema(&self) -> &Value {
        static SCHEMA: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
        SCHEMA.get_or_init(|| json!({"type": "object", "pad": "x".repeat(9 * 1024 * 1024)}))
    }
    async fn execute(&self, _: &ToolContext, _: &Value) -> SdkResult<ToolOutput> {
        Ok(ToolOutput::text("never"))
    }
}

#[derive(Debug)]
struct SecretError;

impl std::fmt::Display for SecretError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("bearer SYNTHETIC-SECRET-TOKEN")
    }
}

impl std::error::Error for SecretError {}

#[tokio::test]
async fn provider_payloads_are_redacted() -> Check {
    struct Leaking;
    #[async_trait::async_trait]
    impl ToolProvider for Leaking {
        async fn tools(&self) -> Result<Vec<ToolContribution>, ToolProviderError> {
            Err(ToolProviderError::unavailable(SecretError))
        }
    }
    let error = ToolSnapshot::collect(&[provider_of("leaking", Arc::new(Leaking))])
        .await
        .err()
        .ok_or("provider must fail")?;
    let debug = format!("{error:?}");
    let display = error.to_string();
    assert!(!debug.contains("SYNTHETIC-SECRET-TOKEN"), "{debug}");
    assert!(!display.contains("SYNTHETIC-SECRET-TOKEN"), "{display}");
    // Causes remain reachable at deliberate diagnostic boundaries.
    use std::error::Error as _;
    let mut source = error.source();
    let mut found = false;
    while let Some(cause) = source {
        if cause.downcast_ref::<SecretError>().is_some() {
            found = true;
            break;
        }
        source = cause.source();
    }
    assert!(found, "original cause must stay reachable");
    Ok(())
}

#[tokio::test]
async fn exposed_names_resolve_to_their_original_identities() -> Check {
    let first = StubProvider::with(vec![{
        let (tool, _) = common::StubTool::new("search", ToolOutput::text("from first"));
        contribution(&[], Arc::new(tool))
    }]);
    let second = StubProvider::with(vec![{
        let (tool, _) = common::StubTool::new("search", ToolOutput::text("from second"));
        contribution(&[], Arc::new(tool))
    }]);
    let snapshot =
        ToolSnapshot::collect(&[provider_ref("first", first), provider_ref("second", second)])
            .await?;
    let first_id = ToolId {
        extension: extension_id("first"),
        name: tool_name("search"),
    };
    let second_id = ToolId {
        extension: extension_id("second"),
        name: tool_name("search"),
    };
    let composed = snapshot.compose_resolved(&ToolSelection {
        include: vec![
            ToolSelector::Extension(extension_id("first")),
            ToolSelector::Extension(extension_id("second")),
        ],
        exclude: Vec::new(),
        aliases: vec![
            ToolAlias {
                tool: first_id.clone(),
                exposed_name: tool_name("file_search"),
            },
            ToolAlias {
                tool: second_id.clone(),
                exposed_name: tool_name("web_search"),
            },
        ],
    })?;
    assert_eq!(
        composed.identity(&tool_name("file_search")),
        Some(&first_id)
    );
    assert_eq!(
        composed.identity(&tool_name("web_search")),
        Some(&second_id)
    );
    let context = ToolContext::new();
    let first = composed
        .registry()
        .execute(&context, &tool_name("file_search"), json!({}))
        .await?;
    let second = composed
        .registry()
        .execute(&context, &tool_name("web_search"), json!({}))
        .await?;
    let text = |output: &ToolOutput| -> String {
        match output.parts.first() {
            Some(norte_core::Part::Text(part)) => part.text.clone(),
            _ => String::new(),
        }
    };
    assert_eq!(text(&first), "from first");
    assert_eq!(text(&second), "from second");
    Ok(())
}
