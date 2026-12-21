//! Segment cycle detection with a fully re-signed forged transition.
#![cfg(feature = "jsonl")]

use super::common::{Check, create_one, temp_store, user, wait};
use north_conversations::{ContentRevision, ConversationStore, SegmentId, StoreError};

fn frame(hasher: &mut sha2::Sha256, bytes: &[u8]) {
    use sha2::Digest as _;
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    hasher.update(len.to_le_bytes());
    hasher.update(bytes);
}

fn frame_u64(hasher: &mut sha2::Sha256, value: u64) {
    frame(hasher, &value.to_le_bytes());
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        for nibble in [byte >> 4, byte & 0x0f] {
            if let Some(digit) = HEX.get(usize::from(nibble)) {
                out.push(char::from(*digit));
            }
        }
    }
    out
}

fn hex_of(hasher: sha2::Sha256) -> String {
    use sha2::Digest as _;
    hex_encode(&hasher.finalize())
}

fn field_after<'a>(line: &'a str, marker: &str) -> Check<&'a str> {
    let start = line.find(marker).ok_or("marker missing")?;
    let from = start
        .checked_add(marker.len())
        .ok_or("marker offset overflow")?;
    let rest = line.get(from..).ok_or("value start missing")?;
    let end = rest.find('"').ok_or("value end missing")?;
    Ok(rest.get(..end).ok_or("value slice missing")?)
}

fn forged_cycle_lines(
    conversation: north_conversations::ConversationId,
    seg_a: SegmentId,
    seg_b: SegmentId,
    lines_a: &[&str],
    lines_b: &[&str],
) -> Check<(String, String)> {
    use sha2::Digest as _;
    let prefix = lines_a.iter().take(3).fold(String::new(), |mut acc, line| {
        acc.push_str(line);
        acc.push('\n');
        acc
    });
    let seed_digest = hex_encode(&sha2::Sha256::digest(prefix.as_bytes()));
    let meta_template = lines_b.first().copied().ok_or("b metadata")?;
    let meta_id = north_conversations::ItemId::generate().to_string();
    let old_meta_id = field_after(meta_template, "\"id\":\"")?.to_owned();
    let metadata_line = meta_template
        .replacen(&old_meta_id, &meta_id, 1)
        .replacen("\"sequence\":0", "\"sequence\":3", 1)
        .replacen("\"next\":null", &format!("\"next\":\"{seg_a}\""), 1);
    let commit_template = lines_a.last().copied().ok_or("a commit")?;
    let committed_at = field_after(commit_template, "\"committed_at\":\"")?.to_owned();
    let commit_id = north_conversations::ItemId::generate();
    let operation_id = north_conversations::OperationId::generate();
    let request_digest = "aa".repeat(32);
    let kind_json = format!(
        "{{\"kind\":\"transition\",\"data\":{{\"successor\":\"{seg_a}\",\"seed_digest\":\"{seed_digest}\"}}}}"
    );
    let mut hasher = sha2::Sha256::new();
    hasher.update(b"north-conversations/commit/v2");
    frame(&mut hasher, conversation.as_uuid().as_bytes());
    frame(&mut hasher, seg_b.as_uuid().as_bytes());
    frame(&mut hasher, commit_id.as_uuid().as_bytes());
    frame_u64(&mut hasher, 4);
    frame(&mut hasher, operation_id.as_uuid().as_bytes());
    frame_u64(&mut hasher, 2);
    frame_u64(&mut hasher, 3);
    frame_u64(&mut hasher, 3);
    frame(&mut hasher, committed_at.as_bytes());
    frame_u64(&mut hasher, 1);
    frame(&mut hasher, kind_json.as_bytes());
    frame(&mut hasher, request_digest.as_bytes());
    frame(&mut hasher, format!("{metadata_line}\n").as_bytes());
    let digest = hex_of(hasher);
    let old_commit_id = field_after(commit_template, "\"id\":\"")?.to_owned();
    let old_operation = field_after(commit_template, "\"operation_id\":\"")?.to_owned();
    let old_successor = field_after(commit_template, "\"successor\":\"")?.to_owned();
    let old_seed = field_after(commit_template, "\"seed_digest\":\"")?.to_owned();
    let old_request = field_after(commit_template, "\"request_digest\":\"")?.to_owned();
    let old_digest = field_after(commit_template, "\"digest\":\"")?.to_owned();
    let commit_line = commit_template
        .replacen(&old_commit_id, &commit_id.to_string(), 1)
        .replacen(
            &format!("\"operation_id\":\"{old_operation}\""),
            &format!("\"operation_id\":\"{operation_id}\""),
            1,
        )
        .replacen("\"previous_revision\":1", "\"previous_revision\":2", 1)
        .replacen("\"revision\":2", "\"revision\":3", 1)
        .replacen("\"content_revision\":2", "\"content_revision\":3", 1)
        .replacen(
            &format!("\"successor\":\"{old_successor}\""),
            &format!("\"successor\":\"{seg_a}\""),
            1,
        )
        .replacen(
            &format!("\"seed_digest\":\"{old_seed}\""),
            &format!("\"seed_digest\":\"{seed_digest}\""),
            1,
        )
        .replacen(
            &format!("\"request_digest\":\"{old_request}\""),
            &format!("\"request_digest\":\"{request_digest}\""),
            1,
        )
        .replacen(
            &format!("\"digest\":\"{old_digest}\""),
            &format!("\"digest\":\"{digest}\""),
            1,
        );
    Ok((metadata_line, commit_line))
}

#[test]
fn segment_cycle_is_detected() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, seg_a, _item, _op) = create_one(&store, "cycle")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let seg_b = SegmentId::generate();
    store.transition(
        &mut writer,
        north_conversations::TransitionConversation {
            operation_id: north_conversations::OperationId::generate(),
            expected: ContentRevision::new(1),
            successor: seg_b,
            messages: vec![user("b1")],
        },
        &wait(),
    )?;
    drop(writer);

    let conv_dir = dir
        .path()
        .join("plugin/data")
        .join(conversation.to_string());
    let text_a = std::fs::read_to_string(conv_dir.join(format!("{seg_a}.jsonl")))?;
    let text_b = std::fs::read_to_string(conv_dir.join(format!("{seg_b}.jsonl")))?;
    let lines_a: Vec<&str> = text_a.lines().collect();
    let lines_b: Vec<&str> = text_b.lines().collect();
    let (metadata_line, commit_line) =
        forged_cycle_lines(conversation, seg_a, seg_b, &lines_a, &lines_b)?;

    let file_b = conv_dir.join(format!("{seg_b}.jsonl"));
    std::fs::write(&file_b, format!("{text_b}{metadata_line}\n{commit_line}\n"))?;

    let error = store.get(conversation, &wait()).expect_err("cycle");
    assert!(
        matches!(
            error,
            StoreError::Corrupt(ref issue) if issue.reason == north_conversations::CorruptionReason::Cycle
        ),
        "expected Cycle, got {error:?}"
    );
    Ok(())
}

#[test]
fn oversize_line_is_corruption() -> Check {
    let dir = tempfile::tempdir()?;
    let plugin = dir.path().join("plugin");
    let config = north_conversations::StorageConfig {
        backend: north_conversations::StorageBackend::Jsonl,
        max_record_bytes: std::num::NonZeroUsize::new(1024 * 1024).expect("1MiB"),
        max_transaction_bytes: std::num::NonZeroUsize::new(2 * 1024 * 1024).expect("2MiB"),
        max_segment_records: std::num::NonZeroU64::new(1_000_000).expect("records"),
    };
    let store = north_conversations::storage::jsonl::JsonlStore::open(&plugin, config)?;
    let (conversation, segment, _item, _op) = create_one(&store, "oversize")?;
    let file = dir
        .path()
        .join("plugin/data")
        .join(conversation.to_string())
        .join(format!("{segment}.jsonl"));
    let mut bytes = std::fs::read(&file)?;
    bytes.extend_from_slice(&vec![b'a'; 1024 * 1024 + 16]);
    bytes.push(b'\n');
    std::fs::write(&file, &bytes)?;
    let error = store.get(conversation, &wait()).expect_err("oversize");
    assert!(matches!(error, StoreError::Corrupt(_)));
    Ok(())
}

#[test]
fn inconsistent_previous_is_corruption() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, _seg_a, _item, _op) = create_one(&store, "prev")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let seg_b = SegmentId::generate();
    store.transition(
        &mut writer,
        north_conversations::TransitionConversation {
            operation_id: north_conversations::OperationId::generate(),
            expected: ContentRevision::new(1),
            successor: seg_b,
            messages: vec![user("b")],
        },
        &wait(),
    )?;
    drop(writer);
    let file_b = dir
        .path()
        .join("plugin/data")
        .join(conversation.to_string())
        .join(format!("{seg_b}.jsonl"));
    let text = std::fs::read_to_string(&file_b)?;
    let root = SegmentId::root(conversation);
    let tampered = text.replacen(
        &format!("\"previous\":\"{root}\""),
        &format!("\"previous\":\"{}\"", SegmentId::generate()),
        1,
    );
    assert_ne!(tampered, text);
    std::fs::write(&file_b, tampered)?;
    let error = store.get(conversation, &wait()).expect_err("previous");
    assert!(matches!(error, StoreError::Corrupt(_)));
    Ok(())
}
