//! Corrective findings CT-01..CT-04.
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
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Function whose declared specification changes after collection.
struct MutableTool {
    name: String,
    shared: Arc<Mutex<(String, Value)>>,
    output: ToolOutput,
}

impl std::fmt::Debug for MutableTool {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("MutableTool")
            .field(&self.name)
            .finish()
    }
}

#[async_trait::async_trait]
impl AnyFunction for MutableTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        "declared"
    }
    fn parameters_schema(&self) -> &Value {
        static SCHEMA: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
        SCHEMA.get_or_init(|| json!({"type": "object"}))
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Function
    }
    fn spec(&self) -> SdkResult<ToolSpec> {
        let shared = self
            .shared
            .lock()
            .map_err(|_| norte_core::Error::InvalidInput("fixture lock poisoned".to_owned()))?;
        Ok(ToolSpec {
            name: tool_name(&self.name),
            description: shared.0.clone(),
            kind: ToolKind::Function,
            parameters: shared.1.clone(),
            declaration: None,
        })
    }
    async fn execute(&self, _context: &ToolContext, _arguments: &Value) -> SdkResult<ToolOutput> {
        Ok(self.output.clone())
    }
}

fn mutable(name: &str) -> (ToolContribution, Arc<Mutex<(String, Value)>>) {
    let shared = Arc::new(Mutex::new((
        "original description".to_owned(),
        json!({"type": "object", "title": "original"}),
    )));
    let tool = MutableTool {
        name: name.to_owned(),
        shared: Arc::clone(&shared),
        output: ToolOutput::text("mutable output"),
    };
    (contribution(&[], Arc::new(tool)), shared)
}

#[tokio::test]
async fn captured_declarations_do_not_follow_provider_changes() -> Check {
    for aliased in [false, true] {
        let (tool, shared) = mutable("mutable");
        let provider = StubProvider::with(vec![tool]);
        let snapshot = ToolSnapshot::collect(&[provider_ref("mutable-ext", provider)]).await?;
        {
            let mut guard = shared.lock().map_err(|_| "lock")?;
            guard.0 = "changed description".to_owned();
            guard.1 = json!({"type": "object", "title": "changed"});
        }
        let selection = ToolSelection {
            include: vec![ToolSelector::Extension(extension_id("mutable-ext"))],
            exclude: Vec::new(),
            aliases: if aliased {
                vec![ToolAlias {
                    tool: ToolId {
                        extension: extension_id("mutable-ext"),
                        name: tool_name("mutable"),
                    },
                    exposed_name: tool_name("renamed"),
                }]
            } else {
                Vec::new()
            },
        };
        let composed = snapshot.compose_resolved(&selection)?;
        let exposed = if aliased {
            tool_name("renamed")
        } else {
            tool_name("mutable")
        };
        let spec = composed.registry().spec(&exposed).ok_or("spec")?;
        assert_eq!(spec.description, "original description");
        assert_eq!(
            spec.parameters,
            json!({"type": "object", "title": "original"})
        );
        let output = composed
            .registry()
            .execute(&ToolContext::new(), &exposed, json!({}))
            .await?;
        assert_eq!(output.parts.len(), 1);
        // The captured spec is what the adapter itself reports.
        let function = composed.registry().get(&exposed).ok_or("function")?;
        assert_eq!(function.spec()?.description, "original description");
    }
    Ok(())
}

#[tokio::test]
async fn provider_managed_declarations_are_rejected() -> Check {
    #[derive(Debug)]
    struct Managed;
    #[async_trait::async_trait]
    impl AnyFunction for Managed {
        fn name(&self) -> &str {
            "managed"
        }
        fn description(&self) -> &str {
            "provider-managed"
        }
        fn parameters_schema(&self) -> &Value {
            static SCHEMA: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
            SCHEMA.get_or_init(|| json!({}))
        }
        async fn execute(&self, _: &ToolContext, _: &Value) -> SdkResult<ToolOutput> {
            Ok(ToolOutput::text("never"))
        }
        fn spec(&self) -> SdkResult<ToolSpec> {
            Ok(ToolSpec {
                name: tool_name("managed"),
                description: "provider-managed".to_owned(),
                kind: ToolKind::Function,
                parameters: json!({}),
                declaration: Some(json!({"type": "web_search"})),
            })
        }
    }
    let provider = StubProvider::with(vec![contribution(&[], Arc::new(Managed))]);
    let result = ToolSnapshot::collect(&[provider_ref("managed-ext", provider)]).await;
    assert!(matches!(
        result,
        Err(ToolCompositionError::ProviderManagedDeclaration(_))
    ));
    Ok(())
}
