#![cfg(feature = "jsonl")]
#![allow(
    dead_code,
    reason = "shared helpers are used across integration test binaries"
)]

//! Shared helpers for the JSONL backend test suites.

use north_conversations::StorageConfig;
use north_conversations::storage::jsonl::JsonlStore;
use north_conversations::{
    AppendMessages, ContentRevision, ConversationId, ConversationName, ConversationStore, ItemId,
    NewMessage, OperationId, PageLimit, SegmentId, Wait,
};
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;

pub type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A generous wait for lock acquisition in tests.
pub fn wait() -> Wait {
    Wait::new(Duration::from_secs(30))
}

/// A valid conversation name.
pub fn name(value: &str) -> Check<ConversationName> {
    Ok(ConversationName::new(value)?)
}

/// Opens a store at an explicit plugin directory with default config.
pub fn store_at(path: &Path) -> Check<JsonlStore> {
    Ok(JsonlStore::open(path, StorageConfig::default())?)
}

/// A temporary store and its directory.
pub fn temp_store() -> Check<(TempDir, JsonlStore)> {
    let dir = tempfile::tempdir()?;
    let plugin = dir.path().join("plugin");
    let store = store_at(&plugin)?;
    Ok((dir, store))
}

/// A new user message input with a fresh identity.
pub fn user(text: &str) -> NewMessage {
    NewMessage {
        evidence: north_conversations::MessageEvidence::default(),
        id: ItemId::generate(),
        message: norte_core::Message::user(text),
        provenance: north_conversations::MessageProvenance::User,
    }
}

/// A page limit for tests.
pub fn page(limit: usize) -> Check<PageLimit> {
    Ok(PageLimit::new(limit)?)
}

/// Creates a conversation with one user message; returns its ids.
pub fn create_one(
    store: &JsonlStore,
    title: &str,
) -> Check<(ConversationId, SegmentId, ItemId, OperationId)> {
    let id = ConversationId::generate();
    let operation = OperationId::generate();
    let first = user(&format!("hello from {title}"));
    let item = first.id;
    store.create(
        north_conversations::CreateConversation {
            id,
            operation_id: operation,
            name: name(title)?,
            messages: vec![first],
        },
        &wait(),
    )?;
    Ok((id, SegmentId::root(id), item, operation))
}

/// Appends one user message; returns the receipt and message identity.
pub fn append_one(
    store: &JsonlStore,
    writer: &mut north_conversations::storage::jsonl::JsonlWriter,
    expected: ContentRevision,
    text: &str,
) -> Check<(north_conversations::CommitReceipt, ItemId, OperationId)> {
    let message = user(text);
    let item = message.id;
    let operation = OperationId::generate();
    let receipt = store.append(
        writer,
        AppendMessages {
            operation_id: operation,
            expected,
            messages: vec![message],
        },
        &wait(),
    )?;
    Ok((receipt, item, operation))
}

/// Reads every message of one segment through snapshots and pages.
pub fn read_all(
    store: &JsonlStore,
    conversation: ConversationId,
    segment: SegmentId,
) -> Check<Vec<north_conversations::MessageEntry>> {
    let snapshot = store
        .snapshot(conversation, segment, &wait())?
        .ok_or("missing snapshot")?;
    let mut all = Vec::new();
    let mut after = None;
    loop {
        let page = store.read(
            north_conversations::ReadRequest {
                snapshot: snapshot.clone(),
                after,
                limit: page(2)?,
            },
            &wait(),
        )?;
        let done = page.next.is_none();
        after = page.next;
        all.extend(page.entries);
        if done {
            break;
        }
    }
    Ok(all)
}
