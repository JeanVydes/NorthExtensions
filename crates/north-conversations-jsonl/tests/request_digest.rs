//! Verifies streaming request-digest hashing matches the exact legacy
//! `len.to_le_bytes() + serde_json::to_vec` canonical SHA-256 format (`D1-R24`).
#![expect(
    clippy::disallowed_types,
    reason = "Test inspects the persisted JSONL commit record request_digest field"
)]

#[path = "common/mod.rs"]
mod common;

use common::{Check, name, user, wait};
use north_conversations::{ConversationId, ConversationStore, CreateConversation, OperationId};
use north_conversations_jsonl::storage::jsonl::JsonlStore;
use north_conversations_jsonl::{StorageBackend, StorageConfig};
use sha2::{Digest as _, Sha256};
use std::fmt::Write as _;
use std::num::{NonZeroU64, NonZeroUsize};

fn legacy_frame(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn find_commit_request_digest(dir: &std::path::Path) -> Check<String> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(path) = stack.pop() {
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
                for line in std::fs::read_to_string(&path)?.lines() {
                    let parsed: serde_json::Value = serde_json::from_str(line)?;
                    if parsed.get("type").and_then(|v| v.as_str()) == Some("commit") {
                        let digest = parsed
                            .get("data")
                            .and_then(|d| d.get("request_digest"))
                            .and_then(|v| v.as_str())
                            .ok_or("missing request_digest")?;
                        return Ok(digest.to_owned());
                    }
                }
            }
        }
    }
    Err("commit record not found".into())
}

#[test]
fn streaming_create_digest_matches_buffered_canonical_format() -> Check {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("plugin");
    let store = JsonlStore::open(
        &root,
        StorageConfig {
            backend: StorageBackend::Jsonl,
            max_record_bytes: NonZeroUsize::new(1024 * 1024).ok_or("record bound")?,
            max_transaction_bytes: NonZeroUsize::new(2 * 1024 * 1024).ok_or("tx bound")?,
            max_segment_records: NonZeroU64::new(64).ok_or("segment bound")?,
        },
    )?;
    let conv_id = ConversationId::generate();
    let op_id = OperationId::generate();
    let conv_name = name("digest-parity")?;
    let msg = user("hello streaming digest");
    let expected_msg = msg.clone();

    let receipt = store.create(
        CreateConversation {
            id: conv_id,
            operation_id: op_id,
            name: conv_name.clone(),
            messages: vec![msg],
        },
        &wait(),
    )?;
    let replay = store.create(
        CreateConversation {
            id: conv_id,
            operation_id: op_id,
            name: conv_name.clone(),
            messages: vec![expected_msg.clone()],
        },
        &wait(),
    )?;
    assert_eq!(receipt, replay);

    let mut hasher = Sha256::new();
    hasher.update(b"north-conversations/request/v2");
    legacy_frame(&mut hasher, b"create");
    legacy_frame(&mut hasher, op_id.as_uuid().as_bytes());
    legacy_frame(&mut hasher, conv_id.as_uuid().as_bytes());
    legacy_frame(&mut hasher, conv_name.as_str().as_bytes());
    legacy_frame(&mut hasher, expected_msg.id.as_uuid().as_bytes());
    legacy_frame(&mut hasher, &serde_json::to_vec(&expected_msg.message)?);
    legacy_frame(&mut hasher, b"north:message-provenance:v1");
    legacy_frame(&mut hasher, br#"{"kind":"user"}"#);
    let mut expected_hex = String::with_capacity(64);
    for byte in hasher.finalize() {
        let _ = write!(expected_hex, "{byte:02x}");
    }

    let persisted_hex = find_commit_request_digest(&root)?;
    assert_eq!(persisted_hex, expected_hex);
    Ok(())
}
