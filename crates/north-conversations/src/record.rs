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

/// Content of a stored record. This is the complete version-2 item set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConversationItem {
    /// Segment metadata.
    Metadata(ConversationMetadata),
    /// A complete native message with mandatory application provenance and
    /// optional host evidence.
    Message {
        /// Complete native message, preserved without transformation.
        message: Box<norte_core::Message>,
        /// Semantic application origin committed with the message.
        provenance: crate::MessageProvenance,
        /// Optional host evidence committed with the message.
        evidence: crate::MessageEvidence,
    },
    /// Transaction boundary and integrity proof.
    Commit(Commit),
}

impl ConversationItem {
    /// Builds a message record item with mandatory application provenance.
    #[must_use]
    pub fn message(
        message: norte_core::Message,
        provenance: crate::MessageProvenance,
        evidence: crate::MessageEvidence,
    ) -> Self {
        Self::Message {
            message: Box::new(message),
            provenance,
            evidence,
        }
    }
}
