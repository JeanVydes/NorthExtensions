//! Previously persisted JSONL histories reopen unchanged.
#![cfg(feature = "jsonl")]

use north_conversations::storage::jsonl::JsonlStore;
use north_conversations::{ConversationId, ConversationStore, PageLimit, ReadRequest, Wait};
use std::fs;
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn wait() -> Wait {
    Wait::new(Duration::from_secs(30))
}

#[test]
fn legacy_history_reopens_without_migration_or_rewrite() -> Check {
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

    let info = store
        .get(id, &wait())?
        .ok_or("legacy conversation must be readable")?;
    assert_eq!(info.metadata.conversation_id, id);
    assert_eq!(info.metadata.name.as_str(), "legacy");
    let head = store.head(id, &wait())?.ok_or("legacy head")?;
    let page = store.read(
        ReadRequest {
            snapshot: head,
            after: None,
            limit: PageLimit::new(10)?,
        },
        &wait(),
    )?;
    let texts: Vec<String> = page
        .entries
        .iter()
        .map(|entry| entry.message.text())
        .collect();
    assert_eq!(
        texts,
        vec!["legacy persisted message", "legacy second message"]
    );

    // The stored bytes are untouched: no migration or rewriting.
    let original = fs::read_to_string(
        source
            .join("data")
            .join(&expected)
            .join(format!("{expected}.jsonl")),
    )?;
    let reopened = fs::read_to_string(
        plugin
            .join("data")
            .join(&expected)
            .join(format!("{expected}.jsonl")),
    )?;
    assert_eq!(original, reopened);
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
