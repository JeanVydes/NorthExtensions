//! Published segment navigation through `segment_info`.
#![cfg(feature = "jsonl")]

#[path = "common/mod.rs"]
mod common;

use common::{Check, create_one, user, wait};
use north_conversations::{
    ContentRevision, ConversationId, ConversationStore, OperationId, SegmentId,
    TransitionConversation,
};

#[test]
fn published_chain_is_navigable_from_the_root() -> Check {
    let (_dir, store) = common::temp_store()?;
    let (conversation, seg_a, _item, _op) = create_one(&store, "navigate")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let seg_b = SegmentId::generate();
    store.transition(
        &mut writer,
        TransitionConversation {
            operation_id: OperationId::generate(),
            expected: ContentRevision::new(1),
            successor: seg_b,
            messages: vec![user("b1")],
        },
        &wait(),
    )?;
    let seg_c = SegmentId::generate();
    store.transition(
        &mut writer,
        TransitionConversation {
            operation_id: OperationId::generate(),
            expected: ContentRevision::new(2),
            successor: seg_c,
            messages: vec![user("c1")],
        },
        &wait(),
    )?;
    store.release_writer(writer)?;

    let mut visited = vec![SegmentId::root(conversation)];
    let mut current = SegmentId::root(conversation);
    loop {
        let info = store
            .segment_info(conversation, current, &wait())?
            .expect("published segment");
        assert_eq!(info.metadata.segment_id, current);
        match info.metadata.next {
            Some(next) => {
                assert_eq!(info.metadata.conversation_id, conversation);
                visited.push(next);
                current = next;
            }
            None => break,
        }
    }
    assert_eq!(visited, vec![seg_a, seg_b, seg_c]);
    let head = store.head(conversation, &wait())?.expect("head");
    assert_eq!(head.segment_id, seg_c);

    // Absent conversation and absent segment are absence, not failure.
    assert_eq!(
        store.segment_info(ConversationId::generate(), SegmentId::generate(), &wait())?,
        None
    );
    assert_eq!(
        store.segment_info(conversation, SegmentId::generate(), &wait())?,
        None
    );
    Ok(())
}
