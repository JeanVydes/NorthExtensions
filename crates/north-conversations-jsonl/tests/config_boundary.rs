//! Bounded, non-following and concurrent plugin configuration boundaries.

use std::fs;
use std::io::Write;
use std::os::unix::fs::FileTypeExt;
use std::path::Path;
use std::sync::{Arc, Barrier};
use std::thread;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn plugin() -> Check<(tempfile::TempDir, std::path::PathBuf)> {
    let dir = tempfile::tempdir()?;
    let plugin = dir.path().join("plugin");
    fs::create_dir(&plugin)?;
    Ok((dir, plugin))
}

fn valid_config() -> &'static str {
    "[storage]\nbackend = \"jsonl\"\nmax_record_bytes = 67108864\nmax_transaction_bytes = 134217728\nmax_segment_records = 1000000\n"
}

#[test]
fn rejects_invalid_utf8_toml_and_oversized_files() -> Check {
    let (_tmp, plugin) = plugin()?;
    let path = plugin.join("config.toml");
    fs::write(&path, b"[storage]\nbackend = \"jsonl\"\n\xff\xfe")?;
    assert!(north_conversations_jsonl::read_config(&plugin).is_err());
    fs::write(&path, "not = toml =")?;
    assert!(north_conversations_jsonl::read_config(&plugin).is_err());
    let mut oversized = valid_config().as_bytes().to_vec();
    oversized.resize(64 * 1024 + 1, b' ');
    fs::write(&path, &oversized)?;
    assert!(north_conversations_jsonl::read_config(&plugin).is_err());
    fs::write(&path, valid_config())?;
    assert!(north_conversations_jsonl::read_config(&plugin).is_ok());
    Ok(())
}

#[test]
fn rejects_symlinks_directories_and_fifos_without_blocking() -> Check {
    let (_tmp, plugin) = plugin()?;
    let path = plugin.join("config.toml");
    let target = plugin.join("real.toml");
    fs::write(&target, valid_config())?;
    std::os::unix::fs::symlink(&target, &path)?;
    assert!(north_conversations_jsonl::read_config(&plugin).is_err());
    fs::remove_file(&path)?;

    fs::create_dir(&path)?;
    assert!(north_conversations_jsonl::read_config(&plugin).is_err());
    fs::remove_dir(&path)?;

    let status = std::process::Command::new("mkfifo").arg(&path).status()?;
    assert!(status.success());
    assert!(fs::symlink_metadata(&path)?.file_type().is_fifo());
    assert!(north_conversations_jsonl::read_config(&plugin).is_err());
    fs::remove_file(&path)?;
    Ok(())
}

#[test]
fn concurrent_initialization_publishes_one_valid_configuration() -> Check {
    let (_tmp, plugin) = plugin()?;
    let barrier = Arc::new(Barrier::new(8));
    let mut handles = Vec::new();
    for _ in 0..8 {
        let plugin = plugin.clone();
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || -> Result<(), String> {
            barrier.wait();
            north_conversations_jsonl::initialize_config(&plugin).map_err(|error| error.to_string())
        }));
    }
    for handle in handles {
        handle
            .join()
            .map_err(|_| "thread panicked")?
            .map_err(|error| format!("initialization failed: {error}"))?;
    }
    let config = north_conversations_jsonl::read_config(&plugin)?;
    assert_eq!(config.storage.max_record_bytes.get(), 67_108_864);
    let mut entries: Vec<String> = fs::read_dir(&plugin)?
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(
        entries,
        vec!["config.toml".to_owned()],
        "no staging leftovers"
    );
    Ok(())
}

#[test]
fn initialization_never_replaces_an_invalid_existing_file() -> Check {
    let (_tmp, plugin) = plugin()?;
    let path = plugin.join("config.toml");
    let invalid = "[storage]\nbackend = \"jsonl\"\n";
    fs::write(&path, invalid)?;
    north_conversations_jsonl::initialize_config(&plugin)?;
    assert_eq!(fs::read_to_string(&path)?, invalid);
    assert!(north_conversations_jsonl::read_config(&plugin).is_err());
    Ok(())
}

#[test]
fn staging_is_private_and_removed() -> Check {
    let (_tmp, plugin) = plugin()?;
    north_conversations_jsonl::initialize_config(&plugin)?;
    let names: Vec<String> = fs::read_dir(&plugin)?
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["config.toml".to_owned()]);
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(plugin.join("config.toml"))?;
    file.write_all(b"\nextra = 1\n")?;
    assert!(north_conversations_jsonl::read_config(&plugin).is_err());
    let _ = Path::new(&plugin);
    Ok(())
}

#[test]
fn stale_staging_files_do_not_block_initialization() -> Check {
    let (_tmp, plugin) = plugin()?;
    fs::write(plugin.join(".config.toml.12345.0.tmp"), "stale")?;
    north_conversations_jsonl::initialize_config(&plugin)?;
    let config = north_conversations_jsonl::read_config(&plugin)?;
    assert_eq!(config.storage.max_record_bytes.get(), 67_108_864);
    Ok(())
}
