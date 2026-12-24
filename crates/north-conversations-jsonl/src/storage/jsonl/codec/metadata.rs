//! Metadata DTOs: canonical scalar spellings only.

use super::CodecError;
use jiff::Timestamp;
use north_conversations::{
    ContentRevision, ConversationId, ConversationMetadata, ConversationName, SegmentId,
    SegmentOrigin,
};
use serde::{Deserialize, Serialize};
use std::str::FromStr;

#[derive(Serialize, Deserialize)]
pub(crate) struct MetadataWire {
    pub schema_version: u32,
    pub conversation_id: String,
    pub segment_id: String,
    pub name: String,
    pub created_at: String,
    pub segment_created_at: String,
    pub previous: Option<String>,
    pub next: Option<String>,
    pub origin: OriginWire,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub(crate) enum OriginWire {
    Original,
    Compaction {
        source: String,
        content_revision: u64,
    },
    Fork {
        source: MessageRefWire,
    },
    Revert {
        source: MessageRefWire,
    },
}

#[derive(Serialize, Deserialize)]
#[allow(
    clippy::struct_field_names,
    reason = "wire field names are the physical format"
)]
pub(crate) struct MessageRefWire {
    pub conversation_id: String,
    pub segment_id: String,
    pub item_id: String,
}

impl MessageRefWire {
    pub fn from_ref(reference: &north_conversations::MessageRef) -> Self {
        Self {
            conversation_id: reference.conversation_id.to_string(),
            segment_id: reference.segment_id.to_string(),
            item_id: reference.item_id.to_string(),
        }
    }

    pub fn into_ref(self) -> Result<north_conversations::MessageRef, CodecError> {
        Ok(north_conversations::MessageRef {
            conversation_id: ConversationId::from_str(&self.conversation_id)
                .map_err(|_| CodecError::InvalidMetadata)?,
            segment_id: SegmentId::from_str(&self.segment_id)
                .map_err(|_| CodecError::InvalidMetadata)?,
            item_id: north_conversations::ItemId::from_str(&self.item_id)
                .map_err(|_| CodecError::InvalidMetadata)?,
        })
    }
}

impl MetadataWire {
    pub fn from_metadata(metadata: &ConversationMetadata) -> Self {
        Self {
            schema_version: metadata.schema_version,
            conversation_id: metadata.conversation_id.to_string(),
            segment_id: metadata.segment_id.to_string(),
            name: metadata.name.as_str().to_owned(),
            created_at: metadata.created_at.to_string(),
            segment_created_at: metadata.segment_created_at.to_string(),
            previous: metadata.previous.map(|id| id.to_string()),
            next: metadata.next.map(|id| id.to_string()),
            origin: OriginWire::from_origin(&metadata.origin),
        }
    }
}

impl OriginWire {
    pub fn from_origin(origin: &SegmentOrigin) -> Self {
        match origin {
            SegmentOrigin::Original => Self::Original,
            SegmentOrigin::Compaction {
                source,
                content_revision,
            } => Self::Compaction {
                source: source.to_string(),
                content_revision: content_revision.get(),
            },
            SegmentOrigin::Fork { source } => Self::Fork {
                source: MessageRefWire::from_ref(source),
            },
            SegmentOrigin::Revert { source } => Self::Revert {
                source: MessageRefWire::from_ref(source),
            },
        }
    }

    pub fn into_origin(self) -> Result<SegmentOrigin, CodecError> {
        match self {
            Self::Original => Ok(SegmentOrigin::Original),
            Self::Compaction {
                source,
                content_revision,
            } => Ok(SegmentOrigin::Compaction {
                source: SegmentId::from_str(&source).map_err(|_| CodecError::InvalidMetadata)?,
                content_revision: ContentRevision::new(content_revision),
            }),
            Self::Fork { source } => Ok(SegmentOrigin::Fork {
                source: source.into_ref()?,
            }),
            Self::Revert { source } => Ok(SegmentOrigin::Revert {
                source: source.into_ref()?,
            }),
        }
    }
}

impl TryFrom<MetadataWire> for ConversationMetadata {
    type Error = CodecError;

    fn try_from(wire: MetadataWire) -> Result<Self, Self::Error> {
        Ok(Self {
            schema_version: wire.schema_version,
            conversation_id: ConversationId::from_str(&wire.conversation_id)
                .map_err(|_| CodecError::InvalidMetadata)?,
            segment_id: SegmentId::from_str(&wire.segment_id)
                .map_err(|_| CodecError::InvalidMetadata)?,
            name: ConversationName::new(wire.name).map_err(|_| CodecError::InvalidMetadata)?,
            created_at: wire
                .created_at
                .parse::<Timestamp>()
                .map_err(|_| CodecError::InvalidMetadata)?,
            segment_created_at: wire
                .segment_created_at
                .parse::<Timestamp>()
                .map_err(|_| CodecError::InvalidMetadata)?,
            previous: wire
                .previous
                .map(|value| SegmentId::from_str(&value))
                .transpose()
                .map_err(|_| CodecError::InvalidMetadata)?,
            next: wire
                .next
                .map(|value| SegmentId::from_str(&value))
                .transpose()
                .map_err(|_| CodecError::InvalidMetadata)?,
            origin: wire.origin.into_origin()?,
        })
    }
}
