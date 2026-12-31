//! Multi-segment, failure-atomicity, limit, retired, tail, and crash-replay tests
//! for `JsonlStore::migrate_v2_to_v3`.

use jiff::Timestamp;
use norte_core::Digest;
use north_conversations::{
    ConversationId, ConversationStore, PageLimit, ReadRequest, ResourceLimit, SegmentId,
    StoreError, Wait,
};
use north_conversations_jsonl::config::StorageConfig;
use north_conversations_jsonl::storage::jsonl::JsonlStore;
use sha2::{Digest as _, Sha256};
use std::fmt::Write as _;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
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
        write!(&mut out, "{byte:02x}")?;
    }
    Ok(out)
}

#[allow(
    clippy::too_many_arguments,
    reason = "test fixture builder for legacy v2 commit record"
)]
fn commit_line_v2(
    conv: ConversationId,
    seg: SegmentId,
    commit_id: north_conversations::ItemId,
    seq: u64,
    op_id: north_conversations::OperationId,
    prev_rev: u64,
    rev: u64,
    content_rev: u64,
    ts: &str,
    record_count: u64,
    kind_json: &str,
    req_digest: &str,
    group_lines: &[&str],
) -> Check<String> {
    let mut h = Sha256::new();
    h.update(b"north-conversations/commit/v2");
    frame(&mut h, conv.as_uuid().as_bytes());
    frame(&mut h, seg.as_uuid().as_bytes());
    frame(&mut h, commit_id.as_uuid().as_bytes());
    frame_u64(&mut h, seq);
    frame(&mut h, op_id.as_uuid().as_bytes());
    frame_u64(&mut h, prev_rev);
    frame_u64(&mut h, rev);
    frame_u64(&mut h, content_rev);
    frame(&mut h, ts.as_bytes());
    frame_u64(&mut h, record_count);
    frame(&mut h, kind_json.as_bytes());
    frame(&mut h, req_digest.as_bytes());
    for line in group_lines {
        frame(&mut h, line.as_bytes());
    }
    let digest = hex_digest(&h.finalize())?;
    Ok(format!(
        r#"{{"id":"{commit_id}","sequence":{seq},"type":"commit","data":{{"operation_id":"{op_id}","previous_revision":{prev_rev},"revision":{rev},"content_revision":{content_rev},"committed_at":"{ts}","record_count":{record_count},"kind":{kind_json},"request_digest":"{req_digest}","digest":"{digest}"}}}}"#
    ) + "\n")
}

fn write_two_segment_v2(
    root: &Path,
    conv: ConversationId,
    pad: usize,
) -> Check<(PathBuf, PathBuf)> {
    let root_seg = SegmentId::root(conv);
    let next_seg = SegmentId::generate();
    let dir = root.join("data").join(conv.to_string());
    std::fs::create_dir_all(&dir)?;
    let ts = Timestamp::now().to_string();

    // Segment 2 (successor): seed commit with legacy v2 extension message.
    let s2_op = north_conversations::OperationId::generate();
    let s2_req = Digest::of(b"s2-seed").to_string();
    let s2_meta = format!(
        r#"{{"id":"{}","sequence":0,"type":"metadata","data":{{"schema_version":2,"conversation_id":"{conv}","segment_id":"{next_seg}","name":"chain","created_at":"{ts}","segment_created_at":"{ts}","previous":"{root_seg}","next":null,"origin":{{"kind":"compaction","data":{{"source":"{root_seg}","content_revision":2}}}}}}}}"#,
        north_conversations::ItemId::generate()
    ) + "\n";
    let s2_msg = format!(
        r#"{{"id":"{}","sequence":1,"type":"message","data":{{"message":{{"role":"user","parts":[{{"type":"text","text":"seed"}}]}},"provenance":{{"kind":"extension","id":"north.legacy"}}}}}}"#,
        north_conversations::ItemId::generate()
    ) + "\n";
    let s2_kind = format!(r#"{{"kind":"seed","data":{{"predecessor":"{root_seg}"}}}}"#);
    let s2_commit = commit_line_v2(
        conv,
        next_seg,
        north_conversations::ItemId::generate(),
        2,
        s2_op,
        1,
        2,
        2,
        &ts,
        2,
        &s2_kind,
        &s2_req,
        &[&s2_meta, &s2_msg],
    )?;
    let mut ph = Sha256::new();
    ph.update(s2_meta.as_bytes());
    ph.update(s2_msg.as_bytes());
    ph.update(s2_commit.as_bytes());
    let s2_seed_digest = hex_digest(&ph.finalize())?;
    let p2 = dir.join(format!("{next_seg}.jsonl"));
    std::fs::write(&p2, format!("{s2_meta}{s2_msg}{s2_commit}"))?;

    // Segment 1 (root): create + transition referencing s2_seed_digest.
    let s1_op = north_conversations::OperationId::generate();
    let s1_req = Digest::of(b"s1-create").to_string();
    let s1_meta = format!(
        r#"{{"id":"{}","sequence":0,"type":"metadata","data":{{"schema_version":2,"conversation_id":"{conv}","segment_id":"{root_seg}","name":"chain","created_at":"{ts}","segment_created_at":"{ts}","previous":null,"next":null,"origin":{{"kind":"original"}}}}}}"#,
        north_conversations::ItemId::generate()
    ) + "\n";
    let padded = "a".repeat(pad);
    let s1_msg = format!(
        r#"{{"id":"{}","sequence":1,"type":"message","data":{{"message":{{"role":"user","parts":[{{"type":"text","text":"orig{padded}"}}]}},"provenance":{{"kind":"extension","id":"north.legacy"}}}}}}"#,
        north_conversations::ItemId::generate()
    ) + "\n";
    let s1_c1 = commit_line_v2(
        conv,
        root_seg,
        north_conversations::ItemId::generate(),
        2,
        s1_op,
        0,
        1,
        1,
        &ts,
        2,
        r#"{"kind":"create"}"#,
        &s1_req,
        &[&s1_meta, &s1_msg],
    )?;
    let s1_meta2 = format!(
        r#"{{"id":"{}","sequence":3,"type":"metadata","data":{{"schema_version":2,"conversation_id":"{conv}","segment_id":"{root_seg}","name":"chain","created_at":"{ts}","segment_created_at":"{ts}","previous":null,"next":"{next_seg}","origin":{{"kind":"original"}}}}}}"#,
        north_conversations::ItemId::generate()
    ) + "\n";
    let s1_tkind = format!(
        r#"{{"kind":"transition","data":{{"successor":"{next_seg}","seed_digest":"{s2_seed_digest}"}}}}"#
    );
    let s1_c2 = commit_line_v2(
        conv,
        root_seg,
        north_conversations::ItemId::generate(),
        4,
        s2_op,
        1,
        2,
        2,
        &ts,
        1,
        &s1_tkind,
        &s2_req,
        &[&s1_meta2],
    )?;
    let p1 = dir.join(format!("{root_seg}.jsonl"));
    std::fs::write(&p1, format!("{s1_meta}{s1_msg}{s1_c1}{s1_meta2}{s1_c2}"))?;
    Ok((p1, p2))
}

#[test]
fn two_segment_compacted_chain_migrates_with_updated_seed_digest_and_drops_lf_tail() -> Check {
    let dir = tempfile::tempdir()?;
    let config = StorageConfig::default();
    let store = JsonlStore::open(dir.path(), config.clone())?;
    let wait = Wait::new(Duration::from_secs(5));
    let conv = ConversationId::generate();
    let (p1, p2) = write_two_segment_v2(dir.path(), conv, 0)?;
    // Append an uncommitted LF-terminated tail message to segment 2.
    let mut raw_p2 = std::fs::read_to_string(&p2)?;
    let _ = writeln!(
        raw_p2,
        r#"{{"id":"{}","sequence":3,"type":"message","data":{{"message":{{"role":"user","parts":[{{"type":"text","text":"tail"}}]}},"provenance":{{"kind":"user"}}}}}}"#,
        north_conversations::ItemId::generate()
    );
    std::fs::write(&p2, raw_p2)?;

    assert!(store.migrate_v2_to_v3(conv, &wait)?);
    assert!(!store.migrate_v2_to_v3(conv, &wait)?);
    assert!(std::fs::read_to_string(&p1)?.contains("\"schema_version\":3"));
    let p2_after = std::fs::read_to_string(&p2)?;
    assert!(p2_after.contains("\"schema_version\":3"));
    assert!(!p2_after.contains("tail"));
    drop(store);

    let reopened = JsonlStore::open(dir.path(), config)?;
    let head = reopened.head(conv, &wait)?.ok_or("missing head")?;
    let page = reopened.read(
        ReadRequest {
            snapshot: head,
            after: None,
            limit: PageLimit::new(10)?,
        },
        &wait,
    )?;
    assert_eq!(page.entries.len(), 1);
    Ok(())
}

#[test]
fn corrupt_segment_two_leaves_segment_one_untouched() -> Check {
    let dir = tempfile::tempdir()?;
    let store = JsonlStore::open(dir.path(), StorageConfig::default())?;
    let wait = Wait::new(Duration::from_secs(5));
    let conv = ConversationId::generate();
    let (p1, p2) = write_two_segment_v2(dir.path(), conv, 0)?;
    let before = std::fs::read_to_string(&p1)?;
    std::fs::write(&p2, "not-valid-jsonl\n")?;
    assert!(store.migrate_v2_to_v3(conv, &wait).is_err());
    assert_eq!(std::fs::read_to_string(&p1)?, before);
    Ok(())
}

#[test]
fn post_expansion_record_limit_and_retired_conversation_fail_closed() -> Check {
    let dir = tempfile::tempdir()?;
    let conv = ConversationId::generate();
    let (p1, _) = write_two_segment_v2(dir.path(), conv, 0)?;
    let base_len = std::fs::read_to_string(&p1)?
        .lines()
        .nth(1)
        .map_or(0, |l| l.len() + 1);
    let min_rec: usize = 1024 * 1024;
    let conv_lim = ConversationId::generate();
    let (pl, _) =
        write_two_segment_v2(dir.path(), conv_lim, min_rec.saturating_sub(base_len + 10))?;
    let before = std::fs::read_to_string(&pl)?;
    let cfg = StorageConfig {
        max_record_bytes: NonZeroUsize::new(min_rec).ok_or("nonzero")?,
        ..StorageConfig::default()
    };
    let store = JsonlStore::open(dir.path(), cfg)?;
    let wait = Wait::new(Duration::from_secs(5));
    let err = store.migrate_v2_to_v3(conv_lim, &wait).expect_err("limit");
    assert!(matches!(
        err,
        StoreError::LimitExceeded(ResourceLimit::RecordBytes)
    ));
    assert_eq!(std::fs::read_to_string(&pl)?, before);

    let retired = dir.path().join("retired").join(format!("{conv}.retired"));
    std::fs::write(retired, b"")?;
    let r = store.migrate_v2_to_v3(conv, &wait);
    assert!(matches!(r, Err(StoreError::RetiredConversation { .. })));
    Ok(())
}

#[test]
fn crash_mid_rename_plan_replays_on_store_open() -> Check {
    let dir = tempfile::tempdir()?;
    let config = StorageConfig::default();
    let store = JsonlStore::open(dir.path(), config.clone())?;
    let wait = Wait::new(Duration::from_secs(5));
    let conv = ConversationId::generate();
    let (p1, p2) = write_two_segment_v2(dir.path(), conv, 0)?;
    assert!(store.migrate_v2_to_v3(conv, &wait)?);
    let p2_v3 = std::fs::read(&p2)?;
    let p2_name = p2.file_name().ok_or("name")?.to_string_lossy().into_owned();
    let staged_name = format!("migrate-{conv}-crash.tmp");
    std::fs::write(dir.path().join("staging").join(&staged_name), &p2_v3)?;
    std::fs::write(&p2, b"stale-pre-rename")?;
    let plan = format!(
        r#"{{"conversation":"{conv}","steps":[{{"staged_name":"{staged_name}","target_name":"{p2_name}"}}]}}"#
    );
    let plan_file = dir
        .path()
        .join("staging")
        .join(format!("migrate-{conv}.plan"));
    std::fs::write(&plan_file, plan.as_bytes())?;
    drop(store);

    let reopened = JsonlStore::open(dir.path(), config)?;
    assert_eq!(std::fs::read(&p2)?, p2_v3);
    assert!(reopened.head(conv, &wait)?.is_some());
    assert!(!plan_file.exists());
    assert!(std::fs::read_to_string(&p1)?.contains("\"schema_version\":3"));
    Ok(())
}
