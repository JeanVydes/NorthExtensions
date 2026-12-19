//! TOML configuration boundary regressions.

#[path = "common/mod.rs"]
mod common;

use common::Check;
use north_conversations::StoreError;

#[test]
fn config_initialize_read_and_validation() -> Check {
    let dir = tempfile::tempdir()?;
    let plugin = dir.path().join("plugin");
    north_conversations_jsonl::initialize_config(&plugin)?;
    let first = std::fs::read_to_string(plugin.join("config.toml"))?;
    north_conversations_jsonl::initialize_config(&plugin)?;
    assert_eq!(
        std::fs::read_to_string(plugin.join("config.toml"))?,
        first,
        "initialize must not overwrite"
    );
    let config = north_conversations_jsonl::read_config(&plugin)?;
    assert_eq!(config.storage.max_record_bytes.get(), 67_108_864);
    assert_eq!(config.storage.max_transaction_bytes.get(), 134_217_728);

    std::fs::write(
        plugin.join("config.toml"),
        "[storage]\nbackend = \"sqlite\"\nmax_record_bytes = 67108864\nmax_transaction_bytes = 134217728\nmax_segment_records = 1000000\n",
    )?;
    assert!(matches!(
        north_conversations_jsonl::read_config(&plugin),
        Err(StoreError::InvalidConfig)
    ));

    std::fs::write(
        plugin.join("config.toml"),
        "[storage]\nbackend = \"jsonl\"\nmax_record_bytes = 67108864\nmax_transaction_bytes = 134217728\nmax_segment_records = 1000000\nunknown = true\n",
    )?;
    assert!(matches!(
        north_conversations_jsonl::read_config(&plugin),
        Err(StoreError::InvalidConfig)
    ));

    std::fs::write(
        plugin.join("config.toml"),
        "[storage]\nbackend = \"jsonl\"\nmax_record_bytes = 1024\nmax_transaction_bytes = 134217728\nmax_segment_records = 1000000\n",
    )?;
    assert!(
        matches!(
            north_conversations_jsonl::read_config(&plugin),
            Err(StoreError::InvalidConfig)
        ),
        "below-minimum record bound rejected"
    );
    Ok(())
}
