//! Exact native persistence and reconstruction fidelity witnesses (`H01`..`H06`).

use norte_core::{
    CacheClass, CallId, Citation, CitationSource, ContinuityScope, ContinuityToken, FinishReason,
    GenerationId, MediaKind, MediaMetadata, MediaPart, MediaSource, Message, MessageOrigin,
    MessageStatus, MimeType, ModelId, ModelRef, Part, ProviderId, ProviderTool,
    ProviderToolCallPart, ProviderToolResultPart, ReasoningPart, ReasoningVisibility, Role,
    TextPart, ToolCallPart, ToolResultPart, Usage, WireFamily,
};
use north_conversations::{
    AppendMessages, ContentRevision, ConversationId, ConversationName, ConversationStore,
    CreateConversation, ItemId, MessageEvidence, MessageProvenance, NewMessage, OperationId,
    PageLimit, ReadRequest, SegmentId, ToolDisclosures, TransitionConversation, Wait,
};
use north_conversations_jsonl::storage::jsonl::JsonlStore;
use north_conversations_jsonl::{StorageBackend, StorageConfig};
use north_extension_api::ExtensionId;
use north_inference_api::ContinuityProof;
use std::num::{NonZeroU64, NonZeroUsize};
use std::time::Duration;

type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn cfg() -> R<StorageConfig> {
    Ok(StorageConfig {
        backend: StorageBackend::Jsonl,
        max_record_bytes: NonZeroUsize::new(4 * 1024 * 1024).ok_or("record bound")?,
        max_transaction_bytes: NonZeroUsize::new(8 * 1024 * 1024).ok_or("tx bound")?,
        max_segment_records: NonZeroU64::new(1024).ok_or("segment bound")?,
    })
}

fn token(tag: &[u8]) -> R<ContinuityToken> {
    Ok(ContinuityToken::new(
        WireFamily::new("openai.responses")?,
        ContinuityScope::Any,
        1,
        tag.to_vec(),
    ))
}

fn new_msg(message: Message, provenance: MessageProvenance) -> NewMessage {
    NewMessage {
        id: ItemId::generate(),
        message,
        provenance,
        evidence: MessageEvidence::default(),
    }
}

fn assistant_and_tool(call_id: CallId, model: ModelRef) -> R<(Message, Message)> {
    let provider_call_id = CallId::new();
    let mut usage = Usage::default();
    usage.input_tokens = Some(1234);
    usage.output_tokens = Some(567);
    usage.reasoning_tokens = Some(210);
    usage.cache_read_tokens = Some(900);
    usage.cache_write_tokens = Some(300);
    usage.audio_input_tokens = Some(40);
    usage.audio_output_tokens = Some(25);
    let ptool = ProviderTool {
        namespace: "openai".into(),
        name: "web_search".into(),
    };
    let assistant = Message {
        role: Role::Assistant,
        parts: vec![
            Part::Reasoning(ReasoningPart {
                visibility: ReasoningVisibility::Summary,
                text: "step 1\nstep 2".into(),
                continuity: Some(token(b"rs-1")?),
            }),
            Part::Text(TextPart {
                text: "calling tool".into(),
                citations: vec![Citation {
                    source: CitationSource::Url("https://example.invalid/spec#L12".into()),
                    title: Some("Spec".into()),
                }],
                continuity: Some(token(b"txt-1")?),
            }),
            Part::ToolCall(ToolCallPart {
                call_id,
                name: "read_file".parse()?,
                arguments: serde_json::from_str(r#"{"path":"src/lib.rs","lines":[1,10]}"#)?,
                continuity: Some(token(b"tc-1")?),
            }),
            Part::ProviderToolCall(ProviderToolCallPart {
                call_id: provider_call_id,
                tool: ptool.clone(),
                input: serde_json::from_str(r#"{"q":"prefix caching"}"#)?,
                continuity: Some(token(b"ptc-tok")?),
            }),
            Part::ProviderToolResult(ProviderToolResultPart {
                call_id: provider_call_id,
                tool: ptool,
                output: serde_json::from_str(r#"{"hits":3}"#)?,
                citations: Vec::new(),
                continuity: Some(token(b"ptr-tok")?),
            }),
        ],
        origin: Some(MessageOrigin::new(
            model,
            GenerationId::new(),
            FinishReason::ToolCalls,
            usage,
            MessageStatus::Complete,
        )),
        cache: CacheClass::Critical,
    };
    let tool = Message {
        role: Role::Tool,
        parts: vec![Part::ToolResult(ToolResultPart {
            call_id,
            parts: vec![
                Part::Text(TextPart {
                    text: "nested output".into(),
                    citations: Vec::new(),
                    continuity: Some(token(b"nested-txt")?),
                }),
                Part::Media(MediaPart {
                    kind: MediaKind::Document,
                    mime: MimeType::new("application/octet-stream")?,
                    source: MediaSource::Inline(vec![0, 1, 2, 255]),
                    metadata: MediaMetadata::default(),
                }),
            ],
            structured: None,
            is_error: false,
        })],
        origin: None,
        cache: CacheClass::Critical,
    };
    Ok((assistant, tool))
}

fn complex_messages() -> R<(Vec<NewMessage>, ItemId)> {
    let call_id = CallId::new();
    let model = ModelRef::new(
        ProviderId::new("anthropic")?,
        ModelId::new("claude-sonnet")?,
    );
    let user_msg = Message {
        role: Role::User,
        parts: vec![
            Part::Text(TextPart::new("  línea 1\r\n\t🚀 日本語\n  ")),
            Part::Media(MediaPart {
                kind: MediaKind::Image,
                mime: MimeType::new("image/png")?,
                source: MediaSource::Url("https://example.invalid/diagram.png".into()),
                metadata: MediaMetadata::default(),
            }),
        ],
        origin: None,
        cache: CacheClass::Critical,
    };
    let (assistant_msg, tool_msg) = assistant_and_tool(call_id, model.clone())?;

    // H03: interrupted partial assistant + ephemeral trailing note.
    let interrupted = Message {
        role: Role::Assistant,
        parts: vec![Part::Text(TextPart::new("partial stream output..."))],
        origin: Some(MessageOrigin::new(
            model,
            GenerationId::new(),
            FinishReason::Cancelled,
            Usage::default(),
            MessageStatus::Interrupted,
        )),
        cache: CacheClass::Critical,
    };
    let ephemeral = Message {
        role: Role::User,
        parts: vec![Part::Text(TextPart::new("ephemeral scratchpad"))],
        origin: None,
        cache: CacheClass::Ephemeral,
    };

    let first_id = ItemId::generate();
    let proof = serde_json::from_slice::<ContinuityProof>(&serde_json::to_vec(&[7_u8; 32])?)?;
    let mut first = new_msg(user_msg, MessageProvenance::User);
    first.id = first_id;
    let mut second = new_msg(assistant_msg, MessageProvenance::Model);
    second.evidence = MessageEvidence {
        continuity: Some(proof),
        disclosures: ToolDisclosures::default(),
    };
    let entries = vec![
        first,
        second,
        new_msg(
            tool_msg,
            MessageProvenance::Extension {
                extension: ExtensionId::new("north.agent-loop")?,
                visibility: north_conversations::ExtensionVisibility::Internal,
            },
        ),
        new_msg(interrupted, MessageProvenance::Model),
        new_msg(ephemeral, MessageProvenance::User),
    ];
    Ok((entries, first_id))
}

#[test]
fn h01_h02_h03_h04_h05_exact_native_roundtrip_and_closed_cache_reopen() -> R {
    let dir = tempfile::tempdir()?;
    let wait = Wait::new(Duration::from_secs(5));
    let conv = ConversationId::generate();
    let (entries, first_id) = complex_messages()?;
    let expected_msgs: Vec<Message> = entries.iter().map(|e| e.message.clone()).collect();
    let expected_provs: Vec<MessageProvenance> =
        entries.iter().map(|e| e.provenance.clone()).collect();
    let expected_ev: Vec<MessageEvidence> = entries.iter().map(|e| e.evidence.clone()).collect();

    let store = JsonlStore::open(dir.path(), cfg()?)?;
    store.create(
        CreateConversation {
            id: conv,
            operation_id: OperationId::generate(),
            name: ConversationName::new("fidelity")?,
            messages: entries,
        },
        &wait,
    )?;

    // Reopen fresh store (cold cache) and verify exact byte-for-byte structural fidelity.
    drop(store);
    let reopened = JsonlStore::open(dir.path(), cfg()?)?;
    let head = reopened.head(conv, &wait)?.ok_or("missing head")?;
    assert!(head.record_count >= 5);
    let page = reopened.read(
        ReadRequest {
            snapshot: head.clone(),
            after: None,
            limit: PageLimit::new(32)?,
        },
        &wait,
    )?;
    assert_eq!(page.entries.len(), expected_msgs.len());
    for (idx, entry) in page.entries.iter().enumerate() {
        assert_eq!(Some(&entry.message), expected_msgs.get(idx));
        assert_eq!(Some(&entry.provenance), expected_provs.get(idx));
        assert_eq!(Some(&entry.evidence), expected_ev.get(idx));
    }

    let mut writer = reopened.acquire_writer(conv, &wait)?.ok_or("writer")?;
    let comp_ext = ExtensionId::new("north.compaction")?;
    reopened.transition(
        &mut writer,
        TransitionConversation {
            operation_id: OperationId::generate(),
            expected: head.version.content_revision,
            successor: SegmentId::generate(),
            messages: vec![new_msg(
                Message::user("compacted summary"),
                MessageProvenance::Extension {
                    extension: comp_ext,
                    visibility: north_conversations::ExtensionVisibility::Internal,
                },
            )],
        },
        &wait,
    )?;
    reopened.append(
        &mut writer,
        AppendMessages {
            operation_id: OperationId::generate(),
            expected: ContentRevision::new(2),
            messages: vec![new_msg(
                Message::user("post-transition"),
                MessageProvenance::User,
            )],
        },
        &wait,
    )?;
    reopened.release_writer(writer)?;

    assert_eq!(
        reopened
            .find_item(conv, first_id, &wait)?
            .ok_or("warm")?
            .message,
        expected_msgs[0]
    );
    drop(reopened);

    let cold = JsonlStore::open(dir.path(), cfg()?)?;
    assert_eq!(
        cold.find_item(conv, first_id, &wait)?
            .ok_or("cold")?
            .message,
        expected_msgs[0]
    );
    let writer = cold.acquire_writer(conv, &wait)?.ok_or("writer")?;
    cold.delete(writer, &wait)?;
    assert!(cold.head(conv, &wait)?.is_none() && cold.find_item(conv, first_id, &wait)?.is_none());
    Ok(())
}
