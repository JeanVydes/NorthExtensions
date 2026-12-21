//! Bounded operator configuration of the loop.
//!
//! The DTOs exist only at the TOML boundary. They convert once into validated
//! [`LoopLimits`]; no model, provider, agent, conversation-backend or sampling
//! setting can appear here because those belong to other owners.

use crate::limits::{InvalidLimit, LoopLimits};
use serde::Deserialize;
use std::io::Read;
use std::num::{NonZeroU32, NonZeroUsize};
use std::path::Path;
use std::time::Duration;

/// Maximum configuration file size.
const CONFIG_BYTES: usize = 64 * 1024;

/// The loop configuration could not be loaded.
#[derive(Debug)]
pub(crate) enum ConfigError {
    /// Reading the file failed.
    Io,
    /// The entry is not a regular file.
    NotRegular,
    /// The file exceeds its bound.
    TooLarge,
    /// The file is not UTF-8.
    NotUtf8,
    /// TOML is syntactically invalid or violates its DTO.
    InvalidDocument,
    /// A field no contract consumes was present.
    UnknownField,
    /// A validated bound was rejected.
    InvalidLimit,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigDocument {
    execution: Option<ExecutionDocument>,
    history: Option<HistoryDocument>,
    inference: Option<InferenceDocument>,
    tools: Option<ToolsDocument>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExecutionDocument {
    max_concurrent_runs: Option<usize>,
    max_inferences: Option<u32>,
    max_tool_calls: Option<u32>,
    timeout_ms: Option<u64>,
    writer_wait_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryDocument {
    page_size: Option<usize>,
    max_messages: Option<usize>,
    max_bytes: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_field_names,
    reason = "field names mirror the documented TOML keys"
)]
struct InferenceDocument {
    max_part_bytes: Option<usize>,
    max_total_bytes: Option<usize>,
    max_parts: Option<usize>,
    max_continuity_bytes: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_field_names,
    reason = "field names mirror the documented TOML keys"
)]
struct ToolsDocument {
    max_output_bytes: Option<usize>,
    max_total_output_bytes: Option<usize>,
    max_output_parts: Option<usize>,
}

fn positive<T>(value: Option<T>, default: usize) -> Result<NonZeroUsize, ConfigError>
where
    T: TryInto<usize>,
{
    let value = match value {
        Some(value) => value.try_into().map_err(|_| ConfigError::InvalidLimit)?,
        None => default,
    };
    NonZeroUsize::new(value).ok_or(ConfigError::InvalidLimit)
}

fn bounded_u32(value: Option<u32>, default: u32) -> Result<NonZeroU32, ConfigError> {
    NonZeroU32::new(value.unwrap_or(default)).ok_or(ConfigError::InvalidLimit)
}

fn millis(value: Option<u64>, default: u64) -> Duration {
    Duration::from_millis(value.unwrap_or(default))
}

impl ConfigDocument {
    fn into_limits(self) -> Result<LoopLimits, ConfigError> {
        let execution = self.execution.unwrap_or(ExecutionDocument {
            max_concurrent_runs: None,
            max_inferences: None,
            max_tool_calls: None,
            timeout_ms: None,
            writer_wait_ms: None,
        });
        let history = self.history.unwrap_or(HistoryDocument {
            page_size: None,
            max_messages: None,
            max_bytes: None,
        });
        let inference = self.inference.unwrap_or(InferenceDocument {
            max_part_bytes: None,
            max_total_bytes: None,
            max_parts: None,
            max_continuity_bytes: None,
        });
        let tools = self.tools.unwrap_or(ToolsDocument {
            max_output_bytes: None,
            max_total_output_bytes: None,
            max_output_parts: None,
        });
        LoopLimits {
            max_concurrent_runs: positive(execution.max_concurrent_runs, 8)?,
            max_inferences: bounded_u32(execution.max_inferences, 32)?,
            max_tool_calls: bounded_u32(execution.max_tool_calls, 64)?,
            timeout: millis(execution.timeout_ms, 300_000),
            writer_wait: millis(execution.writer_wait_ms, 30_000),
            page_size: positive(history.page_size, 64)?,
            max_messages: positive(history.max_messages, 4_096)?,
            max_history_bytes: positive(history.max_bytes, 16 * 1024 * 1024)?,
            max_part_bytes: positive(inference.max_part_bytes, 256 * 1024)?,
            max_total_bytes: positive(inference.max_total_bytes, 4 * 1024 * 1024)?,
            max_parts: positive(inference.max_parts, 256)?,
            max_continuity_bytes: positive(inference.max_continuity_bytes, 1024 * 1024)?,
            max_tool_output_bytes: positive(tools.max_output_bytes, 1024 * 1024)?,
            max_total_tool_output_bytes: positive(
                tools.max_total_output_bytes,
                4 * 1024 * 1024,
            )?,
            max_tool_output_parts: positive(tools.max_output_parts, 128)?,
        }
        .validate()
        .map_err(|InvalidLimit| ConfigError::InvalidLimit)
    }
}

fn decode(text: &str) -> Result<ConfigDocument, ConfigError> {
    let mut unknown = None;
    let deserializer =
        toml::de::Deserializer::parse(text).map_err(|_| ConfigError::InvalidDocument)?;
    let decoded = serde_ignored::deserialize(deserializer, |field| {
        if unknown.is_none() {
            unknown = Some(field.to_string());
        }
    });
    match decoded {
        Ok(document) => match unknown {
            Some(_) => Err(ConfigError::UnknownField),
            None => Ok(document),
        },
        Err(_) => Err(ConfigError::InvalidDocument),
    }
}

/// Loads `config.toml` from the assigned directory, or documented defaults.
pub(crate) fn load(directory: &Path) -> Result<LoopLimits, ConfigError> {
    let path = directory.join("config.toml");
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return ConfigDocument {
                execution: None,
                history: None,
                inference: None,
                tools: None,
            }
            .into_limits();
        }
        Err(_) => return Err(ConfigError::Io),
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(ConfigError::NotRegular);
    }
    let file = std::fs::File::open(&path).map_err(|_| ConfigError::Io)?;
    let mut bytes = Vec::new();
    file.take(u64::try_from(CONFIG_BYTES.saturating_add(1)).unwrap_or(u64::MAX))
        .read_to_end(&mut bytes)
        .map_err(|_| ConfigError::Io)?;
    if bytes.len() > CONFIG_BYTES {
        return Err(ConfigError::TooLarge);
    }
    let text = String::from_utf8(bytes).map_err(|_| ConfigError::NotUtf8)?;
    decode(&text)?.into_limits()
}
