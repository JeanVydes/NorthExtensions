//! Integration tests for conversation-scoped durable `artifacts/` storage in `JsonlStore`.

use norte_core::{BlobId, MediaKind, MimeType};
use north_conversations::{
    ArtifactLimits, ArtifactName, ConversationId, ConversationName, ConversationStore,
    CorruptionReason, CreateConversation, InvalidInput, OperationId, PutArtifact, ResourceLimit,
    StoreError, Wait,
};
use north_conversations_jsonl::StorageConfig;
use north_conversations_jsonl::storage::jsonl::JsonlStore;
use std::time::Duration;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn wait() -> Wait {
    Wait::new(Duration::from_secs(5))
}

fn create_conv(store: &JsonlStore, name: &str) -> R<ConversationId> {
    let id = ConversationId::generate();
    let _ = store.create(
        CreateConversation {
            id,
            name: ConversationName::new(name)?,
            operation_id: OperationId::generate(),
            messages: Vec::new(),
        },
        &wait(),
    )?;
    Ok(id)
}

#[test]
fn put_get_meta_list_delete_persist_and_isolate_conversations() -> R {
    let temp = tempfile::tempdir()?;
    let store = JsonlStore::open(temp.path(), StorageConfig::default())?;
    let conv_a = create_conv(&store, "alpha")?;
    let conv_b = create_conv(&store, "beta")?;

    let png = b"\x89PNG\r\n\x1a\npayload-one".to_vec();
    let pdf = b"%PDF-1.7\ndoc-two".to_vec();
    let png_id = BlobId::of(&png);
    let pdf_id = BlobId::of(&pdf);

    let meta_a1 = store.put_artifact(
        PutArtifact {
            conversation: conv_a,
            kind: MediaKind::Image,
            mime: MimeType::new("image/png")?,
            name: Some(ArtifactName::new("shot.png")?),
            bytes: png.clone(),
        },
        &wait(),
    )?;
    assert_eq!(meta_a1.id, png_id);
    assert_eq!(meta_a1.conversation, conv_a);
    assert_eq!(meta_a1.bytes, u64::try_from(png.len())?);
    assert_eq!(
        meta_a1.name.as_ref().map(ArtifactName::as_str),
        Some("shot.png")
    );

    // Idempotent repeat put returns existing verified metadata.
    let meta_repeat = store.put_artifact(
        PutArtifact {
            conversation: conv_a,
            kind: MediaKind::Image,
            mime: MimeType::new("image/png")?,
            name: None,
            bytes: png.clone(),
        },
        &wait(),
    )?;
    assert_eq!(meta_repeat, meta_a1);

    let _ = store.put_artifact(
        PutArtifact {
            conversation: conv_a,
            kind: MediaKind::Document,
            mime: MimeType::new("application/pdf")?,
            name: None,
            bytes: pdf.clone(),
        },
        &wait(),
    )?;

    // Cross-conversation isolation.
    assert!(store.get_artifact(conv_b, png_id, &wait())?.is_none());
    assert!(store.artifact_meta(conv_b, png_id, &wait())?.is_none());
    assert_eq!(store.list_artifacts(conv_b, &wait())?.len(), 0);
    assert!(!store.delete_artifact(conv_b, png_id, &wait())?);

    // Physical layout lives under <conversation_dir>/artifacts/.
    let art_dir = temp
        .path()
        .join("data")
        .join(conv_a.to_string())
        .join("artifacts");
    assert!(art_dir.join(png_id.to_hex()).is_file());
    assert!(
        art_dir
            .join(format!("{}.meta.json", png_id.to_hex()))
            .is_file()
    );

    // Drop and reopen: artifacts persist and conversation validation succeeds.
    drop(store);
    let reopened = JsonlStore::open(temp.path(), StorageConfig::default())?;
    assert!(reopened.head(conv_a, &wait())?.is_some());
    let listed = reopened.list_artifacts(conv_a, &wait())?;
    assert_eq!(listed.len(), 2);
    let fetched = reopened
        .get_artifact(conv_a, png_id, &wait())?
        .ok_or("missing persisted png")?;
    assert_eq!(fetched.bytes, png);
    assert_eq!(fetched.meta, meta_a1);
    assert!(reopened.delete_artifact(conv_a, pdf_id, &wait())?);
    assert!(reopened.get_artifact(conv_a, pdf_id, &wait())?.is_none());
    assert!(!reopened.delete_artifact(conv_a, pdf_id, &wait())?);

    // Deleting the conversation removes its entire directory including artifacts/.
    let writer = reopened
        .acquire_writer(conv_a, &wait())?
        .ok_or("missing writer")?;
    reopened.delete(writer, &wait())?;
    assert!(!art_dir.exists());
    Ok(())
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "exercises limits, tampering, orphan healing, and unexpected entries"
)]
fn limits_empty_orphan_healing_tamper_and_unexpected_entries() -> R {
    let temp = tempfile::tempdir()?;
    let store = JsonlStore::open(temp.path(), StorageConfig::default())?.with_artifact_limits(
        ArtifactLimits {
            max_artifact_bytes: 16,
            max_artifacts_per_conversation: 2,
            max_conversation_artifact_bytes: 24,
        },
    );
    let conv = create_conv(&store, "limits")?;

    // Legacy conversation without artifacts/ directory works cleanly.
    assert_eq!(store.list_artifacts(conv, &wait())?.len(), 0);
    assert!(store.head(conv, &wait())?.is_some());

    // Empty and oversized artifacts rejected.
    assert!(matches!(
        store.put_artifact(
            PutArtifact {
                conversation: conv,
                kind: MediaKind::Image,
                mime: MimeType::new("image/png")?,
                name: None,
                bytes: Vec::new(),
            },
            &wait()
        ),
        Err(StoreError::InvalidInput(InvalidInput::EmptyArtifact))
    ));
    assert!(matches!(
        store.put_artifact(
            PutArtifact {
                conversation: conv,
                kind: MediaKind::Image,
                mime: MimeType::new("image/png")?,
                name: None,
                bytes: vec![1u8; 17],
            },
            &wait()
        ),
        Err(StoreError::LimitExceeded(ResourceLimit::ArtifactBytes))
    ));

    // Total conversation byte limit & count limit enforced.
    let one = b"123456789012".to_vec(); // 12 B
    let two = b"abcdefghijkl".to_vec(); // 12 B (total 24 B)
    let three = b"xy".to_vec(); // would exceed count (2) and bytes (24)
    let id1 = store
        .put_artifact(
            PutArtifact {
                conversation: conv,
                kind: MediaKind::Document,
                mime: MimeType::new("text/plain")?,
                name: None,
                bytes: one.clone(),
            },
            &wait(),
        )?
        .id;
    let _ = store.put_artifact(
        PutArtifact {
            conversation: conv,
            kind: MediaKind::Document,
            mime: MimeType::new("text/plain")?,
            name: None,
            bytes: two,
        },
        &wait(),
    )?;
    assert!(matches!(
        store.put_artifact(
            PutArtifact {
                conversation: conv,
                kind: MediaKind::Document,
                mime: MimeType::new("text/plain")?,
                name: None,
                bytes: three,
            },
            &wait()
        ),
        Err(StoreError::LimitExceeded(ResourceLimit::Artifacts))
    ));

    // Tampering with stored bytes triggers CorruptionReason::DigestMismatch on read.
    let art_dir = temp
        .path()
        .join("data")
        .join(conv.to_string())
        .join("artifacts");
    let data_file = art_dir.join(id1.to_hex());
    std::fs::write(&data_file, b"tampered!!!!")?;
    assert!(matches!(
        store.get_artifact(conv, id1, &wait()),
        Err(StoreError::Corrupt(issue)) if issue.reason == CorruptionReason::DigestMismatch
    ));

    // Unexpected file inside artifacts/ fails conversation validation.
    std::fs::write(&data_file, &one)?;
    let rogue = art_dir.join("rogue.txt");
    std::fs::write(&rogue, b"nope")?;
    assert!(matches!(
        store.head(conv, &wait()),
        Err(StoreError::Corrupt(issue)) if issue.reason == CorruptionReason::UnexpectedFile
    ));
    std::fs::remove_file(&rogue)?;

    // Dangling symlink for meta or payload must fail closed (never appear absent).
    #[cfg(unix)]
    {
        let dead_id = BlobId::of(b"dangling-symlink-target");
        let dead_meta = art_dir.join(format!("{}.meta.json", dead_id.to_hex()));
        std::os::unix::fs::symlink(temp.path().join("nonexistent-target"), &dead_meta)?;
        assert!(store.get_artifact(conv, dead_id, &wait()).is_err());
        assert!(store.artifact_meta(conv, dead_id, &wait()).is_err());
        assert!(store.delete_artifact(conv, dead_id, &wait()).is_err());
        std::fs::remove_file(&dead_meta)?;
    }

    // Orphan data file without .meta.json (crash before meta rename) is ignored and self-heals.
    let orphan_bytes = b"orphan!".to_vec();
    let orphan_id = BlobId::of(&orphan_bytes);
    let orphan_path = art_dir.join(orphan_id.to_hex());
    std::fs::write(&orphan_path, b"corrupt-partial")?;
    assert!(store.get_artifact(conv, orphan_id, &wait())?.is_none());
    let healed = JsonlStore::open(temp.path(), StorageConfig::default())?;
    let meta = healed.put_artifact(
        PutArtifact {
            conversation: conv,
            kind: MediaKind::Document,
            mime: MimeType::new("text/plain")?,
            name: None,
            bytes: orphan_bytes.clone(),
        },
        &wait(),
    )?;
    assert_eq!(meta.id, orphan_id);
    assert_eq!(
        healed
            .get_artifact(conv, orphan_id, &wait())?
            .map(|r| r.bytes),
        Some(orphan_bytes)
    );
    Ok(())
}

#[test]
fn fork_copies_artifacts_independently_and_survives_source_deletion() -> R {
    let temp = tempfile::tempdir()?;
    let store = JsonlStore::open(temp.path(), StorageConfig::default())?;
    let source = create_conv(&store, "source")?;
    let writer = store
        .acquire_writer(source, &wait())?
        .ok_or("missing source writer")?;
    let mut writer = writer;
    let item_id = north_conversations::ItemId::generate();
    let receipt = store.append(
        &mut writer,
        north_conversations::AppendMessages {
            operation_id: OperationId::generate(),
            expected: north_conversations::ContentRevision::new(1),
            messages: vec![north_conversations::NewMessage {
                id: item_id,
                message: norte_core::Message::user("hello with artifact"),
                provenance: north_conversations::MessageProvenance::User,
                evidence: north_conversations::MessageEvidence::default(),
            }],
        },
        &wait(),
    )?;
    store.release_writer(writer)?;

    let payload = b"\x89PNG\r\n\x1a\nforked-image".to_vec();
    let blob_id = BlobId::of(&payload);
    let _ = store.put_artifact(
        PutArtifact {
            conversation: source,
            kind: MediaKind::Image,
            mime: MimeType::new("image/png")?,
            name: Some(ArtifactName::new("forked.png")?),
            bytes: payload.clone(),
        },
        &wait(),
    )?;

    let dest = ConversationId::generate();
    let forked = store.fork(
        north_conversations::ForkConversation {
            operation_id: OperationId::generate(),
            source: north_conversations::MessageRef {
                conversation_id: source,
                segment_id: receipt.segment_id,
                item_id,
            },
            boundary: north_conversations::MessageBoundary::Through,
            destination: dest,
            name: ConversationName::new("forked")?,
        },
        &wait(),
    )?;
    assert!(forked.is_some());

    // Delete source conversation; forked destination keeps its own verified copy.
    let src_writer = store
        .acquire_writer(source, &wait())?
        .ok_or("missing source writer")?;
    store.delete(src_writer, &wait())?;
    assert!(store.get_artifact(source, blob_id, &wait())?.is_none());

    let got = store
        .get_artifact(dest, blob_id, &wait())?
        .ok_or("fork lost artifact after source delete")?;
    assert_eq!(got.bytes, payload);
    assert_eq!(got.meta.conversation, dest);
    assert_eq!(got.meta.id, blob_id);
    Ok(())
}
