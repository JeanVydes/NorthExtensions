//! Plugin directory configuration, the only TOML boundary of the backend.

use north_conversations::{BackendFailure, InvalidInput, StorageOperation, StoreError};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::Path;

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
    /// Returns `InvalidInput` for out-of-range or inconsistent bounds.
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
            Err(StoreError::InvalidInput(InvalidInput::InvalidRevision))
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

fn backend_failure(operation: StorageOperation, source: std::io::Error) -> StoreError {
    StoreError::Backend(BackendFailure {
        operation,
        source: Box::new(source),
    })
}

/// Reads and validates `config.toml` from a plugin directory.
///
/// # Errors
///
/// Returns a backend or invalid-input error; never invents defaults for an
/// existing but invalid file.
pub fn read_config(plugin_directory: &Path) -> Result<PluginConfig, StoreError> {
    let path = plugin_directory.join("config.toml");
    let text = std::fs::read_to_string(&path)
        .map_err(|error| backend_failure(StorageOperation::Read, error))?;
    let wire: PluginConfigWire = toml::from_str(&text)
        .map_err(|_| StoreError::InvalidInput(InvalidInput::InvalidRevision))?;
    let storage = StorageConfig {
        backend: StorageBackend::Jsonl,
        max_record_bytes: NonZeroUsize::new(wire.storage.max_record_bytes as usize)
            .ok_or(StoreError::InvalidInput(InvalidInput::InvalidRevision))?,
        max_transaction_bytes: NonZeroUsize::new(
            usize::try_from(wire.storage.max_transaction_bytes.get()).unwrap_or(usize::MAX),
        )
        .ok_or(StoreError::InvalidInput(InvalidInput::InvalidRevision))?,
        max_segment_records: NonZeroU64::new(wire.storage.max_segment_records.get())
            .ok_or(StoreError::InvalidInput(InvalidInput::InvalidRevision))?,
    };
    storage.validate()?;
    Ok(PluginConfig { storage })
}

/// Writes the default configuration only when none exists.
///
/// # Errors
///
/// Returns a backend error when the file cannot be created exclusively.
pub fn initialize_config(plugin_directory: &Path) -> Result<(), StoreError> {
    std::fs::create_dir_all(plugin_directory)
        .map_err(|error| backend_failure(StorageOperation::Write, error))?;
    let wire = PluginConfigWire {
        storage: StorageConfigWire {
            backend: StorageBackendWire::Jsonl,
            max_record_bytes: 67_108_864,
            max_transaction_bytes: nonzero_u64(134_217_728),
            max_segment_records: nonzero_u64(1_000_000),
        },
    };
    let text = toml::to_string(&wire)
        .map_err(|_| StoreError::InvalidInput(InvalidInput::InvalidRevision))?;
    let path = plugin_directory.join("config.toml");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = match options.open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(error) => return Err(backend_failure(StorageOperation::Write, error)),
    };
    file.write_all(text.as_bytes())
        .map_err(|error| backend_failure(StorageOperation::Write, error))?;
    file.sync_all()
        .map_err(|error| backend_failure(StorageOperation::Synchronize, error))?;
    Ok(())
}
