//! Regression tests ensuring recoverable tool errors become bounded model
//! feedback and continue the loop rather than aborting the run.
#![cfg(feature = "native")]

mod support;

use norte_core::Part;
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

#[tokio::test]
async fn invalid_tool_arguments_feed_back_to_model_and_continue_loop() -> R {
    let selectors = vec![north_tools::ToolSelector::Group {
        extension: north_extension_api::ExtensionId::new("example.tool-provider-a")?,
        group: north_tools::ToolGroupId::new("filesystem")?,
    }];
    let bad_call = inference::Call {
        name: "echo".to_owned(),
        arguments: serde_json::from_str(r#"{"wrong":true}"#)?,
    };
    let good_call = inference::Call {
        name: "echo".to_owned(),
        arguments: serde_json::from_str(r#"{"text":"recovered"}"#)?,
    };
    let fixture = host::Fixture::start(host::Options {
        agents: registry(selectors)?,
        models: catalog()?,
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
            inference::Response::Calls(vec![bad_call]),
            inference::Response::Calls(vec![good_call]),
            inference::Response::Text("done".to_owned()),
        ],
        ..host::Options::default()
    })
    .await?;
    let result = fixture.result()?;
    assert!(result.contains("termination=Completed"), "{result}");
    assert!(result.contains("inferences=3"), "{result}");
    assert!(result.contains("tool_calls=2"), "{result}");

    let requests = fixture.inference.requests()?;
    assert_eq!(requests.len(), 3);
    let feedback = requests[1]
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            Part::ToolResult(result) if result.is_error => Some(result),
            _ => None,
        })
        .ok_or("missing error feedback sent to second inference")?;
    assert!(
        feedback.parts.iter().any(
            |part| matches!(part, Part::Text(text) if text.text.contains("Invalid arguments for tool"))
        ),
        "unexpected feedback: {feedback:?}"
    );
    assert_eq!(
        tools::calls(&fixture.root, "example.tool-provider-a")?,
        vec!["recovered".to_owned()]
    );
    let entries = fixture.entries()?;
    let loop_ext = north_extension_api::ExtensionId::new("north.agent-loop")?;
    assert_eq!(
        entries[2].provenance,
        north_conversations::MessageProvenance::Extension {
            extension: loop_ext,
            visibility: north_conversations::ExtensionVisibility::Internal
        }
    );
    fixture.stop().await?;
    Ok(())
}
