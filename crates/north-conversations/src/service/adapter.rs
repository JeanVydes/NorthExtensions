//! Backend-independent adaptation of a concrete store to the service handle.

use crate::commit::CommitReceipt;
use crate::error::StoreError;
use crate::history::{
    ConversationInfo, ConversationPage, ConversationQuery, ConversationSnapshot, MessageEntry,
    MessagePage, MessageRef, ReadRequest,
};
use crate::identity::{ConversationId, SegmentId};
use crate::mutation::{
    AppendMessages, CreateConversation, ForkConversation, RenameConversation, RevertConversation,
    TransitionConversation,
};
use crate::service::writer::{ConversationWriter, StoreIdentity};
use crate::store::ConversationStore;
use crate::writer::Wait;
use std::sync::Arc;

/// Adapts any `'static` backend to the fixed, backend-independent writer.
pub(crate) struct StoreAdapter<S> {
    store: S,
    identity: Arc<StoreIdentity>,
}

impl<S> StoreAdapter<S>
where
    S: ConversationStore + 'static,
    S::Writer: 'static,
{
    /// Wraps one initialized backend.
    pub(crate) fn new(store: S) -> Self {
        Self {
            store,
            identity: Arc::new(StoreIdentity::new()),
        }
    }

    fn backend_writer<'a>(
        &self,
        writer: &'a mut ConversationWriter,
    ) -> Result<&'a mut S::Writer, StoreError> {
        if !Arc::ptr_eq(&writer.owner, &self.identity) {
            return Err(StoreError::InvalidWriter);
        }
        writer
            .writer
            .downcast_mut::<S::Writer>()
            .ok_or(StoreError::InvalidWriter)
    }

    fn take_writer(&self, writer: ConversationWriter) -> Result<S::Writer, StoreError> {
        let ConversationWriter { owner, writer } = writer;
        if !Arc::ptr_eq(&owner, &self.identity) {
            return Err(StoreError::InvalidWriter);
        }
        writer
            .downcast::<S::Writer>()
            .map(|backend| *backend)
            .map_err(|_| StoreError::InvalidWriter)
    }
}

impl<S> ConversationStore for StoreAdapter<S>
where
    S: ConversationStore + 'static,
    S::Writer: 'static,
{
    type Writer = ConversationWriter;

    fn create(
        &self,
        request: CreateConversation,
        wait: &Wait,
    ) -> Result<CommitReceipt, StoreError> {
        self.store.create(request, wait)
    }

    fn list(&self, query: ConversationQuery, wait: &Wait) -> Result<ConversationPage, StoreError> {
        self.store.list(query, wait)
    }

    fn get(&self, id: ConversationId, wait: &Wait) -> Result<Option<ConversationInfo>, StoreError> {
        self.store.get(id, wait)
    }

    fn head(
        &self,
        id: ConversationId,
        wait: &Wait,
    ) -> Result<Option<ConversationSnapshot>, StoreError> {
        self.store.head(id, wait)
    }

    fn snapshot(
        &self,
        id: ConversationId,
        segment: SegmentId,
        wait: &Wait,
    ) -> Result<Option<ConversationSnapshot>, StoreError> {
        self.store.snapshot(id, segment, wait)
    }

    fn segment_info(
        &self,
        id: ConversationId,
        segment: SegmentId,
        wait: &Wait,
    ) -> Result<Option<ConversationInfo>, StoreError> {
        self.store.segment_info(id, segment, wait)
    }

    fn read(&self, request: ReadRequest, wait: &Wait) -> Result<MessagePage, StoreError> {
        self.store.read(request, wait)
    }

    fn resolve(
        &self,
        reference: MessageRef,
        wait: &Wait,
    ) -> Result<Option<MessageEntry>, StoreError> {
        self.store.resolve(reference, wait)
    }

    fn acquire_writer(
        &self,
        id: ConversationId,
        wait: &Wait,
    ) -> Result<Option<Self::Writer>, StoreError> {
        Ok(self
            .store
            .acquire_writer(id, wait)?
            .map(|writer| ConversationWriter {
                owner: Arc::clone(&self.identity),
                writer: Box::new(writer),
            }))
    }

    fn release_writer(&self, writer: Self::Writer) -> Result<(), StoreError> {
        let backend = self.take_writer(writer)?;
        self.store.release_writer(backend)
    }

    fn append(
        &self,
        writer: &mut Self::Writer,
        request: AppendMessages,
        wait: &Wait,
    ) -> Result<CommitReceipt, StoreError> {
        let backend = self.backend_writer(writer)?;
        self.store.append(backend, request, wait)
    }

    fn rename(
        &self,
        id: ConversationId,
        request: RenameConversation,
        wait: &Wait,
    ) -> Result<CommitReceipt, StoreError> {
        self.store.rename(id, request, wait)
    }

    fn transition(
        &self,
        writer: &mut Self::Writer,
        request: TransitionConversation,
        wait: &Wait,
    ) -> Result<CommitReceipt, StoreError> {
        let backend = self.backend_writer(writer)?;
        self.store.transition(backend, request, wait)
    }

    fn fork(
        &self,
        request: ForkConversation,
        wait: &Wait,
    ) -> Result<Option<CommitReceipt>, StoreError> {
        self.store.fork(request, wait)
    }

    fn revert(
        &self,
        writer: &mut Self::Writer,
        request: RevertConversation,
        wait: &Wait,
    ) -> Result<Option<CommitReceipt>, StoreError> {
        let backend = self.backend_writer(writer)?;
        self.store.revert(backend, request, wait)
    }

    fn delete(&self, writer: Self::Writer, wait: &Wait) -> Result<(), StoreError> {
        let backend = self.take_writer(writer)?;
        self.store.delete(backend, wait)
    }
}
