//! Mandatory application provenance across persistence, integrity, and errors.

#[path = "common/mod.rs"]
mod common;

use common::{Check, name, read_all, store_at, temp_store, wait};
use norte_core::{Message, Role};
use north_conversations::{
    AppendMessages, ContentRevision, ConversationId, ConversationStore, CreateConversation,
    ForkConversation, ItemId, MessageBoundary, MessageEvidence, MessageProvenance, MessageRef,
    NewMessage, OperationId, PageLimit, ReadRequest, RevertConversation, SegmentId, StoreError,
    TransitionConversation,
};
use north_extension_api::ExtensionId;

fn item(message: Message, provenance: MessageProvenance) -> NewMessage {
    NewMessage {
        id: ItemId::generate(),
        message,
        provenance,
        evidence: MessageEvidence::default(),
    }
}

#[test]
fn role_independence_reopen_pagination_fork_revert_and_transition() -> Check {
    let (dir, store) = temp_store()?;
    let ext = ExtensionId::new("example.notifier")?;
    let conv = ConversationId::generate();
    let first = item(Message::user("human"), MessageProvenance::User);
    let second = item(
        Message::user("external input"),
        MessageProvenance::Extension {
            extension: ext.clone(),
            visibility: north_conversations::ExtensionVisibility::Internal,
        },
    );
    let third = item(Message::assistant("reply"), MessageProvenance::Model);
    let (first_id, second_id, third_id) = (first.id, second.id, third.id);

    store.create(
        CreateConversation {
            id: conv,
            operation_id: OperationId::generate(),
            name: name("prov")?,
            messages: vec![first, second],
        },
        &wait(),
    )?;
    let mut writer = store.acquire_writer(conv, &wait())?.ok_or("writer")?;
    store.append(
        &mut writer,
        AppendMessages {
            operation_id: OperationId::generate(),
            expected: ContentRevision::new(1),
            messages: vec![third],
        },
        &wait(),
    )?;
    store.release_writer(writer)?;
    drop(store);

    let reopened = store_at(&dir.path().join("plugin"))?;
    let root = SegmentId::root(conv);
    let snap = reopened.head(conv, &wait())?.ok_or("head")?;
    let p1 = reopened.read(
        ReadRequest {
            snapshot: snap.clone(),
            after: None,
            limit: PageLimit::new(2)?,
        },
        &wait(),
    )?;
    let p2 = reopened.read(
        ReadRequest {
            snapshot: snap,
            after: p1.next,
            limit: PageLimit::new(2)?,
        },
        &wait(),
    )?;
    assert_eq!(p1.entries.len(), 2);
    assert_eq!(p2.entries.len(), 1);
    let (e0, e1, e2) = (
        p1.entries.first().ok_or("e0")?,
        p1.entries.get(1).ok_or("e1")?,
        p2.entries.first().ok_or("e2")?,
    );
    assert_eq!(e0.reference.item_id, first_id);
    assert_eq!(e0.provenance, MessageProvenance::User);
    assert_eq!(e1.reference.item_id, second_id);
    assert_eq!(e1.message.role, Role::User);
    assert_eq!(
        e1.provenance,
        MessageProvenance::Extension {
            extension: ext.clone(),
            visibility: north_conversations::ExtensionVisibility::Internal
        }
    );
    assert_eq!(e2.reference.item_id, third_id);
    assert_eq!(e2.provenance, MessageProvenance::Model);
    verify_fork_transition_revert(&reopened, conv, root, second_id, ext)
}

fn verify_fork_transition_revert(
    reopened: &north_conversations_jsonl::storage::jsonl::JsonlStore,
    conv: ConversationId,
    root: SegmentId,
    second_id: ItemId,
    ext: ExtensionId,
) -> Check {
    // Fork preserves provenance of copied entries.
    let fork_id = ConversationId::generate();
    assert!(
        reopened
            .fork(
                ForkConversation {
                    operation_id: OperationId::generate(),
                    source: MessageRef {
                        conversation_id: conv,
                        segment_id: root,
                        item_id: second_id,
                    },
                    boundary: MessageBoundary::Through,
                    destination: fork_id,
                    name: name("fork")?,
                },
                &wait()
            )?
            .is_some()
    );
    let forked = read_all(reopened, fork_id, SegmentId::root(fork_id))?;
    assert_eq!(
        forked.first().ok_or("fork 0")?.provenance,
        MessageProvenance::User
    );
    assert_eq!(
        forked.get(1).ok_or("fork 1")?.provenance,
        MessageProvenance::Extension {
            extension: ext.clone(),
            visibility: north_conversations::ExtensionVisibility::Internal
        }
    );

    // Transition keeps explicit provenance on new successor messages.
    let mut writer = reopened.acquire_writer(conv, &wait())?.ok_or("writer")?;
    let transitioned = SegmentId::generate();
    reopened.transition(
        &mut writer,
        TransitionConversation {
            operation_id: OperationId::generate(),
            expected: ContentRevision::new(2),
            successor: transitioned,
            messages: vec![item(
                Message::user("seeded"),
                MessageProvenance::Extension {
                    extension: ext.clone(),
                    visibility: north_conversations::ExtensionVisibility::Internal,
                },
            )],
        },
        &wait(),
    )?;
    let seeded = read_all(reopened, conv, transitioned)?;
    assert_eq!(
        seeded.first().ok_or("seed 0")?.provenance,
        MessageProvenance::Extension {
            extension: ext.clone(),
            visibility: north_conversations::ExtensionVisibility::Internal
        }
    );

    // Revert preserves provenance of retained historical messages.
    let reverted = SegmentId::generate();
    assert!(
        reopened
            .revert(
                &mut writer,
                RevertConversation {
                    operation_id: OperationId::generate(),
                    expected: ContentRevision::new(3),
                    source: MessageRef {
                        conversation_id: conv,
                        segment_id: root,
                        item_id: second_id,
                    },
                    boundary: MessageBoundary::Through,
                    successor: reverted,
                },
                &wait()
            )?
            .is_some()
    );
    let rev = read_all(reopened, conv, reverted)?;
    assert_eq!(
        rev.first().ok_or("rev 0")?.provenance,
        MessageProvenance::User
    );
    assert_eq!(
        rev.get(1).ok_or("rev 1")?.provenance,
        MessageProvenance::Extension {
            extension: ext,
            visibility: north_conversations::ExtensionVisibility::Internal
        }
    );
    Ok(())
}

#[test]
fn idempotent_and_conflicting_retries_cover_provenance() -> Check {
    let (_dir, store) = temp_store()?;
    let conv = ConversationId::generate();
    let op = OperationId::generate();
    let id = ItemId::generate();
    let msg = Message::user("same text");
    let first = NewMessage {
        id,
        message: msg.clone(),
        provenance: MessageProvenance::User,
        evidence: MessageEvidence::default(),
    };
    let receipt = store.create(
        CreateConversation {
            id: conv,
            operation_id: op,
            name: name("idem")?,
            messages: vec![first.clone()],
        },
        &wait(),
    )?;
    let retry = store.create(
        CreateConversation {
            id: conv,
            operation_id: op,
            name: name("idem")?,
            messages: vec![first],
        },
        &wait(),
    )?;
    assert_eq!(receipt, retry);
    let conflict = store.create(
        CreateConversation {
            id: conv,
            operation_id: op,
            name: name("idem")?,
            messages: vec![NewMessage {
                id,
                message: msg,
                provenance: MessageProvenance::Extension {
                    extension: ExtensionId::new("example.other")?,
                    visibility: north_conversations::ExtensionVisibility::Internal,
                },
                evidence: MessageEvidence::default(),
            }],
        },
        &wait(),
    );
    assert!(matches!(
        conflict,
        Err(StoreError::OperationConflict { operation }) if operation == op
    ));
    Ok(())
}

#[test]
fn malformed_and_missing_persisted_provenance_fail_explicitly() -> Check {
    let cases = [
        (
            r#""provenance":{"kind":"user"}"#,
            r#""provenance":{"kind":"bogus"}"#,
        ),
        (
            r#""provenance":{"kind":"user"}"#,
            r#""provenance":{"kind":"extension","id":"INVALID!"}"#,
        ),
        (r#","provenance":{"kind":"user"}"#, ""),
        (
            r#""provenance":{"kind":"user"}"#,
            r#""provenance":{"kind":"user","extra":1}"#,
        ),
        (
            r#","provenance":{"kind":"user"}"#,
            r#","provenance":{"kind":"user"},"evidence":{"continuity":null,"disclosures":[]}"#,
        ),
    ];
    for (needle, replacement) in cases {
        let (dir, store) = temp_store()?;
        let conv = ConversationId::generate();
        store.create(
            CreateConversation {
                id: conv,
                operation_id: OperationId::generate(),
                name: name("bad-prov")?,
                messages: vec![item(Message::user("hello"), MessageProvenance::User)],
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
        let mutated = original.replacen(needle, replacement, 1);
        assert_ne!(original, mutated, "mutation did not apply: {needle}");
        std::fs::write(&path, mutated)?;
        let reopened = store_at(&dir.path().join("plugin"))?;
        let error = reopened.get(conv, &wait()).expect_err("must fail");
        assert!(matches!(error, StoreError::Corrupt(_)), "{error:?}");
    }
    Ok(())
}
