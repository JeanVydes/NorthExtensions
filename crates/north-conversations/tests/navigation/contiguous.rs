//! Byte-budgeted pagination keeps every page a contiguous prefix.
#![cfg(feature = "jsonl")]

use super::common::{Check, name, page, wait};
use north_conversations::storage::jsonl::JsonlStore;
use north_conversations::{
    AppendMessages, ContentRevision, ConversationId, ConversationStore, ItemId, NewMessage,
    OperationId, ReadRequest,
};
use north_conversations::{StorageBackend, StorageConfig};
use std::num::{NonZeroU64, NonZeroUsize};

#[test]
fn page_budget_keeps_a_contiguous_prefix_across_pages() -> Check {
    let dir = tempfile::tempdir()?;
    let budget = 1024 * 1024;
    let store = JsonlStore::open(
        &dir.path().join("plugin"),
        StorageConfig {
            backend: StorageBackend::Jsonl,
            max_record_bytes: NonZeroUsize::new(budget).ok_or("record bound")?,
            max_transaction_bytes: NonZeroUsize::new(budget).ok_or("transaction bound")?,
            max_segment_records: NonZeroU64::new(1_000_000).ok_or("segment bound")?,
        },
    )?;
    // Sizes chosen so that first fits, second exceeds the remaining page
    // budget, and third would fit next to first: a non-contiguous bug
    // would return first and third in one page.
    let conversation = ConversationId::generate();
    store.create(
        north_conversations::CreateConversation {
            id: conversation,
            operation_id: OperationId::generate(),
            name: name("contiguous")?,
            messages: Vec::new(),
        },
        &wait(),
    )?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let texts = [
        format!("{}ONE", "a".repeat(400_000)),
        format!("{}TWO", "b".repeat(700_000)),
        format!("{}THREE", "c".repeat(400_000)),
    ];
    for (index, text) in texts.iter().enumerate() {
        store.append(
            &mut writer,
            AppendMessages {
                operation_id: OperationId::generate(),
                expected: ContentRevision::new(u64::try_from(index)? + 1),
                messages: vec![NewMessage {
                    evidence: north_conversations::MessageEvidence::default(),
                    id: ItemId::generate(),
                    message: norte_core::Message::user(text),
                    provenance: north_conversations::MessageProvenance::User,
                }],
            },
            &wait(),
        )?;
    }
    let snapshot = store.head(conversation, &wait())?.expect("head");
    let mut collected: Vec<String> = Vec::new();
    let mut after = None;
    let mut pages = 0_usize;
    loop {
        let page = store.read(
            ReadRequest {
                snapshot: snapshot.clone(),
                after,
                limit: page(10)?,
            },
            &wait(),
        )?;
        pages = pages.saturating_add(1);
        let done = page.next.is_none();
        after = page.next;
        collected.extend(page.entries.iter().map(|entry| entry.message.text()));
        if done {
            break;
        }
    }
    assert_eq!(collected, texts.to_vec());
    assert_eq!(
        pages, 3,
        "each page must end at the first message that does not fit"
    );
    Ok(())
}
