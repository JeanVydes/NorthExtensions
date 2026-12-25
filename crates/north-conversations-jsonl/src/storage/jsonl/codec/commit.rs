//! Commit DTOs: canonical scalar spellings only.

use super::CodecError;
use crate::model::{Commit, CommitKind};
use jiff::Timestamp;
use norte_core::Digest;
use north_conversations::{ContentRevision, OperationId, Revision, SegmentId};
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;
use std::str::FromStr;

#[derive(Serialize, Deserialize)]
pub(crate) struct CommitWire {
    pub operation_id: String,
    pub previous_revision: u64,
    pub revision: u64,
    pub content_revision: u64,
    pub committed_at: String,
    pub record_count: u64,
    pub kind: KindWire,
    pub request_digest: String,
    pub digest: String,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub(crate) enum KindWire {
    Create,
    Append,
    Rename,
    Transition {
        successor: String,
        seed_digest: String,
    },
    Seed {
        predecessor: String,
    },
}

impl KindWire {
    pub fn from_kind(kind: &CommitKind) -> Self {
        match kind {
            CommitKind::Create => Self::Create,
            CommitKind::Append => Self::Append,
            CommitKind::Rename => Self::Rename,
            CommitKind::Transition {
                successor,
                seed_digest,
            } => Self::Transition {
                successor: successor.to_string(),
                seed_digest: seed_digest.to_string(),
            },
            CommitKind::Seed { predecessor } => Self::Seed {
                predecessor: predecessor.to_string(),
            },
        }
    }

    pub fn into_kind(self) -> Result<CommitKind, CodecError> {
        match self {
            Self::Create => Ok(CommitKind::Create),
            Self::Append => Ok(CommitKind::Append),
            Self::Rename => Ok(CommitKind::Rename),
            Self::Transition {
                successor,
                seed_digest,
            } => Ok(CommitKind::Transition {
                successor: SegmentId::from_str(&successor)
                    .map_err(|_| CodecError::InvalidCommit)?,
                seed_digest: Digest::from_str(&seed_digest)
                    .map_err(|_| CodecError::InvalidCommit)?,
            }),
            Self::Seed { predecessor } => Ok(CommitKind::Seed {
                predecessor: SegmentId::from_str(&predecessor)
                    .map_err(|_| CodecError::InvalidCommit)?,
            }),
        }
    }
}

impl CommitWire {
    pub fn from_commit(commit: &Commit) -> Self {
        Self {
            operation_id: commit.operation_id.to_string(),
            previous_revision: commit.previous_revision.get(),
            revision: commit.revision.get(),
            content_revision: commit.content_revision.get(),
            committed_at: commit.committed_at.to_string(),
            record_count: commit.record_count.get(),
            kind: KindWire::from_kind(&commit.kind),
            request_digest: commit.request_digest.to_string(),
            digest: commit.digest.to_string(),
        }
    }
}

impl TryFrom<CommitWire> for Commit {
    type Error = CodecError;

    fn try_from(wire: CommitWire) -> Result<Self, Self::Error> {
        Ok(Self {
            operation_id: OperationId::from_str(&wire.operation_id)
                .map_err(|_| CodecError::InvalidCommit)?,
            previous_revision: Revision::new(wire.previous_revision),
            revision: Revision::new(wire.revision),
            content_revision: ContentRevision::new(wire.content_revision),
            committed_at: wire
                .committed_at
                .parse::<Timestamp>()
                .map_err(|_| CodecError::InvalidCommit)?,
            record_count: NonZeroU64::new(wire.record_count).ok_or(CodecError::InvalidCommit)?,
            kind: wire.kind.into_kind()?,
            request_digest: Digest::from_str(&wire.request_digest)
                .map_err(|_| CodecError::InvalidCommit)?,
            digest: Digest::from_str(&wire.digest).map_err(|_| CodecError::InvalidCommit)?,
        })
    }
}
