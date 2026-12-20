//! Fork and revert lifecycle across deletion.
#![cfg(feature = "jsonl")]

#[path = "common/mod.rs"]
mod common;

use common::{Check, create_one, name, page, temp_store, wait};
use north_conversations::{
    ConversationId, ConversationStore, ItemId, MessageRef, OperationId, SegmentId,
};

fn ref_to(conversation: ConversationId, segment: SegmentId, item: ItemId) -> MessageRef {
    MessageRef {
        conversation_id: conversation,
        segment_id: segment,
        item_id: item,
    }
}

#[test]
fn fork_survives_deletion_of_its_source_conversation() -> Check {
    let (_dir, store) = temp_store()?;
    let (source, segment, item, _op) = create_one(&store, "source")?;
    let destination = ConversationId::generate();
    store.fork(
        north_conversations::ForkConversation {
            operation_id: OperationId::generate(),
            source: ref_to(source, segment, item),
            boundary: north_conversations::MessageBoundary::Through,
            destination,
            name: name("independent")?,
        },
        &wait(),
    )?;
    let deleter = store
        .acquire_writer(source, &wait())?
        .expect("source writer");
    store.delete(deleter, &wait())?;
    assert_eq!(store.get(source, &wait())?, None);
    let head = store.head(destination, &wait())?.expect("fork head");
    let page = store.read(
        north_conversations::ReadRequest {
            snapshot: head,
            after: None,
            limit: page(10)?,
        },
        &wait(),
    )?;
    assert_eq!(page.entries.len(), 1);
    assert_eq!(page.entries[0].message.text(), "hello from source");
    Ok(())
}
