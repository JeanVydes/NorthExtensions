//! Plugin directory configuration, the only TOML boundary of the backend.

use crate::error::{StorageOperation, StoreError};
use crate::storage::jsonl::filesystem::{backend, ensure_dir, ensure_plain_file};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Write};
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Largest accepted plugin configuration file.
pub const MAX_CONFIG_BYTES: usize = 64 * 1024;

/// Root plugin configuration file content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginConfig {
    /// Storage section.
    pub storage: StorageConfig,
}

/// Physical storage settings selected by composition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageConfig {
    /// Backend kind; only JSONL exists in this increment.
    pub backend: StorageBackend,
    /// Maximum serialized bytes of one record, with its LF delimiter.
    pub max_record_bytes: NonZeroUsize,
    /// Maximum serialized bytes of one transaction's records.
    pub max_transaction_bytes: NonZeroUsize,
    /// Maximum records in one segment file.
    pub max_segment_records: NonZeroU64,
}

/// Implemented storage backend kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StorageBackend {
    /// Append-only JSONL segment files.
    Jsonl,
}

const MIN_RECORD_BYTES: usize = 1024 * 1024;
const MAX_RECORD_BYTES: usize = 1024 * 1024 * 1024;
const MAX_TRANSACTION_BYTES: usize = 2 * 1024 * 1024 * 1024;
const MIN_SEGMENT_RECORDS: u64 = 16;
const MAX_SEGMENT_RECORDS: u64 = 1_000_000;

fn nonzero_usize(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).unwrap_or(NonZeroUsize::MIN)
}

fn nonzero_u64(value: u64) -> NonZeroU64 {
    NonZeroU64::new(value).unwrap_or(NonZeroU64::MIN)
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            backend: StorageBackend::Jsonl,
            max_record_bytes: nonzero_usize(67_108_864),
            max_transaction_bytes: nonzero_usize(134_217_728),
            max_segment_records: nonzero_u64(1_000_000),
        }
    }
}

impl StorageConfig {
    /// Validates configured bounds.
    ///
    /// # Errors
    ///
    /// Returns `InvalidConfig` for out-of-range or inconsistent bounds.
    pub fn validate(&self) -> Result<(), StoreError> {
        let record = self.max_record_bytes.get();
        let transaction = self.max_transaction_bytes.get();
        let segments = self.max_segment_records.get();
        let valid = (MIN_RECORD_BYTES..=MAX_RECORD_BYTES).contains(&record)
            && transaction >= record
            && transaction <= MAX_TRANSACTION_BYTES
            && (MIN_SEGMENT_RECORDS..=MAX_SEGMENT_RECORDS).contains(&segments);
        if valid {
            Ok(())
        } else {
            Err(StoreError::InvalidConfig)
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PluginConfigWire {
    storage: StorageConfigWire,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum StorageBackendWire {
    Jsonl,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StorageConfigWire {
    backend: StorageBackendWire,
    max_record_bytes: usize,
    max_transaction_bytes: NonZeroU64,
    max_segment_records: NonZeroU64,
}

impl PluginConfigWire {
    fn domain(self) -> Result<PluginConfig, StoreError> {
        let StorageBackendWire::Jsonl = self.storage.backend;
        let storage = StorageConfig {
            backend: StorageBackend::Jsonl,
            max_record_bytes: NonZeroUsize::new(self.storage.max_record_bytes)
                .ok_or(StoreError::InvalidConfig)?,
            max_transaction_bytes: NonZeroUsize::new(
                usize::try_from(self.storage.max_transaction_bytes.get())
                    .map_err(|_| StoreError::InvalidConfig)?,
            )
            .ok_or(StoreError::InvalidConfig)?,
            max_segment_records: self.storage.max_segment_records,
        };
        storage.validate()?;
        Ok(PluginConfig { storage })
    }
}

/// Reads one regular configuration file without following links, bounded
/// during consumption, and rejects invalid UTF-8.
fn read_regular_bounded(path: &Path) -> Result<Vec<u8>, StoreError> {
    ensure_plain_file(path)?;
    let file = File::open(path).map_err(|error| backend(StorageOperation::Read, error))?;
    let mut bytes: Vec<u8> = Vec::new();
    let bound = u64::try_from(MAX_CONFIG_BYTES)
        .map_err(|_| StoreError::InvalidConfig)?
        .saturating_add(1);
    file.take(bound)
        .read_to_end(&mut bytes)
        .map_err(|error| backend(StorageOperation::Read, error))?;
    if bytes.len() > MAX_CONFIG_BYTES {
        return Err(StoreError::InvalidConfig);
    }
    Ok(bytes)
}

/// Reads and validates `config.toml` from a plugin directory.
///
/// # Errors
///
/// Returns a backend or invalid-input error; never invents defaults for an
/// existing but invalid file.
pub fn read_config(plugin_directory: &Path) -> Result<PluginConfig, StoreError> {
    let path = plugin_directory.join("config.toml");
    let bytes = read_regular_bounded(&path)?;
    let text = String::from_utf8(bytes).map_err(|_| StoreError::InvalidConfig)?;
    let wire: PluginConfigWire = toml::from_str(&text).map_err(|_| StoreError::InvalidConfig)?;
    wire.domain()
}

static STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Publishes the default configuration only when none exists.
///
/// The typed document is written to a unique private staging file, synced,
/// and published by hard link so an existing file is never truncated or
/// overwritten by concurrent initialization.
///
/// # Errors
///
/// Returns a backend error when the directory or file cannot be prepared.
pub fn initialize_config(plugin_directory: &Path) -> Result<(), StoreError> {
    ensure_dir(plugin_directory)?;
    let path = plugin_directory.join("config.toml");
    if path.exists() {
        return Ok(());
    }
    let wire = PluginConfigWire {
        storage: StorageConfigWire {
            backend: StorageBackendWire::Jsonl,
            max_record_bytes: 67_108_864,
            max_transaction_bytes: nonzero_u64(134_217_728),
            max_segment_records: nonzero_u64(1_000_000),
        },
    };
    let text = toml::to_string(&wire).map_err(|_| StoreError::InvalidConfig)?;
    let counter = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
    let staging =
        plugin_directory.join(format!(".config.toml.{}.{counter}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = match options.open(&staging) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(backend(StorageOperation::Write, error));
        }
        Err(error) => return Err(backend(StorageOperation::Write, error)),
    };
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = written {
        let _ = std::fs::remove_file(&staging);
        return Err(backend(StorageOperation::Synchronize, error));
    }
    let published = match std::fs::hard_link(&staging, &path) {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(error) => {
            let _ = std::fs::remove_file(&staging);
            return Err(backend(StorageOperation::Write, error));
        }
    };
    let _ = std::fs::remove_file(&staging);
    if published && let Ok(directory) = File::open(plugin_directory) {
        let _ = directory.sync_all();
    }
    Ok(())
}
