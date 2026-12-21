//! Corruption isolation: one bad conversation never affects the others,
//! and corrupt bytes are never rewritten.
#![cfg(feature = "jsonl")]

#[path = "common/mod.rs"]
mod common;

use common::{Check, append_one, create_one, store_at, temp_store, wait};
use north_conversations::{
    ContentRevision, ConversationId, ConversationListing, ConversationQuery, ConversationStore,
    SegmentId, StoreError,
};
use std::path::PathBuf;

struct Fixture {
    dir: tempfile::TempDir,
    good_before: ConversationId,
    bad: ConversationId,
    good_after: ConversationId,
    bad_segment: SegmentId,
    bad_file: PathBuf,
}

fn fixture() -> Check<Fixture> {
    let (dir, store) = temp_store()?;
    let (good_before, _s, _i, _o) = create_one(&store, "good-before")?;
    let (bad, bad_segment, _i, _o) = create_one(&store, "bad")?;
    let (good_after, _s, _i, _o) = create_one(&store, "good-after")?;
    let bad_file = dir
        .path()
        .join("plugin/data")
        .join(bad.to_string())
        .join(format!("{bad_segment}.jsonl"));
    Ok(Fixture {
        dir,
        good_before,
        bad,
        good_after,
        bad_segment,
        bad_file,
    })
}

fn assert_isolated(fixture: &Fixture) -> Check {
    let store = store_at(&fixture.dir.path().join("plugin"))?;
    let before_bytes = std::fs::read(&fixture.bad_file)?;
    let Err(error) = store.get(fixture.bad, &wait()) else {
        return Err("corrupt conversation unexpectedly readable".into());
    };
    assert!(
        matches!(error, StoreError::Corrupt(_)),
        "expected Corrupt, got {error:?}"
    );
    assert_eq!(
        std::fs::read(&fixture.bad_file)?,
        before_bytes,
        "corrupt bytes rewritten"
    );

    let page = store.list(
        ConversationQuery {
            after: None,
            limit: common::page(10)?,
        },
        &wait(),
    )?;
    let mut available: usize = 0;
    let mut unavailable: usize = 0;
    for listing in &page.entries {
        match listing {
            ConversationListing::Available(info) => {
                assert_ne!(info.metadata.conversation_id, fixture.bad);
                available = available.saturating_add(1);
            }
            ConversationListing::Unavailable { id, .. } => {
                assert_eq!(*id, fixture.bad);
                unavailable = unavailable.saturating_add(1);
            }
        }
    }
    assert_eq!((available, unavailable), (2, 1));

    // The third conversation remains fully writable.
    let Some(mut writer) = store.acquire_writer(fixture.good_after, &wait())? else {
        return Err("good conversation writer missing".into());
    };
    append_one(&store, &mut writer, ContentRevision::new(1), "still works")?;
    let _ = fixture.good_before;
    let _ = fixture.bad_segment;
    Ok(())
}

fn mutate(fixture: &Fixture, change: &str) -> Check {
    let text = std::fs::read_to_string(&fixture.bad_file)?;
    let changed = match change {
        "sequence" => text.replacen("\"sequence\":1", "\"sequence\":7", 1),
        "digest" => {
            let marker = "\"digest\":\"";
            let Some(start) = text.find(marker) else {
                return Err("digest field missing".into());
            };
            let pos = start
                .checked_add(marker.len())
                .ok_or("digest offset overflow")?;
            let mut copy = text.clone();
            let original = copy
                .as_bytes()
                .get(pos)
                .copied()
                .ok_or("digest byte missing")?;
            let replacement = if original == b'0' { b'1' } else { b'0' };
            let end = pos.saturating_add(1);
            copy.replace_range(pos..end, &(replacement as char).to_string());
            copy
        }
        "schema" => text.replacen("\"schema_version\":2", "\"schema_version\":99", 1),
        "role" => text.replacen("\"role\":\"user\"", "\"role\":123", 1),
        "duplicate-line" => {
            let mut lines: Vec<String> = text.lines().map(ToOwned::to_owned).collect();
            if lines.len() > 2
                && let Some(duplicate) = lines.get(1).cloned()
            {
                lines.insert(2, duplicate);
            }
            format!("{}\n", lines.join("\n"))
        }
        "missing-line" => {
            let mut lines: Vec<String> = text.lines().map(ToOwned::to_owned).collect();
            if lines.len() > 2 {
                lines.remove(1);
            }
            format!("{}\n", lines.join("\n"))
        }
        other => return Err(format!("unknown mutation {other}").into()),
    };
    assert_ne!(changed, text, "mutation {change} did not change bytes");
    std::fs::write(&fixture.bad_file, changed)?;
    Ok(())
}

#[test]
fn invalid_json_line_is_corruption() -> Check {
    let fixture = fixture()?;
    std::fs::write(&fixture.bad_file, b"")?;
    let mut bytes = std::fs::read(&fixture.bad_file)?;
    bytes.extend_from_slice(b"this is not json\n");
    std::fs::write(&fixture.bad_file, &bytes)?;
    assert_isolated(&fixture)
}

#[test]
fn invalid_utf8_is_corruption() -> Check {
    let fixture = fixture()?;
    let mut bytes = std::fs::read(&fixture.bad_file)?;
    bytes.extend_from_slice(&[0xff, 0xfe, b'\n']);
    std::fs::write(&fixture.bad_file, &bytes)?;
    assert_isolated(&fixture)
}

#[test]
fn missing_envelope_field_is_corruption() -> Check {
    let fixture = fixture()?;
    let mut bytes = std::fs::read(&fixture.bad_file)?;
    bytes.extend_from_slice(b"{\"id\":\"x\",\"sequence\":9}\n");
    std::fs::write(&fixture.bad_file, &bytes)?;
    assert_isolated(&fixture)
}

#[test]
fn unknown_item_type_is_corruption() -> Check {
    let fixture = fixture()?;
    let mut bytes = std::fs::read(&fixture.bad_file)?;
    bytes.extend_from_slice(
        format!(
            "{{\"id\":\"{}\",\"sequence\":9,\"type\":\"mystery\",\"data\":{{}}}}\n",
            north_conversations::ItemId::generate()
        )
        .as_bytes(),
    );
    std::fs::write(&fixture.bad_file, &bytes)?;
    assert_isolated(&fixture)
}

#[test]
fn altered_sequence_is_corruption() -> Check {
    let fixture = fixture()?;
    mutate(&fixture, "sequence")?;
    assert_isolated(&fixture)
}

#[test]
fn altered_digest_is_corruption() -> Check {
    let fixture = fixture()?;
    mutate(&fixture, "digest")?;
    assert_isolated(&fixture)
}

#[test]
fn invalid_message_payload_is_corruption() -> Check {
    let fixture = fixture()?;
    mutate(&fixture, "role")?;
    assert_isolated(&fixture)
}

#[test]
fn duplicate_record_line_is_corruption() -> Check {
    let fixture = fixture()?;
    mutate(&fixture, "duplicate-line")?;
    assert_isolated(&fixture)
}

#[test]
fn deleted_intermediate_record_is_corruption() -> Check {
    let fixture = fixture()?;
    mutate(&fixture, "missing-line")?;
    assert_isolated(&fixture)
}

#[test]
fn unknown_schema_version_is_unsupported() -> Check {
    let fixture = fixture()?;
    mutate(&fixture, "schema")?;
    let store = store_at(&fixture.dir.path().join("plugin"))?;
    let error = store
        .get(fixture.bad, &wait())
        .expect_err("unsupported version");
    assert!(matches!(
        error,
        StoreError::UnsupportedFormat { version: 99 }
    ));
    Ok(())
}

#[test]
fn extra_file_in_conversation_dir_is_corruption() -> Check {
    let fixture = fixture()?;
    std::fs::write(
        fixture.bad_file.parent().expect("dir").join("notes.txt"),
        "hello",
    )?;
    assert_isolated(&fixture)
}

#[test]
fn missing_successor_file_is_corruption() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, _seg, _item, _op) = create_one(&store, "chain")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let successor = SegmentId::generate();
    store.transition(
        &mut writer,
        north_conversations::TransitionConversation {
            operation_id: north_conversations::OperationId::generate(),
            expected: ContentRevision::new(1),
            successor,
            messages: vec![common::user("seed")],
        },
        &wait(),
    )?;
    drop(writer);
    let successor_file = dir
        .path()
        .join("plugin/data")
        .join(conversation.to_string())
        .join(format!("{successor}.jsonl"));
    std::fs::remove_file(&successor_file)?;
    let error = store
        .get(conversation, &wait())
        .expect_err("missing successor");
    assert!(matches!(error, StoreError::Corrupt(_)));
    Ok(())
}

#[path = "corruption/cases.rs"]
mod cases;
