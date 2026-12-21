//! Envelope DTO: identity, sequence, and the adjacently tagged item.

use super::CodecError;
use super::commit::CommitWire;
use super::metadata::MetadataWire;
use crate::{ConversationItem, ConversationRecord, ItemId, Sequence};
use serde::{Deserialize, Serialize};
use std::str::FromStr;

#[derive(Serialize, Deserialize)]
pub(crate) struct RecordWire {
    pub id: String,
    pub sequence: u64,
    #[serde(flatten)]
    pub item: ItemWire,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub(crate) enum ItemWire {
    Metadata(MetadataWire),
    Message(norte_core::Message),
    MessageWithEvidence(norte_core::Message, crate::MessageEvidence),
    Commit(CommitWire),
}

impl RecordWire {
    pub fn from_record(record: &ConversationRecord) -> Self {
        Self {
            id: record.id.to_string(),
            sequence: record.sequence.get(),
            item: match &record.data {
                ConversationItem::Metadata(metadata) => {
                    ItemWire::Metadata(MetadataWire::from_metadata(metadata))
                }
                ConversationItem::Message(message) => ItemWire::Message(message.clone()),
                ConversationItem::MessageWithEvidence(message, evidence) => {
                    ItemWire::MessageWithEvidence(message.clone(), evidence.clone())
                }
                ConversationItem::Commit(commit) => {
                    ItemWire::Commit(CommitWire::from_commit(commit))
                }
            },
        }
    }
}

impl TryFrom<RecordWire> for ConversationRecord {
    type Error = CodecError;

    fn try_from(wire: RecordWire) -> Result<Self, Self::Error> {
        let id = ItemId::from_str(&wire.id).map_err(|_| CodecError::InvalidRecord)?;
        let data = match wire.item {
            ItemWire::Metadata(metadata) => ConversationItem::Metadata(
                crate::ConversationMetadata::try_from(metadata)
                    .map_err(|_| CodecError::InvalidMetadata)?,
            ),
            ItemWire::Message(message) => ConversationItem::Message(message),
            ItemWire::MessageWithEvidence(message, evidence) => {
                ConversationItem::MessageWithEvidence(message, evidence)
            }
            ItemWire::Commit(commit) => ConversationItem::Commit(
                crate::Commit::try_from(commit).map_err(|_| CodecError::InvalidCommit)?,
            ),
        };
        Ok(Self {
            id,
            sequence: Sequence::new(wire.sequence),
            data,
        })
    }
}
