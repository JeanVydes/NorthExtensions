//! Fault injection around the real published Conversations contract.
use super::R;
use norte_core::Role;
use north_conversations::{
    AppendMessages, CommitReceipt, ConversationId, ConversationInfo, ConversationPage,
    ConversationQuery, ConversationSnapshot, ConversationStore, ConversationWriter,
    CreateConversation, ForkConversation, MessageEntry, MessagePage, MessageRef, ReadRequest,
    RenameConversation, RevertConversation, SegmentId, StoreError, TransitionConversation, Wait,
};
use std::sync::{Arc, Mutex, mpsc};
use tokio::sync::Notify;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    None,
    Assistant,
    ToolResult,
    SteerUser,
    Admission,
    Release,
    ReleaseError,
}

/// Holds a committed tool result before the append returns to the loop.
pub struct CommitBarrier {
    /// The native result is durable.
    pub committed: Notify,
    release: mpsc::Sender<()>,
    wait: Mutex<Option<mpsc::Receiver<()>>>,
}

impl CommitBarrier {
    /// Creates a one-use commit barrier.
    pub fn new() -> Self {
        let (release, wait) = mpsc::channel();
        Self {
            committed: Notify::new(),
            release,
            wait: Mutex::new(Some(wait)),
        }
    }

    /// Allows the loop to continue after the commit.
    pub fn release(&self) -> R<()> {
        self.release.send(())?;
        Ok(())
    }

    fn hold(&self) -> Result<(), StoreError> {
        let receiver = self.wait.lock().map_err(|_| StoreError::TimedOut)?.take();
        if let Some(receiver) = receiver {
            self.committed.notify_one();
            receiver.recv().map_err(|_| StoreError::TimedOut)?;
        }
        Ok(())
    }
}

pub struct Intercept {
    pub inner: Arc<dyn ConversationStore<Writer = ConversationWriter>>,
    pub fault: Fault,
    pub acquiring: Option<Arc<Notify>>,
    pub committed: Option<Arc<CommitBarrier>>,
}

impl ConversationStore for Intercept {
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
        if self.fault == Fault::Admission
            && let Some(barrier) = &self.committed
        {
            barrier.hold()?;
        }
        self.inner.resolve(r, w)
    }
    fn acquire_writer(
        &self,
        id: ConversationId,
        w: &Wait,
    ) -> Result<Option<Self::Writer>, StoreError> {
        if let Some(signal) = &self.acquiring {
            signal.notify_one();
        }
        self.inner.acquire_writer(id, w)
    }
    fn release_writer(&self, writer: Self::Writer) -> Result<(), StoreError> {
        self.inner.release_writer(writer)?;
        if self.fault == Fault::ReleaseError {
            return Err(StoreError::TimedOut);
        }
        if self.fault == Fault::Release
            && let Some(barrier) = &self.committed
        {
            barrier.hold()?;
        }
        Ok(())
    }
    fn append(
        &self,
        writer: &mut Self::Writer,
        r: AppendMessages,
        w: &Wait,
    ) -> Result<CommitReceipt, StoreError> {
        let role = r.messages.first().map(|m| m.message.role);
        let operation = r.operation_id;
        if self.fault == Fault::Assistant && role == Some(Role::Assistant) {
            return Err(StoreError::TimedOut);
        }
        if self.fault == Fault::SteerUser
            && role == Some(Role::User)
            && r.messages.first().is_some_and(|m| m.message.text() == "s1")
        {
            return Err(StoreError::TimedOut);
        }
        let result = self.inner.append(writer, r, w);
        if result.is_ok()
            && role == Some(Role::Tool)
            && let Some(barrier) = &self.committed
        {
            barrier.hold()?;
        }
        if result.is_ok() && self.fault == Fault::ToolResult && role == Some(Role::Tool) {
            return Err(StoreError::OutcomeUnknown { operation });
        }
        result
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
