//! Full-fidelity persistence: native messages survive a reopen unchanged.
#![cfg(feature = "jsonl")]

#[path = "common/mod.rs"]
mod common;

use common::{
    Check, append_one, create_one, name, page, read_all, store_at, temp_store, user, wait,
};
use norte_core::{
    CacheClass, CallId, Citation, CitationSource, ContinuityScope, ContinuityToken, ExtensionPart,
    FinishReason, GenerationId, MediaKind, MediaPart, MediaSource, Message, MessageOrigin,
    MessageStatus, ModelId, ModelRef, Part, ProviderId, ProviderTool, ProviderToolCallPart,
    ProviderToolResultPart, ReasoningPart, ReasoningVisibility, RefusalPart, TextPart,
    ToolCallPart, ToolName, Usage, WireFamily,
};
use north_conversations::{
    AppendMessages, ContentRevision, ConversationStore, ItemId, NewMessage, OperationId, SegmentId,
};

fn usage() -> Usage {
    let mut usage = Usage::default();
    usage.input_tokens = Some(11);
    usage.output_tokens = Some(7);
    usage.reasoning_tokens = Some(3);
    usage
}

fn rich_message() -> Check<Message> {
    let provider = ProviderId::new("provider/with-slash")?;
    let model = ModelId::new("org/model/part_1/part_2")?;
    let model_ref = ModelRef::new(provider.clone(), model);
    let token = ContinuityToken::new(
        WireFamily::new("openai.responses")?,
        ContinuityScope::Exact(model_ref.clone()),
        1,
        b"opaque-continuity".to_vec(),
    );
    let call_id = CallId::new();
    let mut text = TextPart::new("héllo 🌍\nsecond line");
    text.continuity = Some(token);
    text.citations = vec![Citation {
        source: CitationSource::Url("https://example.invalid/source".into()),
        title: Some("Source".into()),
    }];
    let arguments = serde_json::from_str(r#"{"left":6,"right":7}"#)?;
    let structured = serde_json::from_str(r#"{"product":42}"#)?;
    let tool_result = norte_core::ToolResultPart {
        call_id,
        parts: vec![Part::Text(TextPart::new("42"))],
        structured: Some(structured),
        is_error: false,
    };
    let origin = MessageOrigin::new(
        model_ref,
        GenerationId::new(),
        FinishReason::ToolCalls,
        usage(),
        MessageStatus::Complete,
    );
    let message = Message::new(
        norte_core::Role::Assistant,
        vec![
            Part::Text(text),
            Part::Reasoning(ReasoningPart {
                visibility: ReasoningVisibility::Summary,
                text: "reasoned".into(),
                continuity: None,
            }),
            Part::Media(MediaPart::new(
                MediaKind::Image,
                MediaSource::Inline(vec![1, 2, 3, 4]),
                "image/png".parse()?,
            )),
            Part::ToolCall(ToolCallPart {
                call_id,
                name: ToolName::new("multiply")?,
                arguments,
                continuity: None,
            }),
            Part::ProviderToolCall(ProviderToolCallPart {
                call_id: CallId::new(),
                tool: ProviderTool {
                    namespace: "vendor".into(),
                    name: "search".into(),
                },
                input: serde_json::from_str(r#"{"q":"x"}"#)?,
                continuity: None,
            }),
            Part::ProviderToolResult(ProviderToolResultPart {
                call_id: CallId::new(),
                tool: ProviderTool {
                    namespace: "vendor".into(),
                    name: "search".into(),
                },
                output: serde_json::from_str(r#""done""#)?,
                citations: Vec::new(),
                continuity: None,
            }),
            Part::Refusal(RefusalPart {
                text: "cannot".into(),
            }),
            Part::Extension(ExtensionPart {
                namespace: "vendor/block".into(),
                data: serde_json::from_str(r#"{"raw":[1,2,3]}"#)?,
            }),
        ],
    )
    .push(Part::ToolResult(tool_result))
    .with_origin(origin)
    .with_cache(CacheClass::Ephemeral);
    Ok(message)
}

#[test]
fn rich_message_round_trips_through_reopen() -> Check {
    let (dir, store) = temp_store()?;
    let conversation = north_conversations::ConversationId::generate();
    let rich = rich_message()?;
    let rich_input = NewMessage {
        evidence: north_conversations::MessageEvidence::default(),
        id: ItemId::generate(),
        message: rich.clone(),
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
    assert_eq!(info.version.revision.get(), 1);
    assert_eq!(info.version.content_revision.get(), 1);

    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let (receipt, _item, _op) = append_one(&store, &mut writer, ContentRevision::new(1), "two")?;
    assert_eq!(receipt.revision.get(), 2);
    assert_eq!(receipt.content_revision.get(), 2);
    let (receipt, _item, _op) = append_one(&store, &mut writer, ContentRevision::new(2), "three")?;
    assert_eq!(receipt.revision.get(), 3);
    store.release_writer(writer)?;
    drop(store);

    let reopened = store_at(&dir.path().join("plugin"))?;
    let info = reopened.get(conversation, &wait())?.expect("info");
    assert_eq!(info.version.revision.get(), 3);
    assert_eq!(info.version.content_revision.get(), 3);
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
                    evidence: north_conversations::MessageEvidence::default(),
                    id: ItemId::generate(),
                    message: pending.clone(),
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
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].call_id, first_call);
    assert_eq!(results[1].call_id, second_call);
    assert!(results.iter().all(|result| result.is_error));
    Ok(())
}

fn store_append_tool_results(
    store: &north_conversations::storage::jsonl::JsonlStore,
    writer: &mut north_conversations::storage::jsonl::JsonlWriter,
    message: Message,
) -> Check {
    let info_content = ContentRevision::new(1);
    store.append(
        writer,
        AppendMessages {
            operation_id: OperationId::generate(),
            expected: info_content,
            messages: vec![NewMessage {
                evidence: north_conversations::MessageEvidence::default(),
                id: ItemId::generate(),
                message,
            }],
        },
        &wait(),
    )?;
    Ok(())
}
