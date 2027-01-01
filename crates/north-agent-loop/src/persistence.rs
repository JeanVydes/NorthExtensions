//! Owned blocking conversation storage.
//!
//! Every store operation is synchronous by contract, so it runs as owned
//! blocking work. The writer is moved into the closure and returned with the
//! result so ownership survives every ordinary error. An unexpected task
//! failure is reported as an unknown outcome, never as a rollback.

use crate::LoopError;
use north_conversations::{
    AppendMessages, ArtifactRecord, CommitReceipt, ConversationId, ConversationSnapshot,
    ConversationStore, ConversationWriter, MessagePage, ReadRequest, StoreError,
    TransitionConversation, Wait,
};
use std::sync::Arc;
use tokio::sync::OwnedSemaphorePermit;

/// Blocking conversation operations of one loop instance.
pub(crate) struct Storage {
    store: Arc<dyn ConversationStore<Writer = ConversationWriter>>,
    // The admission lease is shared with every blocking closure. Dropping the
    // run future cannot release capacity while an owned blocking mutation runs.
    capacity: Arc<OwnedSemaphorePermit>,
}

impl Storage {
    pub(crate) fn new(
        store: Arc<dyn ConversationStore<Writer = ConversationWriter>>,
        capacity: Arc<OwnedSemaphorePermit>,
    ) -> Self {
        Self { store, capacity }
    }

    /// Acquires the logical writer, waiting under the caller's policy.
    pub(crate) async fn acquire_writer(
        &self,
        id: ConversationId,
        wait: Wait,
    ) -> Result<Option<ConversationWriter>, LoopError> {
        let store = Arc::clone(&self.store);
        let capacity = Arc::clone(&self.capacity);
        tokio::task::spawn_blocking(move || {
            let _capacity = capacity;
            store.acquire_writer(id, &wait)
        })
        .await
        .map_err(|_| LoopError::OutcomeUnknown)?
        .map_err(storage)
    }

    /// Releases a writer after a primary operation result, preserving that
    /// result while delegating release diagnostics to the canonical
    /// `north_conversations::release_after` helper.
    pub(crate) async fn release_after<T>(
        &self,
        writer: ConversationWriter,
        primary: Result<T, LoopError>,
    ) -> Result<T, LoopError> {
        let store = Arc::clone(&self.store);
        let capacity = Arc::clone(&self.capacity);
        let _ = tokio::task::spawn_blocking(move || {
            let _capacity = capacity;
            north_conversations::release_after(store.as_ref(), writer, Ok(()))
        })
        .await;
        primary
    }

    /// Reads the active segment head.
    pub(crate) async fn head(
        &self,
        id: ConversationId,
        wait: Wait,
    ) -> Result<Option<ConversationSnapshot>, LoopError> {
        let store = Arc::clone(&self.store);
        let capacity = Arc::clone(&self.capacity);
        tokio::task::spawn_blocking(move || {
            let _capacity = capacity;
            store.head(id, &wait)
        })
        .await
        .map_err(|_| LoopError::OutcomeUnknown)?
        .map_err(storage)
    }

    /// Reads one bounded page through a snapshot.
    pub(crate) async fn read(
        &self,
        request: ReadRequest,
        wait: Wait,
    ) -> Result<MessagePage, LoopError> {
        let store = Arc::clone(&self.store);
        let capacity = Arc::clone(&self.capacity);
        tokio::task::spawn_blocking(move || {
            let _capacity = capacity;
            store.read(request, &wait)
        })
        .await
        .map_err(|_| LoopError::OutcomeUnknown)?
        .map_err(storage)
    }

    /// Appends one commit, returning the writer together with the result.
    ///
    /// A task failure loses the moved writer; the caller receives an unknown
    /// outcome and must not assume the mutation did not happen.
    pub(crate) async fn append(
        &self,
        mut writer: ConversationWriter,
        request: AppendMessages,
        wait: Wait,
    ) -> (Option<ConversationWriter>, Result<CommitReceipt, LoopError>) {
        let store = Arc::clone(&self.store);
        let capacity = Arc::clone(&self.capacity);
        let task = tokio::task::spawn_blocking(move || {
            let _capacity = capacity;
            let result = store.append(&mut writer, request, &wait);
            (writer, result)
        });
        match task.await {
            Ok((writer, result)) => (Some(writer), result.map_err(storage)),
            Err(_) => (None, Err(LoopError::OutcomeUnknown)),
        }
    }

    /// Atomically publishes a successor segment under the held writer,
    /// returning the writer together with the result.
    pub(crate) async fn transition(
        &self,
        mut writer: ConversationWriter,
        request: TransitionConversation,
        wait: Wait,
    ) -> (Option<ConversationWriter>, Result<CommitReceipt, LoopError>) {
        let store = Arc::clone(&self.store);
        let capacity = Arc::clone(&self.capacity);
        let task = tokio::task::spawn_blocking(move || {
            let _capacity = capacity;
            let result = store.transition(&mut writer, request, &wait);
            (writer, result)
        });
        match task.await {
            Ok((writer, result)) => (Some(writer), result.map_err(storage)),
            Err(_) => (None, Err(LoopError::OutcomeUnknown)),
        }
    }

    /// Reads one verified artifact strictly from `conversation/artifacts/`.
    pub(crate) async fn get_artifact(
        &self,
        conversation: ConversationId,
        id: norte_core::BlobId,
        wait: Wait,
    ) -> Result<Option<ArtifactRecord>, LoopError> {
        let store = Arc::clone(&self.store);
        let capacity = Arc::clone(&self.capacity);
        tokio::task::spawn_blocking(move || {
            let _capacity = capacity;
            store.get_artifact(conversation, id, &wait)
        })
        .await
        .map_err(|_| LoopError::OutcomeUnknown)?
        .map_err(storage)
    }
}

/// Maps storage wait semantics to the loop's own stop categories.
pub(crate) fn storage(error: StoreError) -> LoopError {
    match error {
        StoreError::OutcomeUnknown { .. } => LoopError::OutcomeUnknown,
        StoreError::Cancelled => LoopError::Cancelled,
        StoreError::TimedOut => LoopError::DeadlineExceeded,
        other => LoopError::Storage(std::sync::Arc::new(other)),
    }
}
