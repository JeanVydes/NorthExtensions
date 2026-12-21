//! Pre-provenance format v1 conversations are rejected without rewriting bytes.
#![cfg(feature = "jsonl")]

use north_conversations::storage::jsonl::JsonlStore;
use north_conversations::{ConversationId, ConversationStore, StoreError, Wait};
use std::fs;
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn wait() -> Wait {
    Wait::new(Duration::from_secs(30))
}

#[test]
fn pre_provenance_v1_history_is_rejected_without_rewrite() -> Check {
    let dir = tempfile::tempdir()?;
    let plugin = dir.path().join("plugin");
    let source = Path::new("tests/fixtures/legacy-v1");
    copy(
        Path::new(&format!("{}/data", source.display())),
        &plugin.join("data"),
    )?;
    let expected = fs::read_to_string(source.join("EXPECTED_ID"))?
        .trim()
        .to_owned();
    let id = ConversationId::from_str(&expected)?;

    north_conversations::initialize_config(&plugin)?;
    let config = north_conversations::read_config(&plugin)?;
    let store = JsonlStore::open(&plugin, config.storage)?;

    let error = store
        .get(id, &wait())
        .expect_err("v1 without mandatory provenance must be rejected");
    assert!(matches!(
        error,
        StoreError::UnsupportedFormat { version: 1 }
    ));
    let head = store
        .head(id, &wait())
        .expect_err("v1 head must be rejected");
    assert!(matches!(head, StoreError::UnsupportedFormat { version: 1 }));

    // The stored bytes are untouched: no migration, deletion or rewriting.
    let original = fs::read_to_string(
        source
            .join("data")
            .join(&expected)
            .join(format!("{expected}.jsonl")),
    )?;
    let untouched = fs::read_to_string(
        plugin
            .join("data")
            .join(&expected)
            .join(format!("{expected}.jsonl")),
    )?;
    assert_eq!(original, untouched);
    Ok(())
}

fn copy(source: &Path, target: &Path) -> Check {
    fs::create_dir_all(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let path = entry.path();
        let dest = target.join(entry.file_name());
        if path.is_dir() {
            copy(&path, &dest)?;
        } else {
            fs::copy(&path, &dest)?;
        }
    }
    Ok(())
}
