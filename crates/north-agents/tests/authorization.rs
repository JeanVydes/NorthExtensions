//! Consumer-scoped authority, initialization dependencies and concurrent
//! readers of one immutable registry.

#![cfg(feature = "native")]

#[path = "support/host.rs"]
mod host;
#[path = "support/mod.rs"]
mod support;

use north_agents::AgentResolutionError;
use north_inference_api::ModelSelection;
use north_selection::BindingAlias;
use std::sync::Arc;
use support::{Catalog, binding, definition, snapshot};

#[tokio::test]
async fn resolution_is_scoped_to_each_consumer_catalog() {
    let authorized = binding("primary", "acme", "model");
    let catalog_a = Catalog::new(vec![authorized.clone()], Some(authorized));
    let catalog_b = Catalog::new(vec![binding("other", "other", "model")], None);
    let mut agent = definition("review");
    agent.model = Some(ModelSelection::Binding(
        BindingAlias::new("primary").expect("alias"),
    ));
    let tools = snapshot(&[]).await;
    assert!(
        Arc::new(agent.clone()).resolve(&catalog_a, &tools).is_ok(),
        "authorized consumer resolves"
    );
    assert!(matches!(
        Arc::new(agent).resolve(&catalog_b, &tools),
        Err(AgentResolutionError::ModelSelection(_))
    ));
}

#[tokio::test]
async fn unauthorized_default_is_not_reachable() {
    let catalog = Catalog::new(vec![binding("private-default", "acme", "model")], None);
    assert!(matches!(
        Arc::new(definition("build")).resolve(&catalog, &snapshot(&[]).await),
        Err(AgentResolutionError::MissingDefaultBinding)
    ));
}

#[tokio::test]
async fn initialization_obtains_no_service() -> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let mut bridge = host::Bridge::default();
    host::initialize(temp.path(), &mut bridge).await?;
    assert_eq!(bridge.resolutions(), 0, "Agents requests no service");
    assert_eq!(bridge.published(), 1);
    Ok(())
}

#[tokio::test]
async fn independent_consumers_share_one_registry() -> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    std::fs::create_dir_all(temp.path().join("agents"))?;
    std::fs::write(
        temp.path().join("agents/build.toml"),
        "id = \"build\"\nname = \"Build\"\n[instructions]\ntext = \"x\"\n",
    )?;
    let registry = host::registry(temp.path())
        .await
        .map_err(std::io::Error::other)?;

    let first_binding = binding("first", "acme", "model");
    let second_binding = binding("second", "acme", "model");
    let first_catalog = Arc::new(Catalog::new(
        vec![first_binding.clone()],
        Some(first_binding),
    ));
    let second_catalog = Arc::new(Catalog::new(
        vec![second_binding.clone()],
        Some(second_binding),
    ));
    let id: north_agents::AgentId = "build".parse()?;

    let first = tokio::spawn({
        let registry = Arc::clone(&registry);
        let id = id.clone();
        async move {
            let tools = snapshot(&[]).await;
            for _ in 0..64 {
                let definition = registry.get(&id).expect("shared definition");
                definition
                    .resolve(first_catalog.as_ref(), &tools)
                    .expect("first consumer");
            }
        }
    });
    let second = tokio::spawn({
        let registry = Arc::clone(&registry);
        async move {
            let tools = snapshot(&[]).await;
            for _ in 0..64 {
                let definition = registry.get(&id).expect("shared definition");
                definition
                    .resolve(second_catalog.as_ref(), &tools)
                    .expect("second consumer");
            }
        }
    });
    first.await?;
    second.await?;
    Ok(())
}
