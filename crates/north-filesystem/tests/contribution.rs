//! Native declarations and configuration through the real North registry.
use norte_core::{AnyFunction, Error, ToolContext, ToolName, ToolRegistry};
use norte_tools::{
    EditCode, EditOutcome, SearchLimits, SearchTool, edit_tool, files::LocalFileSystem, read_tool,
    write_tool,
};
use north_extension_api::ExtensionId;
use north_extension_api::{Extension, ExtensionContext, ExtensionError};
use north_extension_host::{
    InstanceRoot, ManifestDigest, NoHostServices, Registration, initialize_all, manifest,
};
use north_tools::{
    ToolAlias, ToolGroupId, ToolId, ToolProviderContract, ToolSelection, ToolSelector, ToolSnapshot,
};
use serde::Deserialize;
use std::sync::Arc;

type Check<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Consumer;

#[async_trait::async_trait]
impl Extension for Consumer {
    async fn initialize(
        &mut self,
        context: &mut ExtensionContext<'_>,
    ) -> Result<(), ExtensionError> {
        probe(context)
            .await
            .map_err(|e| ExtensionError::message(e.to_string()))
    }
    async fn shutdown(&mut self) -> Result<(), ExtensionError> {
        Ok(())
    }
}

fn registrations() -> Check<Vec<Registration>> {
    let provider = manifest::parse(include_bytes!("../extension.toml"))?;
    let consumer = manifest::parse(
        br#"[extension]
id = "example.consumer"
name = "Consumer"
version = "0.1.0"
[compatibility]
extension_api = "0.1.0"
[requires."north.tools.provider"]
version = "1.0.0"
cardinality = "zero-or-more"
"#,
    )?;
    let digest = ManifestDigest::parse_hex("0".repeat(64))?;
    Ok(vec![
        Registration::new(provider, None, digest.clone(), north_filesystem::extension),
        Registration::new(consumer, None, digest, || Box::new(Consumer)),
    ])
}

#[tokio::test]
async fn registry_checks_native_identity_selection_and_errors() -> Check {
    let temp = tempfile::tempdir()?;
    let root = InstanceRoot::for_config(&temp.path().join("north.toml"))?;
    root.ensure_layout()?;
    let running = initialize_all(registrations()?, &root, &NoHostServices).await?;
    running.shutdown().await?;
    let dir = root.extension_dir(&north_extension_api::ExtensionId::new("north.filesystem")?);
    for invalid in [
        "unknown=true",
        "search_root=2",
        "search_root=''",
        "[invalid",
    ] {
        std::fs::write(dir.join("config.toml"), invalid)?;
        let Err(error) = initialize_all(registrations()?, &root, &NoHostServices).await else {
            return Err("invalid configuration accepted".into());
        };
        assert!(error.to_string().contains("filesystem"), "{error}");
    }
    Ok(())
}

async fn probe(context: &mut ExtensionContext<'_>) -> Check {
    let marker = context.directory().root().join("filesystem.txt");
    let providers = context.require_all_with_origin::<ToolProviderContract>()?;
    let snapshot = ToolSnapshot::collect(&providers).await?;
    let extension = north_extension_api::ExtensionId::new("north.filesystem")?;
    let group = ToolSelector::Group {
        extension: extension.clone(),
        group: ToolGroupId::new("filesystem")?,
    };
    let selection = ToolSelection {
        include: vec![group],
        ..ToolSelection::default()
    };
    let selected = snapshot.compose_resolved(&selection)?;
    let registry = selected.registry();
    let search = SearchTool::new(
        Arc::new(LocalFileSystem),
        ".".into(),
        SearchLimits::default(),
    );
    let native: [Arc<dyn AnyFunction>; 4] = [
        read_tool(),
        write_tool(),
        edit_tool(),
        Arc::new(search.into_declaration()),
    ];
    assert_eq!(registry.len(), 4);
    for function in native {
        let spec = function.spec()?;
        assert_eq!(registry.spec(&spec.name), Some(&spec));
        assert_eq!(
            selected.identity(&spec.name).map(|id| &id.extension),
            Some(&extension)
        );
    }
    check_alias(&snapshot, selection, extension)?;
    check_errors(registry, &marker).await
}

fn check_alias(snapshot: &ToolSnapshot, selection: ToolSelection, extension: ExtensionId) -> Check {
    let write = ToolId {
        extension: extension.clone(),
        name: ToolName::new("write")?,
    };
    let read = ToolId {
        extension,
        name: ToolName::new("read")?,
    };
    let alias = ToolName::new("inspect")?;
    let narrowed = snapshot.compose_resolved(&ToolSelection {
        exclude: vec![ToolSelector::Tool(write.clone())],
        aliases: vec![ToolAlias {
            tool: read.clone(),
            exposed_name: alias.clone(),
        }],
        ..selection
    })?;
    assert_eq!(narrowed.identity(&alias), Some(&read));
    assert!(narrowed.registry().get(&write.name).is_none());
    assert!(narrowed.registry().get(&read.name).is_none());
    Ok(())
}

async fn check_errors(registry: &ToolRegistry, marker: &std::path::Path) -> Check {
    let ctx = ToolContext::new();
    let write = registry
        .execute(&ctx, &ToolName::new("write")?, serde_json::from_str("{}")?)
        .await;
    assert!(matches!(write, Err(Error::InvalidToolArguments { .. })));
    let missing = norte_tools::ReadRequest::new(marker.with_file_name("missing.txt"));
    let read = registry
        .execute(
            &ctx,
            &ToolName::new("read")?,
            serde_json::from_slice(&serde_json::to_vec(&missing)?)?,
        )
        .await;
    assert!(matches!(read, Err(Error::Io(_))), "{read:?}");
    std::fs::write(marker, "existing text")?;
    let invalid = norte_tools::EditRequest::new(marker, "no such content", "replacement");
    let edit = registry
        .execute(
            &ctx,
            &ToolName::new("edit")?,
            serde_json::from_slice(&serde_json::to_vec(&invalid)?)?,
        )
        .await?;
    assert!(edit.is_error);
    let outcome = EditOutcome::deserialize(edit.structured.ok_or("missing edit outcome")?)?;
    assert_eq!(outcome.code, EditCode::NoMatch);
    assert!(!outcome.written);
    assert_eq!(std::fs::read_to_string(marker)?, "existing text");
    Ok(())
}
