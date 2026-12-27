//! The loop's own RAEP operation contribution.
#![cfg(feature = "native")]

mod support;

use north_operation_api::{
    ContractVersion, ExtensionName, OperationContractId, ResourceRef, Scope, ScopeCheck,
    StandardScope,
};
use support::{R, agents, host, models};

#[tokio::test]
async fn the_loop_contributes_one_authorized_operation() -> R {
    let mut registry = agents::Registry::new();
    registry.add(agents::definition("alpha")?);
    let registry = registry.with_default("alpha")?;
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    let catalog = catalog.with_default("primary")?;
    let fixture = host::Fixture::start(host::Options {
        agents: registry,
        models: catalog,
        ..host::Options::default()
    })
    .await?;
    let id = OperationContractId {
        name: ExtensionName::new("north.agent-loop.execute")?,
        version: ContractVersion::new("0.2.0")?,
    };
    let discovery = ScopeCheck {
        scope: Scope::Standard(StandardScope::Discover),
        resource: ResourceRef::Server,
        operation: Some(id.clone()),
    };
    // The fixture may install other operation-contributing extensions (such as
    // the real Conversations extension); exactly one source must own the loop's
    // own RAEP contract.
    let sources: Vec<_> = fixture
        .operations
        .sources()?
        .into_iter()
        .filter(|source| source.authorize(&discovery))
        .collect();
    assert_eq!(sources.len(), 1);
    let loop_source = &sources[0];
    assert!(loop_source.authorize(&discovery));
    let foreign = ScopeCheck {
        operation: Some(OperationContractId {
            name: ExtensionName::new("north.other.operation")?,
            version: ContractVersion::new("0.1.0")?,
        }),
        ..discovery.clone()
    };
    assert!(!loop_source.authorize(&foreign));
    let wrong_scope = ScopeCheck {
        scope: Scope::Extension(ExtensionName::new("north.agent-loop.execute")?),
        ..discovery
    };
    assert!(!loop_source.authorize(&wrong_scope));
    fixture.stop().await?;
    Ok(())
}
