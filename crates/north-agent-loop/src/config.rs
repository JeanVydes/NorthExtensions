//! Bounded operator configuration of the loop.
//!
//! The DTOs exist only at the TOML boundary. They convert once into validated
//! [`LoopConfig`] (`LoopLimits` + fail-closed `AuthorityPolicy`); no model,
//! provider, agent, conversation-backend or sampling setting can appear here
//! because those belong to other owners.

use crate::limits::{AuthorityPolicy, ConversationGrant, InvalidLimit, LoopLimits};
use north_conversations::ConversationId;
use north_extension_api::ExtensionId;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::num::{NonZeroU32, NonZeroUsize};
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

/// Maximum configuration file size.
const CONFIG_BYTES: usize = 64 * 1024;
/// Maximum number of authority entries per configuration file.
const MAX_AUTHORITY_ENTRIES: usize = 256;

/// Validated runtime configuration loaded once at extension initialization.
#[derive(Clone, Debug)]
pub(crate) struct LoopConfig {
    pub(crate) limits: LoopLimits,
    pub(crate) authority: AuthorityPolicy,
}

/// The loop configuration could not be loaded.
#[derive(Debug)]
pub(crate) enum ConfigError {
    Io,
    NotRegular,
    TooLarge,
    NotUtf8,
    InvalidDocument,
    UnknownField,
    InvalidLimit,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigDocument {
    execution: Option<ExecutionDocument>,
    history: Option<HistoryDocument>,
    inference: Option<InferenceDocument>,
    tools: Option<ToolsDocument>,
    queue: Option<QueueDocument>,
    observation: Option<ObservationDocument>,
    retry: Option<RetryDocument>,
    authority: Option<AuthorityDocument>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExecutionDocument {
    max_concurrent_runs: Option<usize>,
    max_inferences: Option<u32>,
    max_tool_calls: Option<u32>,
    timeout_ms: Option<u64>,
    writer_wait_ms: Option<u64>,
    settlement_timeout_ms: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryDocument {
    page_size: Option<usize>,
    max_messages: Option<usize>,
    max_bytes: Option<usize>,
}

#[derive(Default, Deserialize)]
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

#[derive(Default, Deserialize)]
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

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct QueueDocument {
    max_pending_per_conversation: Option<usize>,
    max_total_pending: Option<usize>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(clippy::struct_field_names, reason = "keys mirror TOML schema")]
struct ObservationDocument {
    max_retained_executions: Option<usize>,
    max_events_per_execution: Option<usize>,
    max_bytes: Option<usize>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RetryDocument {
    max_retries: Option<u32>,
    base_delay_ms: Option<u64>,
    max_delay_ms: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthorityDocument {
    #[serde(default)]
    interactive_extensions: Vec<String>,
    #[serde(default)]
    external_inputs: Vec<ExternalGrantDocument>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExternalGrantDocument {
    extension: String,
    #[serde(default)]
    all_conversations: bool,
    #[serde(default)]
    conversations: Vec<String>,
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

impl AuthorityDocument {
    fn into_policy(self) -> Result<AuthorityPolicy, ConfigError> {
        if self.interactive_extensions.len() > MAX_AUTHORITY_ENTRIES
            || self.external_inputs.len() > MAX_AUTHORITY_ENTRIES
        {
            return Err(ConfigError::InvalidLimit);
        }
        let mut interactive_extensions = BTreeSet::new();
        for raw in self.interactive_extensions {
            let id = ExtensionId::new(raw).map_err(|_| ConfigError::InvalidDocument)?;
            if !interactive_extensions.insert(id) {
                return Err(ConfigError::InvalidDocument);
            }
        }
        let mut external_inputs = BTreeMap::new();
        for grant in self.external_inputs {
            let ext =
                ExtensionId::new(grant.extension).map_err(|_| ConfigError::InvalidDocument)?;
            if external_inputs.contains_key(&ext) {
                return Err(ConfigError::InvalidDocument);
            }
            let scope = if grant.all_conversations {
                if !grant.conversations.is_empty() {
                    return Err(ConfigError::InvalidDocument);
                }
                ConversationGrant::All
            } else {
                if grant.conversations.is_empty()
                    || grant.conversations.len() > MAX_AUTHORITY_ENTRIES
                {
                    return Err(ConfigError::InvalidDocument);
                }
                let mut allowed = BTreeSet::new();
                for raw in grant.conversations {
                    let conv =
                        ConversationId::from_str(&raw).map_err(|_| ConfigError::InvalidDocument)?;
                    allowed.insert(conv);
                }
                ConversationGrant::Specific(allowed)
            };
            external_inputs.insert(ext, scope);
        }
        Ok(AuthorityPolicy {
            interactive_extensions,
            external_inputs,
        })
    }
}

impl ConfigDocument {
    fn into_config(self) -> Result<LoopConfig, ConfigError> {
        let execution = self.execution.unwrap_or_default();
        let history = self.history.unwrap_or_default();
        let inference = self.inference.unwrap_or_default();
        let tools = self.tools.unwrap_or_default();
        let queue = self.queue.unwrap_or_default();
        let observation = self.observation.unwrap_or_default();
        let retry = self.retry.unwrap_or_default();
        let authority = self.authority.unwrap_or_default().into_policy()?;
        let writer_wait = millis(execution.writer_wait_ms, 30_000);
        let default_settlement = writer_wait.min(Duration::from_secs(10));
        let settlement_timeout = execution
            .settlement_timeout_ms
            .map_or(default_settlement, Duration::from_millis);
        let limits = LoopLimits {
            max_concurrent_runs: positive(execution.max_concurrent_runs, 8)?,
            max_inferences: bounded_u32(execution.max_inferences, 32)?,
            max_tool_calls: bounded_u32(execution.max_tool_calls, 64)?,
            timeout: millis(execution.timeout_ms, 300_000),
            writer_wait,
            settlement_timeout,
            page_size: positive(history.page_size, 64)?,
            max_messages: positive(history.max_messages, 4_096)?,
            max_history_bytes: positive(history.max_bytes, 16 * 1024 * 1024)?,
            max_part_bytes: positive(inference.max_part_bytes, 256 * 1024)?,
            max_total_bytes: positive(inference.max_total_bytes, 4 * 1024 * 1024)?,
            max_parts: positive(inference.max_parts, 256)?,
            max_continuity_bytes: positive(inference.max_continuity_bytes, 1024 * 1024)?,
            max_tool_output_bytes: positive(tools.max_output_bytes, 1024 * 1024)?,
            max_total_tool_output_bytes: positive(tools.max_total_output_bytes, 4 * 1024 * 1024)?,
            max_tool_output_parts: positive(tools.max_output_parts, 128)?,
            max_pending_per_conversation: positive(queue.max_pending_per_conversation, 32)?,
            max_total_pending: positive(queue.max_total_pending, 512)?,
            max_retained_executions: positive(observation.max_retained_executions, 256)?,
            max_observations_per_execution: positive(observation.max_events_per_execution, 512)?,
            max_observation_bytes: positive(observation.max_bytes, 512 * 1024)?,
            max_retries: retry.max_retries.unwrap_or(3),
            retry_base_delay: millis(retry.base_delay_ms, 1_000),
            retry_max_delay: millis(retry.max_delay_ms, 30_000),
        }
        .validate()
        .map_err(|InvalidLimit| ConfigError::InvalidLimit)?;
        Ok(LoopConfig { limits, authority })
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
pub(crate) fn load(directory: &Path) -> Result<LoopConfig, ConfigError> {
    let path = directory.join("config.toml");
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return ConfigDocument::default().into_config();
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
    decode(&text)?.into_config()
}
