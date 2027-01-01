//! End-to-end tests for session-to-conversation artifact persistence, restart
//! recovery, cross-conversation/principal isolation, and model capability checks.

#[path = "artifacts_test_stubs.rs"]
mod stubs;

use super::prepare_message_artifacts;
use crate::persistence::Storage;
use crate::{DeliveryPolicy, InputId, LoopError, SubmitRequest, WakePolicy};
use norte_core::{
    BlobId, GenerationCapabilities, MediaKind, MediaPart, MediaSource, Message, MimeType, Modality,
    ModalityLimits, Part, Reasoning, Role,
};
use north_conversations::{
    AppendMessages, ContentRevision, ConversationId, ConversationStore, ItemId, MessageEvidence,
    MessageProvenance, NewMessage, OperationId, Wait, service::adapter::StoreAdapter,
};
use north_conversations_jsonl::StorageConfig;
use north_conversations_jsonl::storage::jsonl::JsonlStore;
use north_domain::ArtifactId;
use north_inference_api::ModelSelection;
use north_operation_api::RuntimeError;
use north_selection::BindingAlias;
use raep_types::SessionId;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use stubs::{MapArtifactAccess, R, build_service, create_conv, invocation, make_binding};
use tokio::sync::Semaphore;

fn blob_req(conv: ConversationId, parts: Vec<Part>, model: Option<&str>) -> R<SubmitRequest> {
    let model_override = model
        .map(BindingAlias::new)
        .transpose()?
        .map(ModelSelection::Binding);
    Ok(SubmitRequest {
        conversation: conv,
        agent: None,
        model_override,
        reasoning_override: None,
        input: InputId::generate(),
        operation: OperationId::generate(),
        item: ItemId::generate(),
        message: Message::new(Role::User, parts),
        delivery: DeliveryPolicy::Submit,
        wake: WakePolicy::WakeIfIdle,
    })
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "end-to-end multimodal artifact lifecycle test"
)]
async fn persists_reopens_isolates_and_enforces_model_capabilities() -> R {
    let temp = tempfile::tempdir()?;
    let wait = Wait::new(Duration::from_secs(5));
    let png = b"\x89PNG\r\n\x1a\nmultimodal-img".to_vec();
    let pdf = b"%PDF-1.7\nmultimodal-pdf".to_vec();
    let png_id = BlobId::of(&png);
    let pdf_id = BlobId::of(&pdf);

    let img_limits = ModalityLimits::builder()
        .mime_type(MimeType::new("image/png")?)
        .max_bytes(1024)
        .max_count(1)
        .build()?;
    let mm_caps = GenerationCapabilities::builder()
        .input(Modality::Text)
        .input_limits(Modality::Image, img_limits)
        .input(Modality::Document)
        .output(Modality::Text)
        .reasoning(Reasoning::builder().supported(false).build()?)
        .build()?;
    let text_caps = GenerationCapabilities::builder()
        .input(Modality::Text)
        .output(Modality::Text)
        .reasoning(Reasoning::builder().supported(false).build()?)
        .build()?;
    let bindings = vec![
        make_binding("mm", mm_caps)?,
        make_binding("text-only", text_caps)?,
    ];

    let session_a = SessionId::new("sess-a")?;
    let session_b = SessionId::new("sess-b")?;
    let access = Arc::new(MapArtifactAccess {
        items: Mutex::new(BTreeMap::from([
            (
                (
                    "alice".to_owned(),
                    session_a.clone(),
                    ArtifactId::new(png_id),
                ),
                png.clone(),
            ),
            (
                (
                    "alice".to_owned(),
                    session_a.clone(),
                    ArtifactId::new(pdf_id),
                ),
                pdf.clone(),
            ),
        ])),
    });

    let raw_store = Arc::new(JsonlStore::open(temp.path(), StorageConfig::default())?);
    let store_arc: Arc<dyn ConversationStore<Writer = north_conversations::ConversationWriter>> =
        Arc::new(StoreAdapter::new(JsonlStore::open(
            temp.path(),
            StorageConfig::default(),
        )?));
    let conv_a = create_conv(&raw_store, "a")?;
    let conv_b = create_conv(&raw_store, "b")?;
    let service = build_service(
        Arc::clone(&store_arc),
        Some(Arc::clone(&access) as _),
        bindings.clone(),
    )?;

    let ordered_parts = vec![
        Part::text("before "),
        Part::Media(MediaPart::new(
            MediaKind::Image,
            MediaSource::Blob(png_id),
            MimeType::new("image/png")?,
        )),
        Part::text(" middle "),
        Part::Media(MediaPart::new(
            MediaKind::Document,
            MediaSource::Blob(pdf_id),
            MimeType::new("application/pdf")?,
        )),
    ];

    // 1. Model capability rejection: text-only model rejects image/pdf before persisting.
    let err = prepare_message_artifacts(
        &service,
        &invocation("alice", session_a.clone())?,
        &blob_req(conv_a, ordered_parts.clone(), Some("text-only"))?,
    )
    .await;
    assert!(matches!(err, Err(RuntimeError::Failed { .. })));
    assert_eq!(store_arc.list_artifacts(conv_a, &wait)?.len(), 0);

    // 2. Wrong MIME (jpeg when only png allowed) fails explicitly.
    let bad_mime = vec![Part::Media(MediaPart::new(
        MediaKind::Image,
        MediaSource::Blob(png_id),
        MimeType::new("image/jpeg")?,
    ))];
    assert!(matches!(
        prepare_message_artifacts(
            &service,
            &invocation("alice", session_a.clone())?,
            &blob_req(conv_a, bad_mime, Some("mm"))?,
        )
        .await,
        Err(RuntimeError::Failed { .. })
    ));

    // 2b. Multi-attachment failure leaves conv_a completely untouched (no partial put).
    let partial_parts = vec![
        ordered_parts[1].clone(),
        Part::Media(MediaPart::new(
            MediaKind::Document,
            MediaSource::Blob(BlobId::of(b"unauthorized-second-blob")),
            MimeType::new("application/pdf")?,
        )),
    ];
    let partial_err = prepare_message_artifacts(
        &service,
        &invocation("alice", session_a.clone())?,
        &blob_req(conv_a, partial_parts, Some("mm"))?,
    )
    .await;
    assert!(matches!(partial_err, Err(RuntimeError::Denied { .. })));
    assert_eq!(store_arc.list_artifacts(conv_a, &wait)?.len(), 0);

    // 3. Authorized session A persists PNG + PDF into conv_a/artifacts/.
    prepare_message_artifacts(
        &service,
        &invocation("alice", session_a.clone())?,
        &blob_req(conv_a, ordered_parts.clone(), Some("mm"))?,
    )
    .await?;
    assert_eq!(store_arc.list_artifacts(conv_a, &wait)?.len(), 2);

    // Commit the compact MediaSource::Blob message to JSONL.
    let mut writer = store_arc
        .acquire_writer(conv_a, &wait)?
        .ok_or("missing writer")?;
    let _ = store_arc.append(
        &mut writer,
        AppendMessages {
            operation_id: OperationId::generate(),
            expected: ContentRevision::new(1),
            messages: vec![NewMessage {
                id: ItemId::generate(),
                message: Message::new(Role::User, ordered_parts.clone()),
                provenance: MessageProvenance::User,
                evidence: MessageEvidence::default(),
            }],
        },
        &wait,
    )?;
    store_arc.release_writer(writer)?;

    // 4. Cross-principal / cross-session / cross-conversation isolation.
    let cross_conv = prepare_message_artifacts(
        &service,
        &invocation("alice", session_b.clone())?,
        &blob_req(conv_b, vec![ordered_parts[1].clone()], Some("mm"))?,
    )
    .await;
    assert!(matches!(cross_conv, Err(RuntimeError::Denied { .. })));

    let cross_principal = prepare_message_artifacts(
        &service,
        &invocation("bob", session_a)?,
        &blob_req(conv_b, vec![ordered_parts[1].clone()], Some("mm"))?,
    )
    .await;
    assert!(matches!(cross_principal, Err(RuntimeError::Denied { .. })));

    // 5. Simulate full daemon restart: reopen JsonlStore with NO ArtifactAccess.
    drop(service);
    drop(store_arc);
    drop(raw_store);
    let reopened: Arc<dyn ConversationStore<Writer = north_conversations::ConversationWriter>> =
        Arc::new(StoreAdapter::new(JsonlStore::open(
            temp.path(),
            StorageConfig::default(),
        )?));
    let restarted_service = build_service(Arc::clone(&reopened), None, bindings)?;
    prepare_message_artifacts(
        &restarted_service,
        &invocation("alice", session_b)?,
        &blob_req(conv_a, vec![ordered_parts[1].clone()], Some("mm"))?,
    )
    .await?;

    // Inference blob resolution materializes exact inline bytes in exact order.
    let sem = Arc::new(Semaphore::new(1));
    let permit = Arc::new(sem.acquire_owned().await?);
    let storage = Storage::new(Arc::clone(&reopened), permit);
    let resolved = crate::execution::artifacts::resolve_history_blobs(
        &storage,
        conv_a,
        &[Message::new(Role::User, ordered_parts)],
        &wait,
    )
    .await?
    .ok_or("expected resolved inline blobs")?;
    assert_eq!(resolved[0].parts.len(), 4);
    assert!(
        matches!(&resolved[0].parts[1], Part::Media(m) if matches!(&m.source, MediaSource::Inline(b) if b == &png))
    );
    assert!(
        matches!(&resolved[0].parts[3], Part::Media(m) if matches!(&m.source, MediaSource::Inline(b) if b == &pdf))
    );

    // Missing blob in conv_b fails explicitly instead of silently dropping media.
    let missing = crate::execution::artifacts::resolve_history_blobs(
        &storage,
        conv_b,
        &[Message::new(
            Role::User,
            vec![Part::Media(MediaPart::new(
                MediaKind::Image,
                MediaSource::Blob(png_id),
                MimeType::new("image/png")?,
            ))],
        )],
        &wait,
    )
    .await;
    assert!(matches!(missing, Err(LoopError::InvalidHistory)));
    Ok(())
}
