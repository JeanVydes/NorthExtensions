//! Identity-ordered listing that isolates corrupt conversations.

use crate::config::StorageConfig;
use crate::storage::jsonl::history::execute_get;
use crate::storage::jsonl::layout::Layout;
use north_conversations::{
    ConversationId, ConversationIssue, ConversationListing, ConversationPage, ConversationQuery,
    CorruptionReason, StoreError,
};
use std::collections::BTreeSet;
use std::str::FromStr;

/// Executes one keyset listing page ordered by conversation identity.
pub(crate) fn execute_list(
    layout: &Layout,
    config: &StorageConfig,
    query: &ConversationQuery,
    wait: &north_conversations::Wait,
) -> Result<ConversationPage, StoreError> {
    let data_dir = layout.data();
    let mut ids: BTreeSet<ConversationId> = BTreeSet::new();
    if data_dir.exists() {
        for name in crate::storage::jsonl::filesystem::entry_names(&data_dir)? {
            if let Ok(id) = ConversationId::from_str(&name) {
                ids.insert(id);
            }
        }
    }
    let mut entries: Vec<ConversationListing> = Vec::new();
    let mut next: Option<ConversationId> = None;
    for id in ids {
        if let Some(after) = query.after
            && id <= after
        {
            continue;
        }
        if entries.len() >= query.limit.get() {
            next = entries.last().map(listing_id);
            break;
        }
        // One commit lock at a time, per conversation: listing never
        // blocks on the logical writer and never holds two locks.
        let _guard = crate::storage::jsonl::locking::acquire_commit(&layout.commit_lock(id), wait)?;
        match execute_get(layout, config, id) {
            Ok(Some(info)) => entries.push(ConversationListing::Available(info)),
            Ok(None) => {
                // Deleted between enumeration and read; not a listing entry.
            }
            Err(StoreError::Corrupt(issue)) => {
                entries.push(ConversationListing::Unavailable { id, reason: issue });
            }
            Err(StoreError::UnsupportedFormat { .. }) => {
                entries.push(ConversationListing::Unavailable {
                    id,
                    reason: ConversationIssue {
                        conversation: id,
                        segment: None,
                        sequence: None,
                        reason: CorruptionReason::InvalidMetadata,
                    },
                });
            }
            Err(error) => return Err(error),
        }
    }
    Ok(ConversationPage { entries, next })
}

fn listing_id(listing: &ConversationListing) -> ConversationId {
    match listing {
        ConversationListing::Available(info) => info.metadata.conversation_id,
        ConversationListing::Unavailable { id, .. } => *id,
    }
}
