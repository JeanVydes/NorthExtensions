//! Cross-record revision and metadata rules for one commit group.

use crate::model::{Commit, CommitKind, ConversationItem, ConversationRecord};
use north_conversations::{ContentRevision, ConversationMetadata, CorruptionReason, Revision};

use super::validate::{Buffered, Partial};

pub(crate) fn group_first_metadata(group: &[Buffered]) -> Option<&ConversationMetadata> {
    match group.first() {
        Some(Buffered {
            record:
                ConversationRecord {
                    data: ConversationItem::Metadata(metadata),
                    ..
                },
            ..
        }) => Some(metadata),
        _ => None,
    }
}

pub(crate) fn validate_revisions(
    state: &Partial,
    commit: &Commit,
    is_first: bool,
) -> Result<(), CorruptionReason> {
    use north_conversations::CorruptionReason::{InvalidRevision, InvalidTransition};
    let next_revision = commit
        .previous_revision
        .incremented()
        .map_err(|_| InvalidRevision)?;
    if next_revision != commit.revision {
        return Err(InvalidRevision);
    }
    match &commit.kind {
        CommitKind::Create => {
            if !is_first
                || commit.previous_revision != Revision::ZERO
                || commit.content_revision != ContentRevision::new(1)
            {
                return Err(InvalidTransition);
            }
            Ok(())
        }
        CommitKind::Seed { .. } => {
            if !is_first {
                return Err(InvalidTransition);
            }
            Ok(())
        }
        CommitKind::Append | CommitKind::Transition { .. } => {
            if is_first || commit.previous_revision != state.revision {
                return Err(InvalidRevision);
            }
            let expected = state
                .content_revision
                .incremented()
                .map_err(|_| InvalidRevision)?;
            if commit.content_revision != expected {
                return Err(InvalidRevision);
            }
            Ok(())
        }
        CommitKind::Rename => {
            if is_first
                || commit.previous_revision != state.revision
                || commit.content_revision != state.content_revision
            {
                return Err(InvalidRevision);
            }
            Ok(())
        }
    }
}
