//! `JsonlStore`: the concrete `ConversationStore` over JSONL segment files.

use crate::config::StorageConfig;
use crate::storage::jsonl::{
    artifacts, artifacts_ops,
    layout::Layout,
    locking::{JsonlWriter, StoreToken, acquire, acquire_commit},
};
use north_conversations::{
    AppendMessages, ArtifactLimits, ArtifactRecord, CommitReceipt, ConversationArtifactMeta,
    ConversationId, ConversationInfo, ConversationPage, ConversationQuery, ConversationSnapshot,
    ConversationStore, CreateConversation, ForkConversation, InvalidInput, MessageEntry,
    MessagePage, MessageRef, PutArtifact, ReadRequest, RenameConversation, RevertConversation,
    SegmentId, StoreError, TransitionConversation, Wait,
};
use std::sync::Arc;

/// Transactional JSONL conversation store rooted at one plugin directory.
#[derive(Debug)]
pub struct JsonlStore {
    pub(super) layout: Layout,
    pub(super) config: StorageConfig,
    pub(super) artifact_limits: ArtifactLimits,
    pub(super) token: Arc<StoreToken>,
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

    fn put_artifact(
        &self,
        request: PutArtifact,
        wait: &Wait,
    ) -> Result<ConversationArtifactMeta, StoreError> {
        let _guard = acquire_commit(&self.layout.commit_lock(request.conversation), wait)?;
        artifacts::execute_put_artifact(&self.layout, self.artifact_limits, request)
    }

    fn get_artifact(
        &self,
        conversation: ConversationId,
        id: norte_core::BlobId,
        wait: &Wait,
    ) -> Result<Option<ArtifactRecord>, StoreError> {
        let Some(_guard) = self.read_guard(conversation, wait)? else {
            return Ok(None);
        };
        artifacts::execute_get_artifact(&self.layout, self.artifact_limits, conversation, id)
    }

    fn artifact_meta(
        &self,
        conversation: ConversationId,
        id: norte_core::BlobId,
        wait: &Wait,
    ) -> Result<Option<ConversationArtifactMeta>, StoreError> {
        let Some(_guard) = self.read_guard(conversation, wait)? else {
            return Ok(None);
        };
        artifacts::execute_artifact_meta(&self.layout, conversation, id)
    }

    fn list_artifacts(
        &self,
        conversation: ConversationId,
        wait: &Wait,
    ) -> Result<Vec<ConversationArtifactMeta>, StoreError> {
        let Some(_guard) = self.read_guard(conversation, wait)? else {
            return Ok(Vec::new());
        };
        artifacts_ops::execute_list_artifacts(&self.layout, conversation)
    }

    fn delete_artifact(
        &self,
        conversation: ConversationId,
        id: norte_core::BlobId,
        wait: &Wait,
    ) -> Result<bool, StoreError> {
        let Some(_guard) = self.read_guard(conversation, wait)? else {
            return Ok(false);
        };
        artifacts_ops::execute_delete_artifact(&self.layout, conversation, id)
    }
}
