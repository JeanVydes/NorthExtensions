//! The single canonical storage contract for conversations.
//!
//! Every operation is blocking and commits completely before returning;
//! there is no open-transaction state between calls. Async consumers must
//! run these operations as owned blocking work and collect completion.

use crate::commit::CommitReceipt;
use crate::error::StoreError;
use crate::history::{
    ConversationInfo, ConversationPage, ConversationQuery, ConversationSnapshot, MessageEntry,
    MessagePage, MessageRef, ReadRequest,
};
use crate::identity::{ConversationId, ItemId, SegmentId};
use crate::mutation::{
    AppendMessages, CreateConversation, ForkConversation, RenameConversation, RevertConversation,
    TransitionConversation,
};
use crate::writer::Wait;

/// Storage of complete conversational histories, independent of any
/// execution, agent, model, or tool concepts.
pub trait ConversationStore: Send + Sync {
    /// Non-clonable logical-writer ownership for one conversation.
    type Writer: Send;

    /// Creates a conversation atomically.
    ///
    /// # Errors
    ///
    /// Returns the original receipt for an exact retry, `RetiredConversation`
    /// for a deleted identity, and `AlreadyExists` for a different creation.
    fn create(&self, request: CreateConversation, wait: &Wait)
    -> Result<CommitReceipt, StoreError>;

    /// Lists conversations in identity order, isolating corrupt entries.
    ///
    /// # Errors
    ///
    /// Fails only for backend enumeration failures or a cancelled/timed-out wait.
    fn list(&self, query: ConversationQuery, wait: &Wait) -> Result<ConversationPage, StoreError>;

    /// Returns active information, or `None` when absent.
    ///
    /// # Errors
    ///
    /// Returns `Corrupt` when the stored conversation is invalid.
    fn get(&self, id: ConversationId, wait: &Wait) -> Result<Option<ConversationInfo>, StoreError>;

    /// Returns a snapshot of the active segment head, or `None` when absent.
    ///
    /// # Errors
    ///
    /// Returns `Corrupt` when the stored conversation is invalid.
    fn head(
        &self,
        id: ConversationId,
        wait: &Wait,
    ) -> Result<Option<ConversationSnapshot>, StoreError>;

    /// Returns a snapshot of one published segment, or `None` when the
    /// conversation or segment is not part of the published chain.
    ///
    /// # Errors
    ///
    /// Returns `Corrupt` when the stored conversation is invalid.
    fn snapshot(
        &self,
        id: ConversationId,
        segment: SegmentId,
        wait: &Wait,
    ) -> Result<Option<ConversationSnapshot>, StoreError>;

    /// Returns the published information of one segment belonging to the
    /// conversation, or `None` when the conversation or segment is absent.
    ///
    /// Only committed successor segments are visible; prepared but
    /// unpublished files are never exposed.
    ///
    /// # Errors
    ///
    /// Returns `Corrupt` when the published chain is invalid.
    fn segment_info(
        &self,
        id: ConversationId,
        segment: SegmentId,
        wait: &Wait,
    ) -> Result<Option<ConversationInfo>, StoreError>;

    /// Reads one bounded page through a snapshot.
    ///
    /// # Errors
    ///
    /// Returns `SnapshotUnavailable` when the snapshot is no longer readable
    /// and `InvalidInput::InconsistentSnapshot` when it does not identify a
    /// commit of its segment.
    fn read(&self, request: ReadRequest, wait: &Wait) -> Result<MessagePage, StoreError>;

    /// Resolves one historical message reference.
    ///
    /// Absence is `Ok(None)`.
    ///
    /// # Errors
    ///
    /// Returns `Corrupt` when the containing segment is invalid.
    fn resolve(
        &self,
        reference: MessageRef,
        wait: &Wait,
    ) -> Result<Option<MessageEntry>, StoreError>;

    /// Finds the most recent published entry matching `item_id` anywhere in
    /// `conversation`'s published segment chain, walking backwards from head.
    ///
    /// Absence is `Ok(None)`.
    ///
    /// # Errors
    ///
    /// Returns `Corrupt` when the published chain or containing segment is invalid.
    fn find_item(
        &self,
        conversation: ConversationId,
        item_id: ItemId,
        wait: &Wait,
    ) -> Result<Option<MessageEntry>, StoreError> {
        let Some(head) = self.head(conversation, wait)? else {
            return Ok(None);
        };
        let mut visited = std::collections::BTreeSet::new();
        let mut current = Some(head.segment_id);
        while let Some(segment_id) = current {
            if !visited.insert(segment_id) {
                return Err(StoreError::Corrupt(crate::ConversationIssue {
                    conversation,
                    segment: Some(segment_id),
                    sequence: None,
                    reason: crate::CorruptionReason::Cycle,
                }));
            }
            if let Some(entry) = self.resolve(
                MessageRef {
                    conversation_id: conversation,
                    segment_id,
                    item_id,
                },
                wait,
            )? {
                return Ok(Some(entry));
            }
            let Some(info) = self.segment_info(conversation, segment_id, wait)? else {
                return Ok(None);
            };
            current = info.metadata.previous;
        }
        Ok(None)
    }

    /// Returns the configured maximum records allowed per segment, if bounded.
    fn max_segment_records(&self) -> Option<u64> {
        None
    }

    /// Acquires the logical writer of a conversation, waiting per `wait`.
    ///
    /// Returns `None` when the conversation does not exist.
    ///
    /// # Errors
    ///
    /// Returns `Cancelled` or `TimedOut` when the wait ends first.
    fn acquire_writer(
        &self,
        id: ConversationId,
        wait: &Wait,
    ) -> Result<Option<Self::Writer>, StoreError>;

    /// Releases a writer without modifying history.
    ///
    /// # Errors
    ///
    /// Returns `InvalidWriter` for a handle from another backend.
    fn release_writer(&self, writer: Self::Writer) -> Result<(), StoreError>;

    /// Appends messages under a held writer as one durable commit.
    ///
    /// # Errors
    ///
    /// Returns `RevisionConflict` for a stale expectation and the original
    /// receipt for an exact retry.
    fn append(
        &self,
        writer: &mut Self::Writer,
        request: AppendMessages,
        wait: &Wait,
    ) -> Result<CommitReceipt, StoreError>;

    /// Renames a conversation; does not change its content revision and
    /// does not require the logical writer.
    ///
    /// # Errors
    ///
    /// Returns the original receipt for an exact retry and `NotFound` when
    /// the conversation does not exist.
    fn rename(
        &self,
        id: ConversationId,
        request: RenameConversation,
        wait: &Wait,
    ) -> Result<CommitReceipt, StoreError>;

    /// Publishes a successor segment replacing the operative history.
    ///
    /// # Errors
    ///
    /// Returns `RevisionConflict` for a stale expectation and the original
    /// receipt for an exact retry.
    fn transition(
        &self,
        writer: &mut Self::Writer,
        request: TransitionConversation,
        wait: &Wait,
    ) -> Result<CommitReceipt, StoreError>;

    /// Forks an independent conversation from a message prefix.
    ///
    /// Returns `Ok(None)` when the source reference does not resolve.
    ///
    /// # Errors
    ///
    /// Returns `RetiredConversation` for a deleted destination and
    /// `AlreadyExists` for a different existing destination.
    fn fork(
        &self,
        request: ForkConversation,
        wait: &Wait,
    ) -> Result<Option<CommitReceipt>, StoreError>;

    /// Publishes a reverted prefix as a successor segment.
    ///
    /// Returns `Ok(None)` when the source reference does not resolve.
    ///
    /// # Errors
    ///
    /// Returns `RevisionConflict` for a stale expectation and
    /// `InvalidInput::InvalidSource` for another conversation's reference.
    fn revert(
        &self,
        writer: &mut Self::Writer,
        request: RevertConversation,
        wait: &Wait,
    ) -> Result<Option<CommitReceipt>, StoreError>;

    /// Deletes a whole conversation and consumes its writer.
    ///
    /// # Errors
    ///
    /// Returns `DeleteIncomplete` when the durable deletion decision was
    /// recorded but physical removal did not finish.
    fn delete(&self, writer: Self::Writer, wait: &Wait) -> Result<(), StoreError>;
}
