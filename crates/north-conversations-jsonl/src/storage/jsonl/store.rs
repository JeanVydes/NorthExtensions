//! `JsonlStore`: the concrete `ConversationStore` over JSONL segment files.

use crate::config::StorageConfig;
use crate::storage::jsonl::filesystem::{ensure_dir, ensure_plain_dir};
use crate::storage::jsonl::layout::Layout;
use crate::storage::jsonl::locking::{
    CommitGuard, JsonlWriter, StoreToken, acquire, acquire_commit,
};
use north_conversations::{
    AppendMessages, CommitReceipt, ConversationId, ConversationInfo, ConversationPage,
    ConversationQuery, ConversationSnapshot, ConversationStore, CreateConversation,
    ForkConversation, InvalidInput, MessageEntry, MessagePage, MessageRef, ReadRequest,
    RenameConversation, RevertConversation, SegmentId, StoreError, TransitionConversation, Wait,
};
use std::path::Path;
use std::sync::Arc;

/// Transactional JSONL conversation store rooted at one plugin directory.
#[derive(Debug)]
pub struct JsonlStore {
    pub(super) layout: Layout,
    pub(super) config: StorageConfig,
    token: Arc<StoreToken>,
}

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
            token: Arc::new(StoreToken),
        })
    }

    /// Acquires the commit lock protecting one consistent read, or
    /// `None` when the conversation is retired or absent before locking.
    /// The caller re-checks through the load path under the lock.
    fn read_guard(
        &self,
        id: ConversationId,
        wait: &Wait,
    ) -> Result<Option<CommitGuard>, StoreError> {
        if self.layout.retired_marker(id).exists() || !self.layout.conversation_dir(id).exists() {
            return Ok(None);
        }
        Ok(Some(acquire_commit(&self.layout.commit_lock(id), wait)?))
    }

    fn validate_writer(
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

impl ConversationStore for JsonlStore {
    type Writer = JsonlWriter;

    fn create(
        &self,
        request: CreateConversation,
        wait: &Wait,
    ) -> Result<CommitReceipt, StoreError> {
        crate::storage::jsonl::create::execute_create(&self.layout, &self.config, &request, wait)
    }

    fn list(&self, query: ConversationQuery, wait: &Wait) -> Result<ConversationPage, StoreError> {
        crate::storage::jsonl::listing::execute_list(&self.layout, &self.config, &query, wait)
    }

    fn get(&self, id: ConversationId, wait: &Wait) -> Result<Option<ConversationInfo>, StoreError> {
        let Some(_guard) = self.read_guard(id, wait)? else {
            return Ok(None);
        };
        crate::storage::jsonl::history::execute_get(&self.layout, &self.config, id)
    }

    fn head(
        &self,
        id: ConversationId,
        wait: &Wait,
    ) -> Result<Option<ConversationSnapshot>, StoreError> {
        let Some(_guard) = self.read_guard(id, wait)? else {
            return Ok(None);
        };
        crate::storage::jsonl::history::execute_head(&self.layout, &self.config, id)
    }

    fn snapshot(
        &self,
        id: ConversationId,
        segment: SegmentId,
        wait: &Wait,
    ) -> Result<Option<ConversationSnapshot>, StoreError> {
        let Some(_guard) = self.read_guard(id, wait)? else {
            return Ok(None);
        };
        crate::storage::jsonl::history::execute_snapshot(&self.layout, &self.config, id, segment)
    }

    fn segment_info(
        &self,
        id: ConversationId,
        segment: SegmentId,
        wait: &Wait,
    ) -> Result<Option<ConversationInfo>, StoreError> {
        let Some(_guard) = self.read_guard(id, wait)? else {
            return Ok(None);
        };
        crate::storage::jsonl::history::execute_segment_info(
            &self.layout,
            &self.config,
            id,
            segment,
        )
    }

    fn read(&self, request: ReadRequest, wait: &Wait) -> Result<MessagePage, StoreError> {
        let Some(_guard) = self.read_guard(request.snapshot.conversation_id, wait)? else {
            return Err(StoreError::SnapshotUnavailable);
        };
        crate::storage::jsonl::history::execute_read(&self.layout, &self.config, &request)
    }

    fn resolve(
        &self,
        reference: MessageRef,
        wait: &Wait,
    ) -> Result<Option<MessageEntry>, StoreError> {
        let Some(_guard) = self.read_guard(reference.conversation_id, wait)? else {
            return Ok(None);
        };
        crate::storage::jsonl::resolve::execute_resolve(&self.layout, &self.config, reference)
    }

    fn find_item(
        &self,
        conversation: ConversationId,
        item_id: north_conversations::ItemId,
        wait: &Wait,
    ) -> Result<Option<MessageEntry>, StoreError> {
        let Some(_guard) = self.read_guard(conversation, wait)? else {
            return Ok(None);
        };
        crate::storage::jsonl::resolve::execute_find_item(
            &self.layout,
            &self.config,
            conversation,
            item_id,
        )
    }

    fn max_segment_records(&self) -> Option<u64> {
        Some(self.config.max_segment_records.get())
    }

    fn acquire_writer(
        &self,
        id: ConversationId,
        wait: &Wait,
    ) -> Result<Option<Self::Writer>, StoreError> {
        if self.layout.retired_marker(id).exists() {
            return Ok(None);
        }
        if !self.layout.conversation_dir(id).exists() {
            return Ok(None);
        }
        let lock = acquire(&self.layout.writer_lock(id), wait)?;
        // The holder ahead of us may have deleted the conversation while
        // we waited; re-validate under the acquired writer lock.
        if self.layout.retired_marker(id).exists() || !self.layout.conversation_dir(id).exists() {
            return Ok(None);
        }
        Ok(Some(JsonlWriter::new(self.token.clone(), id, lock)))
    }

    fn release_writer(&self, writer: Self::Writer) -> Result<(), StoreError> {
        self.validate_writer(&writer, None)?;
        drop(writer);
        Ok(())
    }

    fn append(
        &self,
        writer: &mut Self::Writer,
        request: AppendMessages,
        wait: &Wait,
    ) -> Result<CommitReceipt, StoreError> {
        let conversation = self.validate_writer(writer, None)?;
        crate::storage::jsonl::transaction::append::execute_append(
            &self.layout,
            &self.config,
            conversation,
            &request,
            wait,
        )
    }

    fn rename(
        &self,
        id: ConversationId,
        request: RenameConversation,
        wait: &Wait,
    ) -> Result<CommitReceipt, StoreError> {
        let _ = InvalidInput::InvalidName;
        crate::storage::jsonl::transaction::rename::execute_rename(
            &self.layout,
            &self.config,
            id,
            &request,
            wait,
        )
    }

    fn transition(
        &self,
        writer: &mut Self::Writer,
        request: TransitionConversation,
        wait: &Wait,
    ) -> Result<CommitReceipt, StoreError> {
        let conversation = self.validate_writer(writer, None)?;
        crate::storage::jsonl::transition::execute_transition(
            &self.layout,
            &self.config,
            conversation,
            &request,
            wait,
        )
    }

    fn fork(
        &self,
        request: ForkConversation,
        wait: &Wait,
    ) -> Result<Option<CommitReceipt>, StoreError> {
        crate::storage::jsonl::fork::execute_fork(&self.layout, &self.config, &request, wait)
    }

    fn revert(
        &self,
        writer: &mut Self::Writer,
        request: RevertConversation,
        wait: &Wait,
    ) -> Result<Option<CommitReceipt>, StoreError> {
        let conversation = self.validate_writer(writer, None)?;
        crate::storage::jsonl::revert::execute_revert(
            &self.layout,
            &self.config,
            conversation,
            &request,
            wait,
        )
    }

    fn delete(&self, writer: Self::Writer, wait: &Wait) -> Result<(), StoreError> {
        let conversation = self.validate_writer(&writer, None)?;
        let result = crate::storage::jsonl::delete::execute_delete(
            &self.layout,
            &self.config,
            conversation,
            wait,
        );
        self.layout
            .closed_cache()
            .invalidate_conversation(conversation);
        drop(writer);
        result
    }
}
