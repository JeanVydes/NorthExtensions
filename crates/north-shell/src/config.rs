//! Strict typed configuration for `north-shell`, mapping execution and output
//! bounds directly into [`norte_tools::ShellLimits`] with explicit ceilings.

#[path = "config_pty.rs"]
mod pty;

use norte_tools::ShellLimits;
use north_extension_api::ExtensionError;
use serde::Deserialize;
use std::path::Path;
use std::time::Duration;

const MAX_CONFIG_BYTES: u64 = 64 * 1024;
const MAX_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1000;
const MAX_GRACE_MS: u64 = 60 * 1000;
const MAX_CAPTURE_BYTES: usize = 16 * 1024 * 1024;
/// Kept strictly under the Agent Loop's 4 MiB external input ceiling so
/// completion notifications carrying both stdout and stderr fit.
const MAX_MODEL_BYTES: usize = 1024 * 1024;
const MAX_CONCURRENT_PROCESSES: usize = 64;
const MAX_RETAINED_RESULTS: usize = 4096;
const MAX_RETENTION_SECONDS: u64 = 7 * 24 * 60 * 60;
const MAX_RETAINED_OUTPUT_BYTES: usize = 64 * 1024 * 1024;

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
    #[serde(default)]
    pty: pty::RawPty,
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
    let raw: RawConfig = toml::from_str(text)
        .map_err(|err| ExtensionError::message(format!("invalid shell config: {err}")))?;
    build(&raw)
}

fn bounded_u64(value: u64, max: u64, name: &str) -> Result<u64, ExtensionError> {
    if value == 0 || value > max {
        return Err(ExtensionError::message(format!(
            "{name} must be in 1..={max}"
        )));
    }
    Ok(value)
}

fn bounded_usize(value: usize, max: usize, name: &str) -> Result<usize, ExtensionError> {
    if value == 0 || value > max {
        return Err(ExtensionError::message(format!(
            "{name} must be in 1..={max}"
        )));
    }
    Ok(value)
}

fn build(raw: &RawConfig) -> Result<ShellConfig, ExtensionError> {
    let defaults = ShellConfig::default();
    let mut limits = defaults.limits;
    if let Some(ms) = raw.execution.default_timeout_ms {
        limits.default_timeout =
            Duration::from_millis(bounded_u64(ms, MAX_TIMEOUT_MS, "default_timeout_ms")?);
    }
    if let Some(ms) = raw.execution.max_timeout_ms {
        limits.max_timeout =
            Duration::from_millis(bounded_u64(ms, MAX_TIMEOUT_MS, "max_timeout_ms")?);
    }
    if let Some(allow) = raw.execution.allow_indefinite {
        limits.allow_indefinite = allow;
    }
    if let Some(ms) = raw.execution.termination_grace_ms {
        limits.grace =
            Duration::from_millis(bounded_u64(ms, MAX_GRACE_MS, "termination_grace_ms")?);
    }
    if let Some(ms) = raw.execution.drain_timeout_ms {
        limits.drain = Duration::from_millis(bounded_u64(ms, MAX_GRACE_MS, "drain_timeout_ms")?);
    }
    if let Some(bytes) = raw.output.max_capture_bytes {
        limits.max_output_bytes = bounded_usize(bytes, MAX_CAPTURE_BYTES, "max_capture_bytes")?;
    }
    if let Some(bytes) = raw.output.max_model_bytes {
        limits.max_model_bytes = bounded_usize(bytes, MAX_MODEL_BYTES, "max_model_bytes")?;
    }
    if let Some(bytes) = raw.output.tail_bytes {
        limits.tail_bytes = bounded_usize(bytes, MAX_CAPTURE_BYTES, "tail_bytes")?;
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
    limits.pty = pty::apply(&raw.pty, limits.max_output_bytes, bounded_usize)?;
    let max_retained_output_bytes = bounded_usize(
        raw.jobs
            .max_retained_output_bytes
            .unwrap_or(defaults.max_retained_output_bytes),
        MAX_RETAINED_OUTPUT_BYTES,
        "max_retained_output_bytes",
    )?;
    if max_retained_output_bytes < limits.max_model_bytes {
        return Err(ExtensionError::message(
            "max_retained_output_bytes must be at least max_model_bytes",
        ));
    }
    Ok(ShellConfig {
        limits,
        max_concurrent_processes: bounded_usize(
            raw.jobs
                .max_concurrent_processes
                .unwrap_or(defaults.max_concurrent_processes),
            MAX_CONCURRENT_PROCESSES,
            "max_concurrent_processes",
        )?,
        max_retained_results: bounded_usize(
            raw.jobs
                .max_retained_results
                .unwrap_or(defaults.max_retained_results),
            MAX_RETAINED_RESULTS,
            "max_retained_results",
        )?,
        retention: Duration::from_secs(bounded_u64(
            raw.jobs
                .retention_seconds
                .unwrap_or(defaults.retention.as_secs()),
            MAX_RETENTION_SECONDS,
            "retention_seconds",
        )?),
        max_retained_output_bytes,
        background_enabled: raw
            .jobs
            .background_enabled
            .unwrap_or(defaults.background_enabled),
        notify_on_completion: raw
            .jobs
            .notify_on_completion
            .unwrap_or(defaults.notify_on_completion),
    })
}
