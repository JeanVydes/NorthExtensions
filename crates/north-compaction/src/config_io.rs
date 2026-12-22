//! Fail-closed authority policy, safe regular-file loading (`O_NOFOLLOW`), and ratio checks.

use crate::error::CompactionError;
use north_conversations::ConversationId;
use north_extension_api::ExtensionId;
use std::collections::BTreeSet;
use std::path::Path;

/// Fail-closed operator authority policy for `north-compaction`.
#[derive(Clone, Debug, Default)]
pub struct CompactionAuthority {
    /// Extensions allowed to resolve `ContextManagerContract` (default: `north.agent-loop`).
    pub manager_consumers: BTreeSet<ExtensionId>,
    /// Allow session callers to manually compact any conversation ID.
    pub allow_all_conversations: bool,
    /// Explicit conversations permitted for manual compaction / per-conversation status.
    pub conversations: BTreeSet<ConversationId>,
    /// Allow session callers to read global aggregate status counters.
    pub allow_global_status: bool,
}

impl CompactionAuthority {
    /// Whether `consumer` may resolve and invoke `ContextManagerContract`.
    #[must_use]
    pub fn allows_consumer(&self, consumer: &ExtensionId) -> bool {
        if self.manager_consumers.is_empty() {
            consumer.as_str() == "north.agent-loop"
        } else {
            self.manager_consumers.contains(consumer)
        }
    }

    /// Whether a manual compaction request may target `conversation`.
    #[must_use]
    pub fn allows_conversation(&self, conversation: ConversationId) -> bool {
        self.allow_all_conversations || self.conversations.contains(&conversation)
    }
}

#[cfg(unix)]
pub(super) fn open_regular_nofollow(path: &Path) -> Result<std::fs::File, CompactionError> {
    use std::os::unix::fs::OpenOptionsExt;
    const O_NOFOLLOW: i32 = 0x0002_0000;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW)
        .open(path)
        .map_err(|err| CompactionError::Config(format!("open config: {err}")))?;
    let meta = file
        .metadata()
        .map_err(|err| CompactionError::Config(format!("fstat config: {err}")))?;
    if !meta.file_type().is_file() {
        return Err(CompactionError::Config(
            "config.toml must be a regular file".into(),
        ));
    }
    Ok(file)
}

#[cfg(not(unix))]
pub(super) fn open_regular_nofollow(path: &Path) -> Result<std::fs::File, CompactionError> {
    std::fs::File::open(path).map_err(|err| CompactionError::Config(format!("open config: {err}")))
}

pub(super) fn check_ratio(name: &str, value: f64, allow_one: bool) -> Result<(), CompactionError> {
    let valid_upper = if allow_one { value <= 1.0 } else { value < 1.0 };
    if !value.is_finite() || value <= 0.0 || !valid_upper {
        return Err(CompactionError::Config(format!(
            "{name} must be finite in (0, 1]"
        )));
    }
    Ok(())
}
