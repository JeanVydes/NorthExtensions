//! Tool selection retains provider identity throughout a run.
#![cfg(feature = "native")]
mod support;

use norte_core::ToolName;
use north_extension_api::ExtensionId;
use north_tools::{ToolAlias, ToolId, ToolSelector};
use support::{R, agents, host, inference, models, tools};

fn id(extension: &str) -> R<ToolId> {
    Ok(ToolId {
        extension: ExtensionId::new(extension)?,
        name: ToolName::new("echo")?,
    })
}

fn provider(extension: &str) -> tools::ProviderConfig {
    tools::ProviderConfig {
        extension: extension.to_owned(),
        tool: "echo".to_owned(),
        group: "group".to_owned(),
        fail: false,
        delay_ms: 0,
        cancel: false,
        gate: false,
    }
}

#[tokio::test]
async fn aliases_preserve_provenance_and_discovery_occurs_once_per_run() -> R {
    let a = "example.tool-provider-a";
    let b = "example.tool-provider-b";
    let excluded = "example.tool-provider-c";
    let mut agent = agents::definition("primary")?;
    agent.tools.include = vec![
        ToolSelector::Tool(id(a)?),
        ToolSelector::Tool(id(b)?),
        ToolSelector::Tool(id(excluded)?),
    ];
    agent.tools.exclude = vec![ToolSelector::Tool(id(excluded)?)];
    agent.tools.aliases = vec![ToolAlias {
        tool: id(b)?,
        exposed_name: ToolName::new("other")?,
    }];
    let mut agents = agents::Registry::new();
    agents.add(agent);
    let mut models = models::Catalog::new();
    models.add("primary", "acme", "model")?;
    let fixture = host::Fixture::start(host::Options {
        agents: agents.with_default("primary")?,
        models: models.with_default("primary")?,
        tools: vec![provider(a), provider(b), provider(excluded)],
        responses: vec![
            inference::Response::Calls(vec![inference::Call {
                name: "other".to_owned(),
                arguments: serde_json::from_str(r#"{"text":"payload"}"#)?,
            }]),
            inference::Response::Text("done".to_owned()),
        ],
        ..host::Options::default()
    })
    .await?;
    assert!(fixture.result()?.contains("termination=Completed"));
    let requests = fixture.inference.requests()?;
    assert_eq!(requests.len(), 2);
    for request in &requests {
        let names: Vec<_> = request
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"echo") && names.contains(&"other"));
    }
    assert_eq!(tools::calls(&fixture.root, a)?, Vec::<String>::new());
    assert_eq!(tools::calls(&fixture.root, b)?, vec!["payload"]);
    assert_eq!(tools::calls(&fixture.root, excluded)?, Vec::<String>::new());
    for extension in [a, b, excluded] {
        let path = fixture
            .root
            .extension_dir(&ExtensionId::new(extension)?)
            .join("discoveries.txt");
        assert_eq!(std::fs::read_to_string(path)?, "discovery\n");
    }
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn overlapping_names_without_aliases_are_rejected() -> R {
    let a = "example.tool-provider-a";
    let b = "example.tool-provider-b";
    let mut agent = agents::definition("primary")?;
    agent.tools.include = vec![ToolSelector::Tool(id(a)?), ToolSelector::Tool(id(b)?)];
    let mut agents = agents::Registry::new();
    agents.add(agent);
    let mut models = models::Catalog::new();
    models.add("primary", "acme", "model")?;
    let fixture = host::Fixture::start(host::Options {
        agents: agents.with_default("primary")?,
        models: models.with_default("primary")?,
        tools: vec![provider(a), provider(b)],
        ..host::Options::default()
    })
    .await?;
    assert!(fixture.result()?.contains("Resolution"));
    assert!(fixture.inference.requests()?.is_empty());
    assert_eq!(tools::calls(&fixture.root, a)?, Vec::<String>::new());
    assert_eq!(tools::calls(&fixture.root, b)?, Vec::<String>::new());
    fixture.stop().await?;
    Ok(())
}
