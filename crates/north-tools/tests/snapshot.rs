//! Snapshot collection: identity, provenance, dedup, dynamics and failures.
#![allow(
    clippy::disallowed_types,
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::expect_used,
    reason = "tool fixtures implement the SDK AnyFunction boundary, whose arguments and schemas are serde_json values, and use valid fixture constants"
)]

#[path = "common/mod.rs"]
mod common;

use common::{StubProvider, contribution, extension_id, provider_ref, tool_name};
use norte_core::ToolOutput;
use north_tools::{ToolCompositionError, ToolContribution, ToolId, ToolSnapshot};
use std::sync::Arc;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn stub(name: &str) -> ToolContribution {
    let (tool, _) = common::StubTool::new(name, ToolOutput::text(format!("{name} output")));
    contribution(&[], Arc::new(tool))
}

#[tokio::test]
async fn no_providers_yield_an_empty_snapshot() -> Check {
    let snapshot = ToolSnapshot::collect(&[]).await?;
    assert!(snapshot.list().is_empty());
    let registry = snapshot.compose(&north_tools::ToolSelection::default())?;
    assert!(registry.is_empty());
    Ok(())
}

#[tokio::test]
async fn one_and_many_tools_are_listed() -> Check {
    let provider = StubProvider::with(vec![stub("alpha")]);
    let snapshot = ToolSnapshot::collect(&[provider_ref("one", provider)]).await?;
    assert_eq!(snapshot.list().len(), 1);

    let provider = StubProvider::with(vec![stub("alpha"), stub("beta")]);
    let snapshot = ToolSnapshot::collect(&[provider_ref("many", provider)]).await?;
    let names: Vec<String> = snapshot
        .list()
        .iter()
        .map(|tool| tool.spec.name.to_string())
        .collect();
    assert_eq!(names, vec!["alpha", "beta"]);
    Ok(())
}

#[tokio::test]
async fn two_extensions_contribute_to_one_consumer() -> Check {
    let first = StubProvider::with(vec![stub("alpha")]);
    let second = StubProvider::with(vec![stub("beta")]);
    let snapshot =
        ToolSnapshot::collect(&[provider_ref("first", first), provider_ref("second", second)])
            .await?;
    assert_eq!(snapshot.list().len(), 2);
    Ok(())
}

#[tokio::test]
async fn identity_uses_authentic_extension_provenance() -> Check {
    let provider = StubProvider::with(vec![stub("alpha")]);
    let snapshot = ToolSnapshot::collect(&[provider_ref("owner", provider)]).await?;
    let listed = snapshot.list();
    let id = listed.first().ok_or("tool")?.id.clone();
    assert_eq!(id.extension, extension_id("owner"));
    assert_eq!(id.name, tool_name("alpha"));
    assert_eq!(
        snapshot.find(&id).map(|tool| tool.spec.name),
        Some(tool_name("alpha"))
    );
    assert!(
        snapshot
            .find(&ToolId {
                extension: extension_id("other"),
                name: tool_name("alpha"),
            })
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn same_tool_name_in_two_extensions_keeps_both_identities() -> Check {
    let first = StubProvider::with(vec![stub("search")]);
    let second = StubProvider::with(vec![stub("search")]);
    let snapshot = ToolSnapshot::collect(&[
        provider_ref("filesystem", first),
        provider_ref("web", second),
    ])
    .await?;
    let listed = snapshot.list();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id.extension, extension_id("filesystem"));
    assert_eq!(listed[1].id.extension, extension_id("web"));
    assert_eq!(listed[0].spec.name, listed[1].spec.name);
    Ok(())
}

#[tokio::test]
async fn duplicate_local_identity_is_rejected() -> Check {
    let provider = StubProvider::with(vec![stub("same"), stub("same")]);
    let Err(error) = ToolSnapshot::collect(&[provider_ref("dup", provider)]).await else {
        return Err("duplicate identity must fail".into());
    };
    assert!(
        matches!(error, ToolCompositionError::DuplicateToolIdentity(_)),
        "{error:?}"
    );
    Ok(())
}

#[tokio::test]
async fn provider_failure_is_explicit_not_empty_catalog() -> Check {
    let provider = StubProvider::with(vec![stub("alpha")]);
    provider.fail("backend down");
    let Err(error) = ToolSnapshot::collect(&[provider_ref("failing", provider)]).await else {
        return Err("provider failure must fail".into());
    };
    assert!(
        matches!(error, ToolCompositionError::ProviderUnavailable { .. }),
        "{error:?}"
    );
    Ok(())
}

#[tokio::test]
async fn dynamic_changes_appear_in_new_snapshots_only() -> Check {
    let provider = StubProvider::with(vec![stub("old")]);
    let reference = provider_ref("dynamic", Arc::clone(&provider));
    let before = ToolSnapshot::collect(std::slice::from_ref(&reference)).await?;
    provider.set(vec![stub("new")]);
    let after = ToolSnapshot::collect(&[reference]).await?;
    let before_names: Vec<String> = before
        .list()
        .iter()
        .map(|tool| tool.spec.name.to_string())
        .collect();
    let after_names: Vec<String> = after
        .list()
        .iter()
        .map(|tool| tool.spec.name.to_string())
        .collect();
    assert_eq!(before_names, vec!["old"]);
    assert_eq!(after_names, vec!["new"]);
    // The previous snapshot keeps its executor and declaration.
    let registry = before.compose(&north_tools::ToolSelection {
        include: vec![north_tools::ToolSelector::Extension(extension_id(
            "dynamic",
        ))],
        ..north_tools::ToolSelection::default()
    })?;
    let output = registry
        .execute(
            &norte_core::ToolContext::new(),
            &tool_name("old"),
            serde_json::json!({}),
        )
        .await?;
    assert_eq!(output.parts.len(), 1);
    Ok(())
}

#[tokio::test]
async fn provider_omitted_from_collection_disappears() -> Check {
    // This is a manually constructed provider set, not actual extension
    // disablement by the host; it proves the snapshot reflects its inputs.
    let enabled = StubProvider::with(vec![stub("kept")]);
    let disabled = StubProvider::with(vec![stub("removed")]);
    let both = ToolSnapshot::collect(&[
        provider_ref("keeper", enabled),
        provider_ref("disabled", disabled),
    ])
    .await?;
    assert_eq!(both.list().len(), 2);
    let kept = StubProvider::with(vec![stub("kept")]);
    let only = ToolSnapshot::collect(&[provider_ref("keeper", kept)]).await?;
    let names: Vec<String> = only
        .list()
        .iter()
        .map(|tool| tool.spec.name.to_string())
        .collect();
    assert_eq!(names, vec!["kept"]);
    Ok(())
}

#[derive(Debug)]
struct InvalidFunction;

#[async_trait::async_trait]
impl norte_core::AnyFunction for InvalidFunction {
    fn name(&self) -> &'static str {
        "invalid name with spaces"
    }
    fn description(&self) -> &'static str {
        "invalid"
    }
    fn parameters_schema(&self) -> &serde_json::Value {
        static SCHEMA: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        SCHEMA.get_or_init(|| serde_json::json!({}))
    }
    async fn execute(
        &self,
        _context: &norte_core::ToolContext,
        _arguments: &serde_json::Value,
    ) -> norte_core::Result<norte_core::ToolOutput> {
        Ok(norte_core::ToolOutput::text("never"))
    }
}

#[tokio::test]
async fn invalid_contribution_is_rejected() -> Check {
    let provider = StubProvider::with(vec![contribution(&[], Arc::new(InvalidFunction))]);
    let result = ToolSnapshot::collect(&[provider_ref("invalid", provider)]).await;
    assert!(matches!(
        result,
        Err(ToolCompositionError::InvalidContribution { .. })
    ));
    Ok(())
}
