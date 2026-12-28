//! C6-R01 integrity checks for provenance across append, transition, and tampering.

#[path = "common/mod.rs"]
mod common;

use common::{Check, name, store_at, temp_store, wait};
use norte_core::Message;
use north_conversations::{
    AppendMessages, ContentRevision, ConversationId, ConversationStore, CorruptionReason,
    CreateConversation, ItemId, MessageEvidence, MessageProvenance, NewMessage, OperationId,
    SegmentId, StoreError, TransitionConversation,
};
use north_extension_api::ExtensionId;

fn msg(id: ItemId, text: &str, provenance: MessageProvenance) -> NewMessage {
    NewMessage {
        id,
        message: Message::user(text),
        provenance,
        evidence: MessageEvidence::default(),
    }
}

#[test]
fn append_and_transition_detect_provenance_only_conflicts() -> Check {
    let (_dir, store) = temp_store()?;
    let conv = ConversationId::generate();
    let other = ExtensionId::new("example.other")?;
    store.create(
        CreateConversation {
            id: conv,
            operation_id: OperationId::generate(),
            name: name("integrity")?,
            messages: Vec::new(),
        },
        &wait(),
    )?;
    let mut writer = store.acquire_writer(conv, &wait())?.ok_or("writer")?;

    let append_op = OperationId::generate();
    let append_id = ItemId::generate();
    let append_req = AppendMessages {
        operation_id: append_op,
        expected: ContentRevision::new(1),
        messages: vec![msg(append_id, "same", MessageProvenance::User)],
    };
    let append_receipt = store.append(&mut writer, append_req.clone(), &wait())?;
    assert_eq!(
        store.append(&mut writer, append_req, &wait())?,
        append_receipt
    );
    let append_conflict = store.append(
        &mut writer,
        AppendMessages {
            operation_id: append_op,
            expected: ContentRevision::new(1),
            messages: vec![msg(
                append_id,
                "same",
                MessageProvenance::Extension {
                    extension: other.clone(),
                    visibility: north_conversations::ExtensionVisibility::Internal,
                },
            )],
        },
        &wait(),
    );
    assert!(matches!(
        append_conflict,
        Err(StoreError::OperationConflict { operation }) if operation == append_op
    ));

    let transition_op = OperationId::generate();
    let transition_id = ItemId::generate();
    let successor = SegmentId::generate();
    let transition_req = TransitionConversation {
        operation_id: transition_op,
        expected: ContentRevision::new(2),
        successor,
        messages: vec![msg(transition_id, "seed", MessageProvenance::User)],
    };
    let transition_receipt = store.transition(&mut writer, transition_req.clone(), &wait())?;
    assert_eq!(
        store.transition(&mut writer, transition_req, &wait())?,
        transition_receipt
    );
    let transition_conflict = store.transition(
        &mut writer,
        TransitionConversation {
            operation_id: transition_op,
            expected: ContentRevision::new(2),
            successor,
            messages: vec![msg(
                transition_id,
                "seed",
                MessageProvenance::Extension {
                    extension: other,
                    visibility: north_conversations::ExtensionVisibility::Internal,
                },
            )],
        },
        &wait(),
    );
    assert!(matches!(
        transition_conflict,
        Err(StoreError::OperationConflict { operation }) if operation == transition_op
    ));
    Ok(())
}

#[test]
fn valid_provenance_tampering_fails_digest_verification() -> Check {
    let (dir, store) = temp_store()?;
    let conv = ConversationId::generate();
    store.create(
        CreateConversation {
            id: conv,
            operation_id: OperationId::generate(),
            name: name("tamper")?,
            messages: vec![msg(ItemId::generate(), "hello", MessageProvenance::User)],
        },
        &wait(),
    )?;
    drop(store);
    let path = dir
        .path()
        .join("plugin/data")
        .join(conv.to_string())
        .join(format!("{conv}.jsonl"));
    let original = std::fs::read_to_string(&path)?;
    let tampered = original.replacen(
        r#""provenance":{"kind":"user"}"#,
        r#""provenance":{"kind":"model"}"#,
        1,
    );
    assert_ne!(original, tampered);
    std::fs::write(&path, tampered)?;
    let reopened = store_at(&dir.path().join("plugin"))?;
    let error = reopened.get(conv, &wait()).expect_err("digest mismatch");
    assert!(matches!(
        error,
        StoreError::Corrupt(issue) if issue.reason == CorruptionReason::DigestMismatch
    ));
    Ok(())
}
