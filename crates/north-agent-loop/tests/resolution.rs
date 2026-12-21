//! Agent, model and tool resolution per run.
#![cfg(feature = "native")]

mod support;

use norte_core::ReasoningRequest;
use support::{R, agents, host, inference, models};

fn catalog() -> R<models::Catalog> {
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    catalog.with_default("primary")
}

#[tokio::test]
async fn an_unknown_agent_is_rejected_before_inference_or_mutation() -> R {
    let mut registry = agents::Registry::new();
    registry.add(agents::definition("alpha")?);
    let registry = registry.with_default("alpha")?;
    let fixture = host::Fixture::start(host::Options {
        agents: registry,
        models: catalog()?,
        responses: vec![inference::Response::Text("never".to_owned())],
        scenario: "agents=missing\n".to_owned(),
        ..host::Options::default()
    })
    .await?;
    let result = fixture.result()?;
    assert!(result.contains("UnknownAgent"), "{result}");
    assert!(fixture.inference.requests()?.is_empty());
    assert_eq!(fixture.history()?, Vec::<norte_core::Message>::new());
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn an_absent_selection_without_a_default_fails_explicitly() -> R {
    let mut registry = agents::Registry::new();
    registry.add(agents::definition("alpha")?);
    let fixture = host::Fixture::start(host::Options {
        agents: registry,
        models: catalog()?,
        responses: vec![inference::Response::Text("never".to_owned())],
        ..host::Options::default()
    })
    .await?;
    let result = fixture.result()?;
    assert!(result.contains("MissingDefaultAgent"), "{result}");
    assert!(fixture.inference.requests()?.is_empty());
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn unavailable_required_tools_fail_before_provider_contact() -> R {
    let mut registry = agents::Registry::new();
    let mut definition = agents::definition("alpha")?;
    definition.tools.include = vec![north_tools::ToolSelector::Tool(north_tools::ToolId {
        extension: north_extension_api::ExtensionId::new("example.absent")?,
        name: norte_core::ToolName::new("missing")?,
    })];
    registry.add(definition);
    let registry = registry.with_default("alpha")?;
    let fixture = host::Fixture::start(host::Options {
        agents: registry,
        models: catalog()?,
        responses: vec![inference::Response::Text("never".to_owned())],
        ..host::Options::default()
    })
    .await?;
    let result = fixture.result()?;
    assert!(result.contains("Resolution"), "{result}");
    assert!(fixture.inference.requests()?.is_empty());
    assert_eq!(fixture.history()?, Vec::<norte_core::Message>::new());
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn generation_and_reasoning_settings_survive_resolution() -> R {
    let mut registry = agents::Registry::new();
    let mut definition = agents::definition("alpha")?;
    definition.generation.temperature = Some(0.25);
    definition.generation.top_p = Some(0.5);
    definition.generation.max_output_tokens = Some(128);
    definition.generation.seed = Some(7);
    definition.generation.stop_sequences = vec!["STOP".to_owned()];
    definition.reasoning = ReasoningRequest::Budget(128);
    registry.add(definition);
    let registry = registry.with_default("alpha")?;
    let fixture = host::Fixture::start(host::Options {
        agents: registry,
        models: catalog()?,
        responses: vec![inference::Response::Text("done".to_owned())],
        ..host::Options::default()
    })
    .await?;
    let requests = fixture.inference.requests()?;
    let result = fixture.result()?;
    assert_eq!(requests.len(), 1, "{result}");
    assert_eq!(requests[0].params.temperature, Some(0.25));
    assert_eq!(requests[0].params.top_p, Some(0.5));
    assert_eq!(requests[0].params.max_output_tokens, Some(128));
    assert_eq!(requests[0].params.seed, Some(7));
    assert_eq!(requests[0].params.stop_sequences, vec!["STOP".to_owned()]);
    assert_eq!(requests[0].reasoning, ReasoningRequest::Budget(128));
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn missing_required_dependencies_reject_composition_before_readiness() -> R {
    for missing in [
        "agents",
        "models",
        "inference",
        "operations",
        "conversations",
    ] {
        let result = host::Fixture::start(host::Options {
            missing: if missing == "conversations" {
                vec![]
            } else {
                vec![missing]
            },
            conversations: missing != "conversations",
            ..host::Options::default()
        })
        .await;
        assert!(
            result.is_err(),
            "composition unexpectedly accepted missing {missing}"
        );
    }
    Ok(())
}
