//! Strict, validated TOML configuration types for `north-compaction`.

use crate::config_parse::parse_toml;
use crate::error::CompactionError;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::num::{NonZeroU32, NonZeroU64, NonZeroUsize};
use std::path::Path;
use std::time::Duration;

/// Maximum configuration file size accepted from disk (64 KiB).
const MAX_CONFIG_BYTES: usize = 64 * 1024;
/// Default background preparation threshold (`0.70`).
const DEFAULT_PREPARE_AT: f64 = 0.70;
/// Default application threshold (`0.90`).
const DEFAULT_APPLY_AT: f64 = 0.90;
/// Minimum required headroom between `prepare_at` and `apply_at` (`0.05`).
const MIN_HEADROOM: f64 = 0.05;

/// Automatic compaction strategy selected for conversations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StrategyMode {
    /// Prepare asynchronously at `prepare_at`, apply seamlessly at `apply_at`.
    #[default]
    Background,
    /// Compact synchronously when reaching `boundary.trigger_at`.
    Boundary,
}

/// Explicit fallback executed when a background candidate is not ready,
/// failed, or became stale upon reaching `apply_at`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundFallback {
    /// Perform synchronous boundary compaction immediately.
    #[default]
    Boundary,
    /// Return a typed `BudgetExceeded` error without mutating history.
    Fail,
    /// Defer compaction until the next safe turn boundary while under ceiling.
    Defer,
}

/// Validated runtime configuration loaded once at extension initialization.
#[derive(Clone, Debug)]
pub struct CompactionConfig {
    /// Master enable switch. When `false`, automatic compaction is a no-op.
    pub enabled: bool,
    /// Automatic strategy (`background` or `boundary`).
    pub strategy: StrategyMode,
    /// Optional explicit model binding alias for compaction inference.
    pub model_binding: Option<String>,
    /// Preparation threshold in `(0.0, 1.0)` for background mode (default `0.70`).
    pub prepare_at: f64,
    /// Application threshold in `(0.0, 1.0]` for background mode (default `0.90`).
    pub apply_at: f64,
    /// Explicit fallback when background candidate is unavailable/stale.
    pub fallback: BackgroundFallback,
    /// Trigger threshold in `(0.0, 1.0]` for boundary mode (default `0.90`).
    pub boundary_trigger_at: f64,
    /// Minimum recent messages kept verbatim after the compacted prefix.
    pub keep_recent_messages: usize,
    /// Optional explicit host ceiling overriding larger model context windows.
    pub host_context_ceiling: Option<u64>,
    /// Default output reserve when the request does not declare `max_output_tokens`.
    pub default_output_reserve: u64,
    /// Conservative UTF-8 bytes per token divisor (default `2`, never universal `4`).
    pub conservative_bytes_per_token: NonZeroU64,
    /// Per-message structural token overhead reserve (default `16`).
    pub per_message_overhead_tokens: u64,
    /// Conservative multimodal part token reserve (default `1024`).
    pub multimodal_part_tokens: u64,
    /// Maximum summary size relative to covered prefix in basis points (default `9000`).
    pub max_summary_ratio_bps: u32,
    /// Maximum serialized bytes accepted in one generated summary.
    pub max_summary_bytes: NonZeroUsize,
    /// Maximum serialized bytes sent to compaction inference.
    pub max_input_bytes: NonZeroUsize,
    /// Maximum global concurrent compaction preparations.
    pub max_concurrent_preparations: NonZeroUsize,
    /// Maximum concurrent preparations per conversation.
    pub max_preparations_per_conversation: NonZeroUsize,
    /// Maximum retained prepared candidates across all conversations.
    pub max_retained_candidates: NonZeroUsize,
    /// Maximum retained candidate bytes across all conversations.
    pub max_retained_bytes: NonZeroUsize,
    /// Per-preparation timeout.
    pub preparation_timeout: Duration,
    /// Maximum compaction attempts per prefix before cooldown/failure.
    pub max_attempts: NonZeroU32,
    /// Minimum cooldown between repeated automatic failures for the same prefix.
    pub retry_cooldown: Duration,
    /// Policy digest invalidating candidates across incompatible config changes.
    pub policy_digest: [u8; 32],
}

impl Default for CompactionConfig {
    fn default() -> Self {
        let mut cfg = Self {
            enabled: true,
            strategy: StrategyMode::Background,
            model_binding: None,
            prepare_at: DEFAULT_PREPARE_AT,
            apply_at: DEFAULT_APPLY_AT,
            fallback: BackgroundFallback::Boundary,
            boundary_trigger_at: DEFAULT_APPLY_AT,
            keep_recent_messages: 4,
            host_context_ceiling: None,
            default_output_reserve: 4096,
            conservative_bytes_per_token: NonZeroU64::MIN.saturating_add(1),
            per_message_overhead_tokens: 16,
            multimodal_part_tokens: 1024,
            max_summary_ratio_bps: 9000,
            max_summary_bytes: NonZeroUsize::MIN.saturating_add(256 * 1024 - 1),
            max_input_bytes: NonZeroUsize::MIN.saturating_add(2 * 1024 * 1024 - 1),
            max_concurrent_preparations: NonZeroUsize::MIN.saturating_add(1),
            max_preparations_per_conversation: NonZeroUsize::MIN,
            max_retained_candidates: NonZeroUsize::MIN.saturating_add(63),
            max_retained_bytes: NonZeroUsize::MIN.saturating_add(16 * 1024 * 1024 - 1),
            preparation_timeout: Duration::from_secs(120),
            max_attempts: NonZeroU32::MIN.saturating_add(1),
            retry_cooldown: Duration::from_secs(30),
            policy_digest: [0_u8; 32],
        };
        cfg.policy_digest = cfg.compute_digest();
        cfg
    }
}

impl CompactionConfig {
    /// Parses and validates a strict TOML document (rejecting unknown fields,
    /// non-finite thresholds, inverted ranges, and incoherent limits).
    ///
    /// # Errors
    /// Returns [`CompactionError::Config`] on any syntax or validation error.
    pub fn from_toml(text: &str) -> Result<Self, CompactionError> {
        let mut cfg = parse_toml(text)?;
        cfg.validate()?;
        cfg.policy_digest = cfg.compute_digest();
        Ok(cfg)
    }

    /// Loads `config.toml` from the extension directory if present, returning
    /// validated defaults when no file exists.
    ///
    /// # Errors
    /// Returns [`CompactionError::Config`] if unreadable, oversized, non-UTF-8,
    /// not a regular file, or invalid.
    pub fn load_dir(dir: &Path) -> Result<Self, CompactionError> {
        let path = dir.join("config.toml");
        if !path.exists() {
            return Ok(Self::default());
        }
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|err| CompactionError::Config(format!("stat config: {err}")))?;
        if !meta.file_type().is_file() {
            return Err(CompactionError::Config(
                "config.toml must be a regular file".into(),
            ));
        }
        let file = std::fs::File::open(&path)
            .map_err(|err| CompactionError::Config(format!("open config: {err}")))?;
        let mut buf = Vec::new();
        file.take(MAX_CONFIG_BYTES.saturating_add(1) as u64)
            .read_to_end(&mut buf)
            .map_err(|err| CompactionError::Config(format!("read config: {err}")))?;
        if buf.len() > MAX_CONFIG_BYTES {
            return Err(CompactionError::Config("config.toml exceeds 64 KiB".into()));
        }
        let text = String::from_utf8(buf)
            .map_err(|_| CompactionError::Config("config.toml must be UTF-8".into()))?;
        Self::from_toml(&text)
    }

    /// Re-validates all thresholds and cross-field resource invariants.
    ///
    /// # Errors
    /// Returns [`CompactionError::Config`] on any invalid combination.
    pub fn validate(&self) -> Result<(), CompactionError> {
        check_ratio("prepare_at", self.prepare_at, false)?;
        check_ratio("apply_at", self.apply_at, true)?;
        check_ratio("boundary.trigger_at", self.boundary_trigger_at, true)?;
        if self.prepare_at >= self.apply_at {
            return Err(CompactionError::Config(
                "prepare_at must be strictly less than apply_at".into(),
            ));
        }
        if (self.apply_at - self.prepare_at) < MIN_HEADROOM {
            return Err(CompactionError::Config(
                "background headroom must be at least 0.05".into(),
            ));
        }
        if self.max_summary_ratio_bps == 0 || self.max_summary_ratio_bps >= 10_000 {
            return Err(CompactionError::Config(
                "max_summary_ratio_bps must be in 1..10000".into(),
            ));
        }
        if self.max_preparations_per_conversation.get() > self.max_concurrent_preparations.get() {
            return Err(CompactionError::Config(
                "max_preparations_per_conversation cannot exceed max_concurrent_preparations"
                    .into(),
            ));
        }
        if self.max_summary_bytes.get() > self.max_retained_bytes.get() {
            return Err(CompactionError::Config(
                "max_summary_bytes cannot exceed max_retained_bytes".into(),
            ));
        }
        if self.preparation_timeout.is_zero() {
            return Err(CompactionError::Config(
                "preparation_timeout_ms must be > 0".into(),
            ));
        }
        if self.host_context_ceiling == Some(0) {
            return Err(CompactionError::Config(
                "host_context_ceiling must be > 0".into(),
            ));
        }
        if let Some(binding) = &self.model_binding
            && binding.trim().is_empty()
        {
            return Err(CompactionError::Config(
                "model_binding cannot be empty".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn compute_digest(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b"north.compaction:policy:v1");
        h.update([u8::from(self.enabled)]);
        h.update([match self.strategy {
            StrategyMode::Background => 1,
            StrategyMode::Boundary => 2,
        }]);
        h.update(self.model_binding.as_deref().unwrap_or("").as_bytes());
        h.update(self.prepare_at.to_be_bytes());
        h.update(self.apply_at.to_be_bytes());
        h.update(self.boundary_trigger_at.to_be_bytes());
        h.update((self.keep_recent_messages as u64).to_be_bytes());
        h.update(self.host_context_ceiling.unwrap_or(0).to_be_bytes());
        h.update(self.max_summary_ratio_bps.to_be_bytes());
        h.finalize().into()
    }
}

fn check_ratio(name: &str, value: f64, allow_one: bool) -> Result<(), CompactionError> {
    let valid_upper = if allow_one { value <= 1.0 } else { value < 1.0 };
    if !value.is_finite() || value <= 0.0 || !valid_upper {
        return Err(CompactionError::Config(format!(
            "{name} must be finite in (0, 1]"
        )));
    }
    Ok(())
}
