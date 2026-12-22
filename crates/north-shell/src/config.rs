//! Strict typed configuration for `north-shell`, mapping execution and output
//! bounds directly into [`norte_tools::ShellLimits`] so limits have a single
//! source of truth.

use norte_tools::ShellLimits;
use north_extension_api::ExtensionError;
use serde::Deserialize;
use std::path::Path;
use std::time::Duration;

const MAX_CONFIG_BYTES: u64 = 64 * 1024;

/// Validated runtime configuration for the Shell extension.
#[derive(Clone, Debug)]
pub(crate) struct ShellConfig {
    pub(crate) limits: ShellLimits,
    pub(crate) max_concurrent_processes: usize,
    pub(crate) max_retained_results: usize,
    pub(crate) retention: Duration,
    pub(crate) max_retained_output_bytes: usize,
    pub(crate) background_enabled: bool,
    pub(crate) notify_on_completion: bool,
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            limits: ShellLimits::default(),
            max_concurrent_processes: 8,
            max_retained_results: 256,
            retention: Duration::from_secs(3600),
            max_retained_output_bytes: 8 * 1024 * 1024,
            background_enabled: true,
            notify_on_completion: true,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    execution: RawExecution,
    #[serde(default)]
    output: RawOutput,
    #[serde(default)]
    jobs: RawJobs,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawExecution {
    default_timeout_ms: Option<u64>,
    max_timeout_ms: Option<u64>,
    allow_indefinite: Option<bool>,
    termination_grace_ms: Option<u64>,
    drain_timeout_ms: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
#[expect(
    clippy::struct_field_names,
    reason = "TOML configuration keys explicitly carry the _bytes unit suffix"
)]
struct RawOutput {
    max_capture_bytes: Option<usize>,
    max_model_bytes: Option<usize>,
    tail_bytes: Option<usize>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawJobs {
    max_concurrent_processes: Option<usize>,
    max_retained_results: Option<usize>,
    retention_seconds: Option<u64>,
    max_retained_output_bytes: Option<usize>,
    background_enabled: Option<bool>,
    notify_on_completion: Option<bool>,
}

/// Loads and validates optional `<directory>/config.toml`.
///
/// Missing config uses defaults without requiring a writable directory.
/// Non-regular files, files over 64 KiB, invalid UTF-8, unknown fields, zero
/// bounds, and inverted cross-field limits fail initialization explicitly.
pub(crate) async fn load(directory: &Path) -> Result<ShellConfig, ExtensionError> {
    let path = directory.join("config.toml");
    let meta = match tokio::fs::symlink_metadata(&path).await {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ShellConfig::default());
        }
        Err(err) => {
            return Err(ExtensionError::message(format!(
                "shell config metadata failed: {err}"
            )));
        }
    };
    if !meta.file_type().is_file() {
        return Err(ExtensionError::message(
            "shell config.toml must be a regular file",
        ));
    }
    if meta.len() > MAX_CONFIG_BYTES {
        return Err(ExtensionError::message(
            "shell config.toml exceeds 64 KiB limit",
        ));
    }
    let text = tokio::fs::read_to_string(&path)
        .await
        .map_err(|err| ExtensionError::message(format!("shell config read failed: {err}")))?;
    parse(&text)
}

pub(crate) fn parse(text: &str) -> Result<ShellConfig, ExtensionError> {
    let deserializer = toml::Deserializer::parse(text)
        .map_err(|err| ExtensionError::message(format!("invalid shell config TOML: {err}")))?;
    let mut ignored = Vec::new();
    let raw: RawConfig = serde_ignored::deserialize(deserializer, |path| {
        ignored.push(path.to_string());
    })
    .map_err(|err| ExtensionError::message(format!("invalid shell config: {err}")))?;
    if !ignored.is_empty() {
        return Err(ExtensionError::message(format!(
            "unknown shell config fields: {}",
            ignored.join(", ")
        )));
    }
    build(&raw)
}

fn positive_u64(value: u64, name: &str) -> Result<u64, ExtensionError> {
    if value == 0 {
        return Err(ExtensionError::message(format!("{name} must be positive")));
    }
    Ok(value)
}

fn positive_usize(value: usize, name: &str) -> Result<usize, ExtensionError> {
    if value == 0 {
        return Err(ExtensionError::message(format!("{name} must be positive")));
    }
    Ok(value)
}

fn build(raw: &RawConfig) -> Result<ShellConfig, ExtensionError> {
    let defaults = ShellConfig::default();
    let mut limits = defaults.limits;
    if let Some(ms) = raw.execution.default_timeout_ms {
        limits.default_timeout = Duration::from_millis(positive_u64(ms, "default_timeout_ms")?);
    }
    if let Some(ms) = raw.execution.max_timeout_ms {
        limits.max_timeout = Duration::from_millis(positive_u64(ms, "max_timeout_ms")?);
    }
    if let Some(allow) = raw.execution.allow_indefinite {
        limits.allow_indefinite = allow;
    }
    if let Some(ms) = raw.execution.termination_grace_ms {
        limits.grace = Duration::from_millis(positive_u64(ms, "termination_grace_ms")?);
    }
    if let Some(ms) = raw.execution.drain_timeout_ms {
        limits.drain = Duration::from_millis(positive_u64(ms, "drain_timeout_ms")?);
    }
    if let Some(bytes) = raw.output.max_capture_bytes {
        limits.max_output_bytes = positive_usize(bytes, "max_capture_bytes")?;
    }
    if let Some(bytes) = raw.output.max_model_bytes {
        limits.max_model_bytes = positive_usize(bytes, "max_model_bytes")?;
    }
    if let Some(bytes) = raw.output.tail_bytes {
        limits.tail_bytes = positive_usize(bytes, "tail_bytes")?;
    }
    if limits.default_timeout > limits.max_timeout {
        return Err(ExtensionError::message(
            "default_timeout_ms must not exceed max_timeout_ms",
        ));
    }
    if limits.max_model_bytes > limits.max_output_bytes {
        return Err(ExtensionError::message(
            "max_model_bytes must not exceed max_capture_bytes",
        ));
    }
    let config = ShellConfig {
        limits,
        max_concurrent_processes: positive_usize(
            raw.jobs
                .max_concurrent_processes
                .unwrap_or(defaults.max_concurrent_processes),
            "max_concurrent_processes",
        )?,
        max_retained_results: positive_usize(
            raw.jobs
                .max_retained_results
                .unwrap_or(defaults.max_retained_results),
            "max_retained_results",
        )?,
        retention: Duration::from_secs(positive_u64(
            raw.jobs
                .retention_seconds
                .unwrap_or(defaults.retention.as_secs()),
            "retention_seconds",
        )?),
        max_retained_output_bytes: positive_usize(
            raw.jobs
                .max_retained_output_bytes
                .unwrap_or(defaults.max_retained_output_bytes),
            "max_retained_output_bytes",
        )?,
        background_enabled: raw
            .jobs
            .background_enabled
            .unwrap_or(defaults.background_enabled),
        notify_on_completion: raw
            .jobs
            .notify_on_completion
            .unwrap_or(defaults.notify_on_completion),
    };
    Ok(config)
}
