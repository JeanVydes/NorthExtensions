//! One complete conversational execution.
#![cfg(feature = "native")]

mod support;

use north_conversations::{ConversationStore, PageLimit, ReadRequest, Wait};
use support::{R, agents, host, inference, models};
use std::str::FromStr;

async fn fixture(responses: Vec<inference::Response>) -> R<host::Fixture> {
    let mut registry = agents::Registry::new();
    registry.add(agents::definition("alpha")?);
    let registry = registry.with_default("alpha")?;
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    let catalog = catalog.with_default("primary")?;
    host::Fixture::start(host::Options {
        agents: registry,
        models: catalog,
        responses,
        ..host::Options::default()
    })
    .await
}

#[tokio::test]
async fn one_text_turn_completes_and_persists() -> R {
    let fixture = fixture(vec![inference::Response::Text("hello back".to_owned())]).await?;
    let result = fixture.result()?;
    assert!(result.contains("termination=Completed"), "{result}");
    assert!(result.contains("inferences=1"), "{result}");
    assert!(result.contains("tool_calls=0"), "{result}");
    assert!(result.contains("last_assistant=true"), "{result}");

    let requests = fixture.inference.requests()?;
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].binding.to_string(), "primary");
    assert_eq!(requests[0].model.provider.as_str(), "acme/edge");
    assert_eq!(requests[0].model.model.as_str(), "family/model-a");
    // One native system message with the selected agent's instructions,
    // then the committed user message.
    assert!(requests[0].tools.is_empty(), "zero providers is valid");
    assert_eq!(requests[0].messages.len(), 2);
    assert_eq!(requests[0].messages[0].text(), "alpha instructions");
    assert_eq!(requests[0].messages[1].text(), "hello");

    // The committed conversation is authoritative and independently readable.
    let id_line = result
        .lines()
        .find(|line| line.starts_with("conversation="))
        .ok_or("missing conversation identity")?;
    let id = north_conversations::ConversationId::from_str(
        id_line.trim_start_matches("conversation="),
    )?;
    let store = fixture.read_store()?;
    let wait = Wait::new(std::time::Duration::from_secs(5));
    let snapshot = store.head(id, &wait)?.ok_or("missing snapshot")?;
    let page = store.read(
        ReadRequest {
            snapshot,
            after: None,
            limit: PageLimit::new(64)?,
        },
        &wait,
    )?;
    assert_eq!(page.entries.len(), 2);
    assert_eq!(page.entries[0].message.text(), "hello");
    assert_eq!(page.entries[1].message.text(), "hello back");
    assert!(page.entries[1].message.origin.is_some());

    fixture.stop().await?;
    Ok(())
}
