//! Recovered fork publication after a backend reopen.
#![cfg(feature = "jsonl")]

use super::common::{Check, create_one, name, read_all, store_at, temp_store, wait};
use super::{SegmentId, ref_to};
use north_conversations::{
    ConversationId, ConversationStore, ForkConversation, MessageBoundary, OperationId,
};

#[test]
fn fork_retry_after_reopen_reconciles_without_duplicating() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, segment, first, _op) = create_one(&store, "source")?;
    let destination = ConversationId::generate();
    let request = ForkConversation {
        operation_id: OperationId::generate(),
        source: ref_to(conversation, segment, first),
        boundary: MessageBoundary::Through,
        destination,
        name: name("branch")?,
    };
    let first_receipt = store.fork(request.clone(), &wait())?.expect("first");
    drop(store);

    // A fresh backend instance reconciles the already-published creation:
    // it re-establishes durability (file, conversation directory, data
    // directory) and returns the original receipt without a second copy.
    let reopened = store_at(&dir.path().join("plugin"))?;
    let retry = reopened.fork(request, &wait())?.expect("retry");
    assert_eq!(first_receipt, retry);
    let copied = read_all(&reopened, destination, SegmentId::root(destination))?;
    assert_eq!(copied.len(), 1);
    assert_eq!(copied[0].message.text(), "hello from source");
    Ok(())
}
