//! Full-fidelity persistence: native messages survive a reopen unchanged.

#[path = "common/mod.rs"]
mod common;
#[path = "persistence/rich.rs"]
mod rich;

use common::{
    Check, append_one, create_one, name, page, read_all, store_at, temp_store, user, wait,
};
use norte_core::{CallId, Message, Part, ToolCallPart, ToolName};
use north_conversations::{
    AppendMessages, ContentRevision, ConversationStore, ItemId, MessageEvidence, MessageProvenance,
    NewMessage, OperationId, SegmentId,
};
use rich::rich_message;

#[test]
fn rich_message_round_trips_through_reopen() -> Check {
    let (dir, store) = temp_store()?;
    let conversation = north_conversations::ConversationId::generate();
    let rich = rich_message()?;
    let rich_input = NewMessage {
        evidence: MessageEvidence::default(),
        id: ItemId::generate(),
        message: rich.clone(),
        provenance: MessageProvenance::Model,
    };
    let rich_item = rich_input.id;
    store.create(
        north_conversations::CreateConversation {
            id: conversation,
            operation_id: OperationId::generate(),
            name: name("rich")?,
            messages: vec![user("before"), rich_input, user("after")],
        },
        &wait(),
    )?;
    drop(store);

    let reopened = store_at(&dir.path().join("plugin"))?;
    let entries = read_all(&reopened, conversation, SegmentId::root(conversation))?;
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[1].reference.item_id, rich_item);
    assert_eq!(entries[1].message, rich);
    assert_eq!(entries[0].provenance, MessageProvenance::User);
    assert_eq!(entries[1].provenance, MessageProvenance::Model);
    // Slash-bearing provider and model survive as independent identities.
    let origin = entries[1]
        .message
        .origin
        .as_ref()
        .expect("origin preserved");
    assert_eq!(origin.model.provider.as_str(), "provider/with-slash");
    assert_eq!(origin.model.model.as_str(), "org/model/part_1/part_2");
    Ok(())
}

#[test]
fn multiple_commits_keep_revisions_sequences_and_order() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, segment, _first, _op) = create_one(&store, "multi")?;
    let info = store.get(conversation, &wait())?.expect("info");
    assert_eq!(
        (
            info.version.revision.get(),
            info.version.content_revision.get()
        ),
        (1, 1)
    );
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let (receipt, _, _) = append_one(&store, &mut writer, ContentRevision::new(1), "two")?;
    assert_eq!(
        (receipt.revision.get(), receipt.content_revision.get()),
        (2, 2)
    );
    let (receipt, _, _) = append_one(&store, &mut writer, ContentRevision::new(2), "three")?;
    assert_eq!(receipt.revision.get(), 3);
    store.release_writer(writer)?;
    drop(store);
    let reopened = store_at(&dir.path().join("plugin"))?;
    let info = reopened.get(conversation, &wait())?.expect("info");
    assert_eq!(
        (
            info.version.revision.get(),
            info.version.content_revision.get()
        ),
        (3, 3)
    );
    let entries = read_all(&reopened, conversation, segment)?;
    let texts: Vec<String> = entries.iter().map(|e| e.message.text()).collect();
    assert_eq!(texts.len(), 3);
    assert_eq!(entries[0].sequence.get(), 1);
    assert_eq!(entries[1].sequence.get(), 3);
    assert_eq!(entries[2].sequence.get(), 5);
    Ok(())
}

#[test]
fn empty_create_has_no_messages_but_valid_head() -> Check {
    let (_dir, store) = temp_store()?;
    let conversation = north_conversations::ConversationId::generate();
    store.create(
        north_conversations::CreateConversation {
            id: conversation,
            operation_id: OperationId::generate(),
            name: name("empty")?,
            messages: Vec::new(),
        },
        &wait(),
    )?;
    let head = store.head(conversation, &wait())?.expect("head");
    let page = store.read(
        north_conversations::ReadRequest {
            snapshot: head,
            after: None,
            limit: page(10)?,
        },
        &wait(),
    )?;
    assert!(matches!(page.entries.as_slice(), []));
    Ok(())
}

#[test]
fn pending_tool_calls_survive_and_accept_consumer_error_results() -> Check {
    let (dir, store) = temp_store()?;
    let conversation = north_conversations::ConversationId::generate();
    let first_call = CallId::new();
    let second_call = CallId::new();
    let pending = Message::new(
        norte_core::Role::Assistant,
        vec![
            Part::ToolCall(ToolCallPart {
                call_id: first_call,
                name: ToolName::new("read")?,
                arguments: serde_json::from_str(r#"{"path":"x"}"#)?,
                continuity: None,
            }),
            Part::ToolCall(ToolCallPart {
                call_id: second_call,
                name: ToolName::new("multiply")?,
                arguments: serde_json::from_str(r#"{"path":"x"}"#)?,
                continuity: None,
            }),
        ],
    );
    store.create(
        north_conversations::CreateConversation {
            id: conversation,
            operation_id: OperationId::generate(),
            name: name("pending")?,
            messages: vec![
                user("do things"),
                NewMessage {
                    evidence: MessageEvidence::default(),
                    id: ItemId::generate(),
                    message: pending.clone(),
                    provenance: MessageProvenance::Model,
                },
            ],
        },
        &wait(),
    )?;
    drop(store);

    let reopened = store_at(&dir.path().join("plugin"))?;
    let segment = SegmentId::root(conversation);
    let entries = read_all(&reopened, conversation, segment)?;
    assert_eq!(entries[1].message, pending);
    assert!(matches!(entries[1].message.tool_results().as_slice(), []));

    let mut writer = reopened
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let results = Message::tool(vec![
        norte_core::ToolResultPart::error(first_call, "interrupted before execution"),
        norte_core::ToolResultPart::error(second_call, "interrupted before execution"),
    ]);
    store_append_tool_results(&reopened, &mut writer, results)?;
    let entries = read_all(&reopened, conversation, segment)?;
    assert_eq!(entries.len(), 3);
    let results = entries[2].message.tool_results();
    assert_eq!(
        (results[0].call_id, results[1].call_id),
        (first_call, second_call)
    );
    assert!(results.len() == 2 && results.iter().all(|r| r.is_error));
    Ok(())
}

fn store_append_tool_results(
    store: &north_conversations_jsonl::storage::jsonl::JsonlStore,
    writer: &mut north_conversations_jsonl::storage::jsonl::JsonlWriter,
    message: Message,
) -> Check {
    let provenance = MessageProvenance::Extension {
        extension: "north.agent-loop".parse()?,
        visibility: north_conversations::ExtensionVisibility::Internal,
    };
    let (id, operation_id) = (ItemId::generate(), OperationId::generate());
    let messages = vec![NewMessage {
        evidence: MessageEvidence::default(),
        id,
        message,
        provenance,
    }];
    let req = AppendMessages {
        operation_id,
        expected: ContentRevision::new(1),
        messages,
    };
    store.append(writer, req, &wait())?;
    Ok(())
}
