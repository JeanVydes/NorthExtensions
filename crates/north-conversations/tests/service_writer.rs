//! Mutation and writer-ownership behavior through the injected service handle.
#![cfg(feature = "jsonl")]

#[path = "service_shared/mod.rs"]
mod shared;

use north_conversations::{
    AppendMessages, ConversationId, CreateConversation, ForkConversation, MessageBoundary,
    OperationId, RenameConversation, RevertConversation, SegmentId, StoreError,
    TransitionConversation,
};
use north_extension_api::ExtensionContext;
use shared::{Bridge, Check, directory, initialize, message, name, page, require, wait};

#[tokio::test]
async fn mutations_and_lifecycle_work_through_the_injected_service() -> Check {
    let temp = tempfile::tempdir()?;
    let plugin = temp.path().join("plugin");
    let mut bridge = Bridge::default();
    let mut extension = initialize(&mut bridge, &plugin).await?;
    let store = require(&mut bridge, &plugin)?;
    let id = ConversationId::generate();
    let created = store.create(
        CreateConversation {
            id,
            operation_id: OperationId::generate(),
            name: name("mutations")?,
            messages: vec![message("first")],
        },
        &wait(),
    )?;
    let root = SegmentId::root(id);
    let entry = store
        .read(
            north_conversations::ReadRequest {
                snapshot: store.head(id, &wait())?.ok_or("head")?,
                after: None,
                limit: page(10)?,
            },
            &wait(),
        )?
        .entries
        .first()
        .ok_or("entry")?
        .reference;
    let mut writer = store.acquire_writer(id, &wait())?.ok_or("writer")?;
    let appended = store.append(
        &mut writer,
        AppendMessages {
            operation_id: OperationId::generate(),
            expected: created.content_revision,
            messages: vec![message("second")],
        },
        &wait(),
    )?;
    let renamed = store.rename(
        id,
        RenameConversation {
            operation_id: OperationId::generate(),
            name: name("renamed")?,
        },
        &wait(),
    )?;
    assert_eq!(renamed.content_revision, appended.content_revision);
    let transitioned = store.transition(
        &mut writer,
        TransitionConversation {
            operation_id: OperationId::generate(),
            expected: appended.content_revision,
            successor: SegmentId::generate(),
            messages: vec![message("third")],
        },
        &wait(),
    )?;
    let forked = store
        .fork(
            ForkConversation {
                operation_id: OperationId::generate(),
                source: entry,
                boundary: MessageBoundary::Through,
                destination: ConversationId::generate(),
                name: name("fork")?,
            },
            &wait(),
        )?
        .ok_or("fork receipt")?;
    assert_ne!(forked.conversation_id, id);
    let reverted = store
        .revert(
            &mut writer,
            RevertConversation {
                operation_id: OperationId::generate(),
                expected: transitioned.content_revision,
                source: entry,
                boundary: MessageBoundary::Through,
                successor: SegmentId::generate(),
            },
            &wait(),
        )?
        .ok_or("revert receipt")?;
    assert_eq!(reverted.conversation_id, id);
    store.release_writer(writer)?;
    let deleter = store.acquire_writer(id, &wait())?.ok_or("deleter")?;
    store.delete(deleter, &wait())?;
    assert_eq!(store.get(id, &wait())?, None);
    let _ = root;
    extension.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn foreign_writer_is_rejected_without_changing_history() -> Check {
    let temp = tempfile::tempdir()?;
    let plugin = temp.path().join("plugin");
    let mut bridge = Bridge::default();
    let mut first = initialize(&mut bridge, &plugin).await?;
    let service_a = require(&mut bridge, &plugin)?;

    let mut other_bridge = Bridge::default();
    let mut second = initialize(&mut other_bridge, &plugin).await?;
    let service_b = require(&mut other_bridge, &plugin)?;

    let id = ConversationId::generate();
    let created = service_a.create(
        CreateConversation {
            id,
            operation_id: OperationId::generate(),
            name: name("foreign")?,
            messages: vec![message("kept")],
        },
        &wait(),
    )?;
    let mut writer = service_a.acquire_writer(id, &wait())?.ok_or("writer")?;
    let head_before = service_a.head(id, &wait())?.ok_or("head")?;
    let rejected = service_b.append(
        &mut writer,
        AppendMessages {
            operation_id: OperationId::generate(),
            expected: created.content_revision,
            messages: vec![message("must not appear")],
        },
        &wait(),
    );
    assert!(matches!(rejected, Err(StoreError::InvalidWriter)));
    let head_after = service_a.head(id, &wait())?.ok_or("head")?;
    assert_eq!(head_before.version, head_after.version);
    service_a.release_writer(writer)?;
    first.shutdown().await?;
    second.shutdown().await?;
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
