//! The single envelope of every stored line.

use crate::commit::Commit;
use crate::identity::{ItemId, Sequence};
use crate::metadata::ConversationMetadata;

/// One stored record: an identity, its segment-local position, and content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationRecord {
    /// Record identity, independent of its physical position.
    pub id: ItemId,
    /// Strictly consecutive position inside the segment file.
    pub sequence: Sequence,
    /// Typed record content.
    pub data: ConversationItem,
}

/// Content of a stored record. This is the complete version-1 item set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConversationItem {
    /// Segment metadata.
    Metadata(ConversationMetadata),
    /// A complete native message, preserved without transformation.
    Message(norte_core::Message),
    /// Transaction boundary and integrity proof.
    Commit(Commit),
}
