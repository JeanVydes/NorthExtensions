//! The injected service handle: all operations, writer ownership, rejection.
#![cfg(feature = "jsonl")]

use north_conversations::{
    ConversationId, ConversationName, ConversationQuery, ConversationStore, ConversationWriter,
    ConversationsContract, CreateConversation, NewMessage, OperationId, PageLimit, ReadRequest,
    SegmentId, Wait,
};
use north_extension_api::{
    CompositionAccess, CompositionError, Extension, ExtensionContext, ExtensionDirectory,
    ResolveMode, ServiceId,
};
use std::any::{Any, TypeId};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
type Erased = Arc<dyn Any + Send + Sync>;
type Service = Arc<dyn ConversationStore<Writer = ConversationWriter>>;

#[derive(Default)]
struct Bridge {
    published: BTreeMap<ServiceId, Vec<Erased>>,
}

impl CompositionAccess for Bridge {
    fn publish(
        &mut self,
        service: &ServiceId,
        _contract_type: TypeId,
        _service_type: TypeId,
        _version: &str,
        value: Erased,
    ) -> Result<(), CompositionError> {
        self.published
            .entry(service.clone())
            .or_default()
            .push(value);
        Ok(())
    }

    fn resolve(
        &mut self,
        service: &ServiceId,
        _contract_type: TypeId,
        _service_type: TypeId,
        mode: ResolveMode,
    ) -> Result<Vec<Erased>, CompositionError> {
        let values = self.published.get(service).cloned().unwrap_or_default();
        match mode {
            ResolveMode::Single => {
                if values.len() == 1 {
                    Ok(values)
                } else {
                    Err(CompositionError::MissingService(service.clone()))
                }
            }
            ResolveMode::Optional => Ok(values.into_iter().take(1).collect()),
            ResolveMode::All => Ok(values),
        }
    }
}

fn wait() -> Wait {
    Wait::new(Duration::from_secs(30))
}

fn directory(path: &Path) -> Check<ExtensionDirectory> {
    Ok(ExtensionDirectory::new(path.to_path_buf())?)
}

async fn initialize(bridge: &mut Bridge, path: &Path) -> Check<Box<dyn Extension>> {
    let mut extension = north_conversations::extension();
    let mut context = ExtensionContext::new(directory(path)?, bridge);
    extension.initialize(&mut context).await?;
    Ok(extension)
}

fn require(bridge: &mut Bridge, path: &Path) -> Check<Service> {
    let mut context = ExtensionContext::new(directory(path)?, bridge);
    Ok(context.require::<ConversationsContract>()?)
}

fn message(text: &str) -> NewMessage {
    NewMessage {
        id: north_conversations::ItemId::generate(),
        message: norte_core::Message::user(text),
    }
}

fn name(text: &str) -> Check<ConversationName> {
    Ok(ConversationName::new(text)?)
}

fn page(limit: usize) -> Check<PageLimit> {
    Ok(PageLimit::new(limit)?)
}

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
