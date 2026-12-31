//! Legacy v2 fail-closed read, explicit atomic v2->v3 migration, and v3 visibility round-trip.

use jiff::Timestamp;
use norte_core::{Digest, Message};
use north_conversations::{
    AppendMessages, ConversationId, ConversationStore, ExtensionVisibility, ItemId,
    MessageEvidence, MessageProvenance, NewMessage, OperationId, PageLimit, ReadRequest, SegmentId,
    Wait,
};
use north_conversations_jsonl::config::StorageConfig;
use north_conversations_jsonl::storage::jsonl::JsonlStore;
use north_extension_api::ExtensionId;
use sha2::{Digest as _, Sha256};
use std::str::FromStr;
use std::time::Duration;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn frame(hasher: &mut Sha256, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    hasher.update(len.to_le_bytes());
    hasher.update(bytes);
}

fn frame_u64(hasher: &mut Sha256, value: u64) {
    frame(hasher, &value.to_le_bytes());
}

fn hex_digest(bytes: &[u8]) -> Check<String> {
    let mut out = String::with_capacity(64);
    for byte in bytes {
        use std::fmt::Write as _;
        write!(&mut out, "{byte:02x}")?;
    }
    Ok(out)
}

#[test]
fn v2_reads_fail_closed_and_explicit_migration_rewrites_to_v3() -> Check {
    let dir = tempfile::tempdir()?;
    let config = StorageConfig::default();
    let store = JsonlStore::open(dir.path(), config.clone())?;
    let wait = Wait::new(Duration::from_secs(5));
    let conv = ConversationId::generate();
    let seg_path = write_legacy_v2_segment(dir.path(), conv)?;

    // Legacy v2 reads cleanly without rewriting, failing closed to Internal.
    let snap = store.head(conv, &wait)?.ok_or("missing head")?;
    let page = store.read(
        ReadRequest {
            snapshot: snap,
            after: None,
            limit: PageLimit::new(10)?,
        },
        &wait,
    )?;
    assert_eq!(page.entries.len(), 1);
    assert_eq!(
        page.entries[0].provenance,
        MessageProvenance::Extension {
            extension: ExtensionId::from_str("north.legacy")?,
            visibility: ExtensionVisibility::Internal,
        }
    );
    let raw_before = std::fs::read_to_string(&seg_path)?;
    assert!(raw_before.contains("\"schema_version\":2"));
    assert!(!raw_before.contains("\"visibility\""));

    // Explicit migration rewrites atomically to v3 with explicit "internal".
    assert!(store.migrate_v2_to_v3(conv, &wait)?);
    assert!(!store.migrate_v2_to_v3(conv, &wait)?);
    let raw_after = std::fs::read_to_string(&seg_path)?;
    assert!(raw_after.contains("\"schema_version\":3"));
    assert!(raw_after.contains("\"visibility\":\"internal\""));

    // Append UserVisible and ActivityOnly messages and verify round-trip.
    let mut writer = store.acquire_writer(conv, &wait)?.ok_or("writer")?;
    let head = store.head(conv, &wait)?.ok_or("head")?;
    store.append(
        &mut writer,
        AppendMessages {
            operation_id: OperationId::generate(),
            expected: head.version.content_revision,
            messages: vec![
                NewMessage {
                    id: ItemId::generate(),
                    message: Message::user("visible"),
                    provenance: MessageProvenance::Extension {
                        extension: ExtensionId::from_str("north.shell")?,
                        visibility: ExtensionVisibility::UserVisible,
                    },
                    evidence: MessageEvidence::default(),
                },
                NewMessage {
                    id: ItemId::generate(),
                    message: Message::user("activity"),
                    provenance: MessageProvenance::Extension {
                        extension: ExtensionId::from_str("north.shell")?,
                        visibility: ExtensionVisibility::ActivityOnly,
                    },
                    evidence: MessageEvidence::default(),
                },
            ],
        },
        &wait,
    )?;
    drop(writer);
    drop(store);

    let reopened = JsonlStore::open(dir.path(), config)?;
    let snap2 = reopened.head(conv, &wait)?.ok_or("head2")?;
    let page2 = reopened.read(
        ReadRequest {
            snapshot: snap2,
            after: None,
            limit: PageLimit::new(10)?,
        },
        &wait,
    )?;
    assert_eq!(page2.entries.len(), 3);
    assert_eq!(
        page2.entries[0].provenance,
        MessageProvenance::Extension {
            extension: ExtensionId::from_str("north.legacy")?,
            visibility: ExtensionVisibility::Internal,
        }
    );
    assert_eq!(
        page2.entries[1].provenance,
        MessageProvenance::Extension {
            extension: ExtensionId::from_str("north.shell")?,
            visibility: ExtensionVisibility::UserVisible,
        }
    );
    assert_eq!(
        page2.entries[2].provenance,
        MessageProvenance::Extension {
            extension: ExtensionId::from_str("north.shell")?,
            visibility: ExtensionVisibility::ActivityOnly,
        }
    );
    Ok(())
}

fn write_legacy_v2_segment(
    root: &std::path::Path,
    conv: ConversationId,
) -> Check<std::path::PathBuf> {
    let seg = SegmentId::root(conv);
    let conv_dir = root.join("data").join(conv.to_string());
    std::fs::create_dir_all(&conv_dir)?;

    let ts = Timestamp::now().to_string();
    let op_id = OperationId::generate();
    let meta_id = ItemId::generate();
    let msg_id = ItemId::generate();
    let commit_id = ItemId::generate();
    let req_digest = Digest::of(b"legacy-v2-create").to_string();

    let meta_line = format!(
        r#"{{"id":"{meta_id}","sequence":0,"type":"metadata","data":{{"schema_version":2,"conversation_id":"{conv}","segment_id":"{seg}","name":"legacy","created_at":"{ts}","segment_created_at":"{ts}","previous":null,"next":null,"origin":{{"kind":"original"}}}}}}"#
    ) + "\n";
    let msg_line = format!(
        r#"{{"id":"{msg_id}","sequence":1,"type":"message","data":{{"message":{{"role":"user","parts":[{{"type":"text","text":"ext note"}}]}},"provenance":{{"kind":"extension","id":"north.legacy"}}}}}}"#
    ) + "\n";

    let mut hasher = Sha256::new();
    hasher.update(b"north-conversations/commit/v2");
    frame(&mut hasher, conv.as_uuid().as_bytes());
    frame(&mut hasher, seg.as_uuid().as_bytes());
    frame(&mut hasher, commit_id.as_uuid().as_bytes());
    frame_u64(&mut hasher, 2);
    frame(&mut hasher, op_id.as_uuid().as_bytes());
    frame_u64(&mut hasher, 0);
    frame_u64(&mut hasher, 1);
    frame_u64(&mut hasher, 1);
    frame(&mut hasher, ts.as_bytes());
    frame_u64(&mut hasher, 2);
    frame(&mut hasher, br#"{"kind":"create"}"#);
    frame(&mut hasher, req_digest.as_bytes());
    frame(&mut hasher, meta_line.as_bytes());
    frame(&mut hasher, msg_line.as_bytes());
    let commit_digest = hex_digest(&hasher.finalize())?;
    let commit_line = format!(
        r#"{{"id":"{commit_id}","sequence":2,"type":"commit","data":{{"operation_id":"{op_id}","previous_revision":0,"revision":1,"content_revision":1,"committed_at":"{ts}","record_count":2,"kind":{{"kind":"create"}},"request_digest":"{req_digest}","digest":"{commit_digest}"}}}}"#
    ) + "\n";

    let seg_path = conv_dir.join(format!("{seg}.jsonl"));
    std::fs::write(&seg_path, format!("{meta_line}{msg_line}{commit_line}"))?;
    Ok(seg_path)
}
