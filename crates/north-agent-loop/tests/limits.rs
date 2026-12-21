//! Operational limits and bounded work.
#![cfg(feature = "native")]

mod support;

use support::{R, agents, host, inference, models};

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

fn echo_selector() -> R<Vec<north_tools::ToolSelector>> {
    Ok(vec![north_tools::ToolSelector::Group {
        extension: north_extension_api::ExtensionId::new("example.tool-provider-a")?,
        group: north_tools::ToolGroupId::new("filesystem")?,
    }])
}

fn echo_config() -> support::tools::ProviderConfig {
    support::tools::ProviderConfig {
        extension: "example.tool-provider-a".to_owned(),
        tool: "echo".to_owned(),
        group: "filesystem".to_owned(),
        fail: false,
    }
}

#[tokio::test]
async fn the_inference_limit_stops_before_another_request() -> R {
    let fixture = host::Fixture::start(host::Options {
        agents: registry(echo_selector()?)?,
        models: catalog()?,
        tools: vec![echo_config()],
        responses: vec![
            inference::Response::Calls(vec![inference::Call {
                name: "echo".to_owned(),
                arguments: serde_json::from_str(r#"{"text":"x"}"#)?,
            }]),
            inference::Response::Text("never".to_owned()),
        ],
        loop_config: Some("[execution]\nmax_inferences = 1\n".to_owned()),
        ..host::Options::default()
    })
    .await?;
    let result = fixture.result()?;
    assert!(result.contains("termination=InferenceLimit"), "{result}");
    assert!(result.contains("inferences=1"), "{result}");
    assert_eq!(fixture.inference.requests()?.len(), 1);
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn the_tool_call_limit_prevents_effects() -> R {
    let call = || inference::Call {
        name: "echo".to_owned(),
        arguments: serde_json::from_str(r#"{"text":"x"}"#).unwrap_or_default(),
    };
    let fixture = host::Fixture::start(host::Options {
        agents: registry(echo_selector()?)?,
        models: catalog()?,
        tools: vec![echo_config()],
        responses: vec![
            inference::Response::Calls(vec![call(), call()]),
            inference::Response::Text("never".to_owned()),
        ],
        loop_config: Some("[execution]\nmax_tool_calls = 1\n".to_owned()),
        ..host::Options::default()
    })
    .await?;
    let result = fixture.result()?;
    assert!(result.contains("termination=ToolCallLimit"), "{result}");
    let calls = support::tools::calls(&fixture.root, "example.tool-provider-a")?;
    assert_eq!(calls, Vec::<String>::new());
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn the_absolute_deadline_covers_inference() -> R {
    let fixture = host::Fixture::start(host::Options {
        agents: registry(Vec::new())?,
        models: catalog()?,
        responses: vec![inference::Response::Delay(
            std::time::Duration::from_secs(5),
            "late".to_owned(),
        )],
        loop_config: Some("[execution]\ntimeout_ms = 1000\nwriter_wait_ms = 500\n".to_owned()),
        ..host::Options::default()
    })
    .await?;
    let result = fixture.result()?;
    assert!(result.contains("DeadlineExceeded"), "{result}");
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn a_history_bound_stops_a_run_without_discarding_history() -> R {
    let fixture = host::Fixture::start(host::Options {
        agents: registry(Vec::new())?,
        models: catalog()?,
        responses: vec![
            inference::Response::Text("one".to_owned()),
            inference::Response::Text("two".to_owned()),
        ],
        scenario: "runs=2\n".to_owned(),
        loop_config: Some("[history]\nmax_messages = 1\n".to_owned()),
        ..host::Options::default()
    })
    .await?;
    let result = fixture.result()?;
    assert!(result.contains("HistoryLimit"), "{result}");
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn pagination_reconstructs_one_contiguous_history() -> R {
    let fixture = host::Fixture::start(host::Options {
        agents: registry(Vec::new())?,
        models: catalog()?,
        responses: vec![
            inference::Response::Text("one".to_owned()),
            inference::Response::Text("two".to_owned()),
        ],
        scenario: "runs=2\n".to_owned(),
        loop_config: Some("[history]\npage_size = 1\n".to_owned()),
        ..host::Options::default()
    })
    .await?;
    let result = fixture.result()?;
    assert!(result.contains("termination=Completed"), "{result}");
    let requests = fixture.inference.requests()?;
    assert_eq!(requests.len(), 2, "{result}");
    assert_eq!(requests[1].messages.len(), 4);
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn an_invalid_configuration_rejects_initialization() -> R {
    for text in [
        "[execution]\nmax_concurrent_runs = 0\n",
        "[execution]\nunknown_field = 1\n",
        "[execution]\ntimeout_ms = 999999999\n",
    ] {
        let started = host::Fixture::start(host::Options {
            agents: registry(Vec::new())?,
            models: catalog()?,
            loop_config: Some(text.to_owned()),
            ..host::Options::default()
        })
        .await;
        assert!(started.is_err(), "accepted invalid configuration: {text}");
    }
    Ok(())
}
