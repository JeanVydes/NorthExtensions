//! Envelope DTO: identity, sequence, and the adjacently tagged item.

use super::CodecError;
use super::commit::CommitWire;
use super::metadata::MetadataWire;
use north_conversations::{ConversationItem, ConversationRecord, ItemId, Sequence};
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
    Message(MessageWire),
    Commit(CommitWire),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MessageWire {
    pub message: norte_core::Message,
    pub provenance: ProvenanceWire,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<north_conversations::MessageEvidence>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub(crate) enum ProvenanceWire {
    User,
    Model,
    Extension(String),
}

impl ProvenanceWire {
    pub(crate) fn from_provenance(provenance: &north_conversations::MessageProvenance) -> Self {
        match provenance {
            north_conversations::MessageProvenance::User => Self::User,
            north_conversations::MessageProvenance::Model => Self::Model,
            north_conversations::MessageProvenance::Extension(id) => {
                Self::Extension(id.as_str().to_owned())
            }
        }
    }

    pub(crate) fn into_provenance(
        self,
    ) -> Result<north_conversations::MessageProvenance, CodecError> {
        match self {
            Self::User => Ok(north_conversations::MessageProvenance::User),
            Self::Model => Ok(north_conversations::MessageProvenance::Model),
            Self::Extension(id) => north_extension_api::ExtensionId::new(id)
                .map(north_conversations::MessageProvenance::Extension)
                .map_err(|_| CodecError::InvalidRecord),
        }
    }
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
                ConversationItem::Message {
                    message,
                    provenance,
                    evidence,
                } => ItemWire::Message(MessageWire {
                    message: message.as_ref().clone(),
                    provenance: ProvenanceWire::from_provenance(provenance),
                    evidence: (!evidence.is_empty()).then(|| evidence.clone()),
                }),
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
                north_conversations::ConversationMetadata::try_from(metadata)
                    .map_err(|_| CodecError::InvalidMetadata)?,
            ),
            ItemWire::Message(message_wire) => {
                let provenance = message_wire.provenance.into_provenance()?;
                let evidence = match message_wire.evidence {
                    None => north_conversations::MessageEvidence::default(),
                    Some(evidence) if !evidence.is_empty() => evidence,
                    Some(_) => return Err(CodecError::NonCanonical),
                };
                ConversationItem::Message {
                    message: Box::new(message_wire.message),
                    provenance,
                    evidence,
                }
            }
            ItemWire::Commit(commit) => ConversationItem::Commit(
                north_conversations::Commit::try_from(commit)
                    .map_err(|_| CodecError::InvalidCommit)?,
            ),
        };
        Ok(Self {
            id,
            sequence: Sequence::new(wire.sequence),
            data,
        })
    }
}
