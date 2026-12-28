//! Persistence failures must fence external effects and prevent retries.
#![cfg(feature = "native")]
mod support;

use north_agent_loop::{DeliveryPolicy, InputId, LoopError, SubmitRequest, WakePolicy};
use north_conversations::{
    ConversationId, ConversationName, CreateConversation, ItemId, OperationId, Wait,
};
use std::sync::Arc;
use std::time::Duration;
use support::{
    R, agents, host, inference, models,
    store::{Fault, Intercept},
    tools,
};
use tokio_util::sync::CancellationToken;

#[allow(
    clippy::too_many_lines,
    reason = "one sequential fixture exercises all injected persistence and release failures through the same setup"
)]
async fn exercise(fault: Fault) -> R {
    let source = host::Fixture::start(host::Options {
        scenario: "manual=true\n".to_owned(),
        ..host::Options::default()
    })
    .await?;
    let native = support::consumer::take_store(&source.consumer_dir())?;
    let _unused = source.take_service()?;
    let conversation = ConversationId::generate();
    native.create(
        CreateConversation {
            id: conversation,
            operation_id: OperationId::generate(),
            name: ConversationName::new("fault")?,
            messages: Vec::new(),
        },
        &Wait::new(Duration::from_secs(5)),
    )?;
    let mut registry = agents::Registry::new();
    let mut agent = agents::definition("primary")?;
    agent.tools.include = vec![north_tools::ToolSelector::Group {
        extension: north_extension_api::ExtensionId::new("example.tool-provider-a")?,
        group: north_tools::ToolGroupId::new("filesystem")?,
    }];
    registry.add(agent);
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    let fixture = host::Fixture::start(host::Options {
        agents: registry.with_default("primary")?,
        models: catalog.with_default("primary")?,
        store: Some(Arc::new(Intercept {
            inner: Arc::clone(&native),
            fault,
            acquiring: None,
            committed: None,
        })),
        conversations: false,
        tools: vec![tools::ProviderConfig {
            extension: "example.tool-provider-a".to_owned(),
            tool: "echo".to_owned(),
            group: "filesystem".to_owned(),
            fail: false,
            delay_ms: 0,
            cancel: false,
            gate: false,
        }],
        responses: vec![
            inference::Response::Calls(vec![inference::Call {
                name: "echo".to_owned(),
                arguments: serde_json::from_str(r#"{"text":"payload"}"#)?,
            }]),
            inference::Response::Text("continued".to_owned()),
        ],
        scenario: "manual=true\n".to_owned(),
        ..host::Options::default()
    })
    .await?;
    let service = fixture.take_service()?;
    let request = || SubmitRequest {
        conversation,
        agent: None,
        model_override: None,
        reasoning_override: None,
        operation: OperationId::generate(),
        item: ItemId::generate(),
        input: InputId::generate(),
        delivery: DeliveryPolicy::Submit,
        wake: WakePolicy::WakeIfIdle,
        message: norte_core::Message::user("hello"),
    };
    let result = service.run(request(), CancellationToken::new()).await;
    let calls = support::tools::calls(&fixture.root, "example.tool-provider-a")?;
    match fault {
        Fault::Assistant => {
            assert!(result.is_err());
            assert_eq!(
                calls,
                Vec::<String>::new(),
                "effect ran after failed assistant commit"
            );
            assert_eq!(fixture.inference.requests()?.len(), 1);
        }
        Fault::ToolResult => {
            assert!(matches!(result, Err(LoopError::OutcomeUnknown)));
            assert_eq!(calls, vec!["payload".to_owned()]);
            service.run(request(), CancellationToken::new()).await?;
            assert_eq!(
                support::tools::calls(&fixture.root, "example.tool-provider-a")?,
                calls
            );
            assert_eq!(fixture.inference.requests()?.len(), 2);
        }
        Fault::ReleaseError => {
            assert!(
                result.is_ok(),
                "a secondary release failure must not discard committed work: {result:?}"
            );
            assert_eq!(calls, vec!["payload".to_owned()]);
            assert_eq!(fixture.inference.requests()?.len(), 2);
        }
        Fault::None | Fault::SteerUser | Fault::Admission | Fault::Release => {
            return Err("missing fault".into());
        }
    }
    fixture.stop().await?;
    source.stop().await?;
    Ok(())
}

#[tokio::test]
async fn failed_assistant_commit_prevents_tool_effect() -> R {
    exercise(Fault::Assistant).await
}

#[tokio::test]
async fn uncertain_tool_result_commit_never_repeats_the_effect() -> R {
    exercise(Fault::ToolResult).await
}

#[tokio::test]
async fn release_failure_after_commit_preserves_the_committed_run() -> R {
    exercise(Fault::ReleaseError).await
}
