//! The injected service handle: all operations, writer ownership, rejection.
#![cfg(feature = "jsonl")]

use north_conversations::{
    ConversationId, ConversationQuery, CreateConversation, OperationId, ReadRequest, SegmentId,
};
#[path = "service_shared/mod.rs"]
mod shared;

use north_extension_api::ExtensionContext;
use shared::{Bridge, Check, directory, initialize, message, name, page, require, wait};

#[tokio::test]
async fn reads_and_navigation_work_through_the_injected_service() -> Check {
    let temp = tempfile::tempdir()?;
    let plugin = temp.path().join("plugin");
    let mut bridge = Bridge::default();
    let _extension = initialize(&mut bridge, &plugin).await?;
    let store = require(&mut bridge, &plugin)?;
    let id = ConversationId::generate();
    let created = store.create(
        CreateConversation {
            id,
            operation_id: OperationId::generate(),
            name: name("service")?,
            messages: vec![message("first")],
        },
        &wait(),
    )?;
    let listing = store.list(
        ConversationQuery {
            after: None,
            limit: page(10)?,
        },
        &wait(),
    )?;
    assert_eq!(listing.entries.len(), 1);
    let _info = store.get(id, &wait())?.ok_or("info")?;
    let _head = store.head(id, &wait())?.ok_or("head")?;
    let root = SegmentId::root(id);
    let snapshot = store.snapshot(id, root, &wait())?.ok_or("snapshot")?;
    let segment = store.segment_info(id, root, &wait())?.ok_or("segment")?;
    assert_eq!(segment.metadata.segment_id, root);
    assert_eq!(segment.metadata.next, None);
    let read = store.read(
        ReadRequest {
            snapshot,
            after: None,
            limit: page(10)?,
        },
        &wait(),
    )?;
    let reference = read.entries.first().ok_or("entry")?.reference;
    let entry = store.resolve(reference, &wait())?.ok_or("resolved")?;
    assert_eq!(entry.message.text(), "first");
    let _ = created;
    Ok(())
}

#[tokio::test]
async fn shutdown_after_partial_initialization_is_safe() -> Check {
    let temp = tempfile::tempdir()?;
    let plugin = temp.path().join("plugin");
    let mut bridge = Bridge::default();
    let mut extension = north_conversations::extension();
    {
        let mut context = ExtensionContext::new(directory(&plugin)?, &mut bridge);
        extension.initialize(&mut context).await?;
    }
    extension.shutdown().await?;
    extension.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn invalid_configuration_fails_initialization_without_panic() -> Check {
    let temp = tempfile::tempdir()?;
    let plugin = temp.path().join("plugin");
    std::fs::create_dir(&plugin)?;
    std::fs::write(plugin.join("config.toml"), "not = toml =")?;
    let mut bridge = Bridge::default();
    let mut extension = north_conversations::extension();
    let mut context = ExtensionContext::new(directory(&plugin)?, &mut bridge);
    let result = extension.initialize(&mut context).await;
    assert!(
        result.is_err(),
        "invalid configuration must fail initialization"
    );
    // Shutdown remains safe after the failed initialization.
    extension.shutdown().await?;
    Ok(())
}
