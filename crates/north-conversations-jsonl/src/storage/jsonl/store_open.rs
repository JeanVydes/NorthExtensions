//! Constructors, artifact limits configuration, and lock/writer helpers for [`JsonlStore`].

use super::store::JsonlStore;
use crate::config::StorageConfig;
use crate::storage::jsonl::filesystem::{ensure_dir, ensure_plain_dir};
use crate::storage::jsonl::layout::Layout;
use crate::storage::jsonl::locking::{CommitGuard, JsonlWriter, StoreToken, acquire_commit};
use north_conversations::{ArtifactLimits, ConversationId, StoreError, Wait};
use std::path::Path;
use std::sync::Arc;

impl JsonlStore {
    /// Opens (creating when absent) the layout under `plugin_directory`
    /// and completes recorded deletions.
    ///
    /// # Errors
    ///
    /// Returns invalid-config or backend errors for an unusable directory.
    /// Existing conversation content is never rewritten here.
    pub fn open(plugin_directory: &Path, config: StorageConfig) -> Result<Self, StoreError> {
        config.validate()?;
        let layout = Layout::new(plugin_directory);
        for dir in [
            layout.root().to_path_buf(),
            layout.data(),
            layout.locks(),
            layout.staging(),
            layout.retired(),
        ] {
            ensure_dir(&dir)?;
            ensure_plain_dir(&dir)?;
        }
        crate::storage::jsonl::recovery::complete_retired(&layout);
        crate::storage::jsonl::migrate_plan::replay_migration_plans(&layout);
        Ok(Self {
            layout,
            config,
            artifact_limits: ArtifactLimits::default(),
            token: Arc::new(StoreToken),
        })
    }

    /// Overrides the per-conversation durable artifact resource limits.
    #[must_use]
    pub fn with_artifact_limits(mut self, limits: ArtifactLimits) -> Self {
        self.artifact_limits = limits;
        self
    }

    /// Acquires the commit lock protecting one consistent read, or
    /// `None` when the conversation is retired or absent before locking.
    /// The caller re-checks through the load path under the lock.
    pub(super) fn read_guard(
        &self,
        id: ConversationId,
        wait: &Wait,
    ) -> Result<Option<CommitGuard>, StoreError> {
        if self.layout.retired_marker(id).exists() || !self.layout.conversation_dir(id).exists() {
            return Ok(None);
        }
        Ok(Some(acquire_commit(&self.layout.commit_lock(id), wait)?))
    }

    pub(super) fn validate_writer(
        &self,
        writer: &JsonlWriter,
        expected: Option<ConversationId>,
    ) -> Result<ConversationId, StoreError> {
        if !Arc::ptr_eq(&self.token, &writer.token) {
            return Err(StoreError::InvalidWriter);
        }
        if let Some(expected_id) = expected
            && writer.conversation() != expected_id
        {
            return Err(StoreError::InvalidWriter);
        }
        Ok(writer.conversation())
    }
}
