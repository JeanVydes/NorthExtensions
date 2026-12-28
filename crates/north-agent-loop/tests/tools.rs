//! Native tool orchestration, correlation and disclosure.
#![cfg(feature = "native")]

mod support;

use norte_core::{CallId, Part, ToolCallPart, ToolName};
use support::{R, agents, host, inference, models, tools};

fn registry(selectors: Vec<north_tools::ToolSelector>) -> R<agents::Registry> {
    let mut registry = agents::Registry::new();
    let mut definition = agents::definition("alpha")?;
    definition.tools.include = selectors;
    registry.add(definition);
    registry.with_default("alpha")
}

fn catalog() -> R<models::Catalog> {
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    catalog.with_default("primary")
}

fn config(extension: &str, tool: &str, group: &str, fail: bool) -> tools::ProviderConfig {
    tools::ProviderConfig {
        extension: extension.to_owned(),
        tool: tool.to_owned(),
        group: group.to_owned(),
        fail,
        delay_ms: 0,
        cancel: false,
        gate: false,
    }
}

fn call(name: &str) -> R<inference::Call> {
    Ok(inference::Call {
        name: name.to_owned(),
        arguments: serde_json::from_str(r#"{"text":"payload"}"#)?,
    })
}

#[tokio::test]
async fn a_tool_batch_executes_and_feeds_the_next_inference() -> R {
    let selectors = vec![north_tools::ToolSelector::Group {
        extension: north_extension_api::ExtensionId::new("example.tool-provider-a")?,
        group: north_tools::ToolGroupId::new("filesystem")?,
    }];
    let fixture = host::Fixture::start(host::Options {
        agents: registry(selectors)?,
        models: catalog()?,
        tools: vec![config(
            "example.tool-provider-a",
            "echo",
            "filesystem",
            false,
        )],
        responses: vec![
            inference::Response::Calls(vec![call("echo")?]),
            inference::Response::Text("finished".to_owned()),
        ],
        ..host::Options::default()
    })
    .await?;
    let result = fixture.result()?;
    assert!(result.contains("termination=Completed"), "{result}");
    assert!(result.contains("inferences=2"), "{result}");
    assert!(result.contains("tool_calls=1"), "{result}");
    assert_eq!(
        tools::calls(&fixture.root, "example.tool-provider-a")?,
        vec!["payload".to_owned()]
    );
    let requests = fixture.inference.requests()?;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].tools.len(), 1);
    let committed = requests[1]
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .any(|part| matches!(part, Part::ToolResult(result) if !result.is_error));
    assert!(
        committed,
        "the second inference must see the committed result"
    );
    let entries = fixture.entries()?;
    let provenances: Vec<_> = entries.iter().map(|entry| &entry.provenance).collect();
    let provider = north_extension_api::ExtensionId::new("example.tool-provider-a")?;
    assert_eq!(
        provenances,
        vec![
            &north_conversations::MessageProvenance::User,
            &north_conversations::MessageProvenance::Model,
            &north_conversations::MessageProvenance::Extension {
                extension: provider,
                visibility: north_conversations::ExtensionVisibility::Internal
            },
            &north_conversations::MessageProvenance::Model,
        ]
    );
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn an_unavailable_tool_is_closed_with_a_safe_result() -> R {
    let fixture = host::Fixture::start(host::Options {
        agents: registry(Vec::new())?,
        models: catalog()?,
        responses: vec![
            inference::Response::Calls(vec![call("missing")?]),
            inference::Response::Text("continued".to_owned()),
        ],
        ..host::Options::default()
    })
    .await?;
    let result = fixture.result()?;
    assert!(result.contains("termination=Completed"), "{result}");
    assert!(result.contains("inferences=2"), "{result}");
    let requests = fixture.inference.requests()?;
    let closed = requests[1]
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            Part::ToolResult(result) if result.is_error => Some(result),
            _ => None,
        })
        .ok_or("missing closed result")?;
    assert!(
        closed
            .parts
            .iter()
            .any(|part| matches!(part, Part::Text(text) if text.text.contains("unavailable")))
    );
    let entries = fixture.entries()?;
    let provenances: Vec<_> = entries.iter().map(|entry| &entry.provenance).collect();
    let loop_ext = north_extension_api::ExtensionId::new("north.agent-loop")?;
    assert_eq!(
        provenances,
        vec![
            &north_conversations::MessageProvenance::User,
            &north_conversations::MessageProvenance::Model,
            &north_conversations::MessageProvenance::Extension {
                extension: loop_ext,
                visibility: north_conversations::ExtensionVisibility::Internal
            },
            &north_conversations::MessageProvenance::Model,
        ]
    );
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn duplicate_call_identifiers_never_execute_twice() -> R {
    let selectors = vec![north_tools::ToolSelector::Group {
        extension: north_extension_api::ExtensionId::new("example.tool-provider-a")?,
        group: north_tools::ToolGroupId::new("filesystem")?,
    }];
    let id = CallId::new();
    let duplicate = vec![
        Part::ToolCall(ToolCallPart {
            call_id: id,
            name: ToolName::new("echo")?,
            arguments: serde_json::from_str(r#"{"text":"one"}"#)?,
            continuity: None,
        }),
        Part::ToolCall(ToolCallPart {
            call_id: id,
            name: ToolName::new("echo")?,
            arguments: serde_json::from_str(r#"{"text":"two"}"#)?,
            continuity: None,
        }),
    ];
    let fixture = host::Fixture::start(host::Options {
        agents: registry(selectors)?,
        models: catalog()?,
        tools: vec![config(
            "example.tool-provider-a",
            "echo",
            "filesystem",
            false,
        )],
        responses: vec![
            inference::Response::Parts(duplicate),
            inference::Response::Text("continued".to_owned()),
        ],
        ..host::Options::default()
    })
    .await?;
    let result = fixture.result()?;
    assert!(result.contains("DuplicateToolCall"), "{result}");
    let calls = tools::calls(&fixture.root, "example.tool-provider-a")?;
    assert_eq!(calls, Vec::<String>::new());
    let history = fixture.history()?;
    assert_eq!(history.len(), 1);
    assert_eq!(history.first().ok_or("user")?.role, norte_core::Role::User);
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn executor_diagnostics_never_become_model_content() -> R {
    let selectors = vec![north_tools::ToolSelector::Group {
        extension: north_extension_api::ExtensionId::new("example.tool-provider-a")?,
        group: north_tools::ToolGroupId::new("filesystem")?,
    }];
    let fixture = host::Fixture::start(host::Options {
        agents: registry(selectors)?,
        models: catalog()?,
        tools: vec![config(
            "example.tool-provider-a",
            "echo",
            "filesystem",
            true,
        )],
        responses: vec![inference::Response::Calls(vec![call("echo")?])],
        ..host::Options::default()
    })
    .await?;
    let result = fixture.result()?;
    assert!(result.contains("ToolExecution"), "{result}");
    let requests = fixture.inference.requests()?;
    assert_eq!(requests.len(), 1);
    for request in &requests {
        for message in &request.messages {
            assert!(!message.text().contains("secret"));
        }
    }
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn the_tool_context_carries_the_run_cancellation() -> R {
    let selectors = vec![north_tools::ToolSelector::Group {
        extension: north_extension_api::ExtensionId::new("example.tool-provider-a")?,
        group: north_tools::ToolGroupId::new("filesystem")?,
    }];
    let fixture = host::Fixture::start(host::Options {
        agents: registry(selectors)?,
        models: catalog()?,
        tools: vec![tools::ProviderConfig {
            extension: "example.tool-provider-a".to_owned(),
            tool: "echo".to_owned(),
            group: "filesystem".to_owned(),
            fail: false,
            delay_ms: 0,
            cancel: true,
            gate: false,
        }],
        responses: vec![inference::Response::Calls(vec![call("echo")?])],
        ..host::Options::default()
    })
    .await?;
    let result = fixture.result()?;
    // The executor cancelled the shared run token through its tool context.
    assert!(result.contains("Cancelled"), "{result}");
    assert_eq!(
        tools::calls(&fixture.root, "example.tool-provider-a")?,
        vec!["cancelled".to_owned()]
    );
    fixture.stop().await?;
    Ok(())
}

#[path = "support/rejected_responses.rs"]
mod rejected_responses;
