//! Store wrapper that pauses after returning a negative `resolve()` result so
//! tests can deterministically trigger concurrent commit and eviction.
use north_conversations::{
    AppendMessages, CommitReceipt, ConversationId, ConversationInfo, ConversationPage,
    ConversationQuery, ConversationSnapshot, ConversationStore, ConversationWriter,
    CreateConversation, ForkConversation, MessageEntry, MessagePage, MessageRef, ReadRequest,
    RenameConversation, RevertConversation, SegmentId, StoreError, TransitionConversation, Wait,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use tokio::sync::Notify;

pub(super) struct StaleNegativeResolve {
    pub(super) inner: Arc<dyn ConversationStore<Writer = ConversationWriter>>,
    pub(super) armed: AtomicBool,
    pub(super) paused: Notify,
    pub(super) release: Mutex<Option<mpsc::Receiver<()>>>,
}

impl ConversationStore for StaleNegativeResolve {
    type Writer = ConversationWriter;
    fn create(&self, r: CreateConversation, w: &Wait) -> Result<CommitReceipt, StoreError> {
        self.inner.create(r, w)
    }
    fn list(&self, r: ConversationQuery, w: &Wait) -> Result<ConversationPage, StoreError> {
        self.inner.list(r, w)
    }
    fn get(&self, id: ConversationId, w: &Wait) -> Result<Option<ConversationInfo>, StoreError> {
        self.inner.get(id, w)
    }
    fn head(
        &self,
        id: ConversationId,
        w: &Wait,
    ) -> Result<Option<ConversationSnapshot>, StoreError> {
        self.inner.head(id, w)
    }
    fn snapshot(
        &self,
        id: ConversationId,
        s: SegmentId,
        w: &Wait,
    ) -> Result<Option<ConversationSnapshot>, StoreError> {
        self.inner.snapshot(id, s, w)
    }
    fn segment_info(
        &self,
        id: ConversationId,
        s: SegmentId,
        w: &Wait,
    ) -> Result<Option<ConversationInfo>, StoreError> {
        self.inner.segment_info(id, s, w)
    }
    fn read(&self, r: ReadRequest, w: &Wait) -> Result<MessagePage, StoreError> {
        self.inner.read(r, w)
    }
    fn resolve(&self, r: MessageRef, w: &Wait) -> Result<Option<MessageEntry>, StoreError> {
        let found = self.inner.resolve(r, w)?;
        if found.is_none()
            && self.armed.swap(false, Ordering::SeqCst)
            && let Ok(mut guard) = self.release.lock()
            && let Some(rx) = guard.take()
        {
            self.paused.notify_one();
            let _ = rx.recv();
        }
        Ok(found)
    }
    fn acquire_writer(
        &self,
        id: ConversationId,
        w: &Wait,
    ) -> Result<Option<Self::Writer>, StoreError> {
        self.inner.acquire_writer(id, w)
    }
    fn release_writer(&self, writer: Self::Writer) -> Result<(), StoreError> {
        self.inner.release_writer(writer)
    }
    fn append(
        &self,
        writer: &mut Self::Writer,
        r: AppendMessages,
        w: &Wait,
    ) -> Result<CommitReceipt, StoreError> {
        self.inner.append(writer, r, w)
    }
    fn rename(
        &self,
        id: ConversationId,
        r: RenameConversation,
        w: &Wait,
    ) -> Result<CommitReceipt, StoreError> {
        self.inner.rename(id, r, w)
    }
    fn transition(
        &self,
        writer: &mut Self::Writer,
        r: TransitionConversation,
        w: &Wait,
    ) -> Result<CommitReceipt, StoreError> {
        self.inner.transition(writer, r, w)
    }
    fn fork(&self, r: ForkConversation, w: &Wait) -> Result<Option<CommitReceipt>, StoreError> {
        self.inner.fork(r, w)
    }
    fn revert(
        &self,
        writer: &mut Self::Writer,
        r: RevertConversation,
        w: &Wait,
    ) -> Result<Option<CommitReceipt>, StoreError> {
        self.inner.revert(writer, r, w)
    }
    fn delete(&self, writer: Self::Writer, w: &Wait) -> Result<(), StoreError> {
        self.inner.delete(writer, w)
    }
}
