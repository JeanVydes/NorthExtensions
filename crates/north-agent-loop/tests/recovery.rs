//! Interrupted tool-call reconciliation without reexecution.
#![cfg(feature = "native")]

mod support;

use norte_core::{Message, Part};
use support::{R, agents, host, inference, models};

fn registry() -> R<agents::Registry> {
    let mut registry = agents::Registry::new();
    let mut definition = agents::definition("alpha")?;
    definition.tools.include = vec![north_tools::ToolSelector::Group {
        extension: north_extension_api::ExtensionId::new("example.tool-provider-a")?,
        group: north_tools::ToolGroupId::new("filesystem")?,
    }];
    registry.add(definition);
    registry.with_default("alpha")
}

fn catalog() -> R<models::Catalog> {
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    catalog.with_default("primary")
}

async fn start(responses: Vec<inference::Response>, scenario: &str) -> R<host::Fixture> {
    host::Fixture::start(host::Options {
        agents: registry()?,
        models: catalog()?,
        tools: vec![support::tools::ProviderConfig {
            extension: "example.tool-provider-a".to_owned(),
            tool: "echo".to_owned(),
            group: "filesystem".to_owned(),
            fail: false,
            delay_ms: 0,
            cancel: false,
            gate: false,
        }],
        responses,
        scenario: scenario.to_owned(),
        ..host::Options::default()
    })
    .await
}

fn error_results(messages: &[Message]) -> Vec<String> {
    messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            Part::ToolResult(result) if result.is_error => Some(
                result
                    .parts
                    .iter()
                    .filter_map(|part| match part {
                        Part::Text(text) => Some(text.text.clone()),
                        _ => None,
                    })
                    .collect::<String>(),
            ),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn an_interrupted_call_is_closed_without_invoking_the_executor() -> R {
    let fixture = start(
        vec![inference::Response::Text("after".to_owned())],
        "seed=interrupted\n",
    )
    .await?;
    let history = fixture.history()?;
    let repaired = error_results(&history);
    assert_eq!(repaired.len(), 1, "{repaired:?}");
    assert!(repaired[0].contains("interrupted"));
    let entries = fixture.entries()?;
    let loop_ext = north_extension_api::ExtensionId::new("north.agent-loop")?;
    assert_eq!(
        entries.get(2).ok_or("repaired entry")?.provenance,
        north_conversations::MessageProvenance::Extension {
            extension: loop_ext,
            visibility: north_conversations::ExtensionVisibility::Internal
        }
    );
    let calls = support::tools::calls(&fixture.root, "example.tool-provider-a")?;
    assert_eq!(calls, Vec::<String>::new());
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn a_committed_result_is_preserved_and_only_the_rest_is_repaired() -> R {
    let fixture = start(
        vec![inference::Response::Text("after".to_owned())],
        "seed=partial\n",
    )
    .await?;
    let history = fixture.history()?;
    let repaired = error_results(&history);
    assert_eq!(repaired.len(), 1, "{repaired:?}");
    let committed = history
        .iter()
        .flat_map(|message| message.parts.iter())
        .filter(|part| matches!(part, Part::ToolResult(result) if !result.is_error))
        .count();
    assert_eq!(committed, 1, "the authorized result must not be duplicated");
    let entries = fixture.entries()?;
    assert_eq!(
        entries.get(2).ok_or("committed entry")?.provenance,
        north_conversations::MessageProvenance::Extension {
            extension: north_extension_api::ExtensionId::new("example.tool-provider-a")?,
            visibility: north_conversations::ExtensionVisibility::Internal
        }
    );
    assert_eq!(
        entries.get(3).ok_or("repaired entry")?.provenance,
        north_conversations::MessageProvenance::Extension {
            extension: north_extension_api::ExtensionId::new("north.agent-loop")?,
            visibility: north_conversations::ExtensionVisibility::Internal
        }
    );
    let calls = support::tools::calls(&fixture.root, "example.tool-provider-a")?;
    assert_eq!(calls, Vec::<String>::new());
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn a_second_pass_repairs_nothing() -> R {
    let fixture = start(
        vec![
            inference::Response::Text("one".to_owned()),
            inference::Response::Text("two".to_owned()),
        ],
        "seed=interrupted\nruns=2\n",
    )
    .await?;
    let history = fixture.history()?;
    assert_eq!(error_results(&history).len(), 1);
    assert_eq!(fixture.inference.requests()?.len(), 2);
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn a_result_before_its_call_is_rejected_without_repair() -> R {
    let fixture = start(
        vec![inference::Response::Text("after".to_owned())],
        "seed=misordered\n",
    )
    .await?;
    let result = fixture.result()?;
    assert!(result.contains("InvalidHistory"), "{result}");
    let history = fixture.history()?;
    assert_eq!(history.len(), 2, "no repair may be committed");
    assert_eq!(error_results(&history), Vec::<String>::new());
    fixture.stop().await?;
    Ok(())
}
