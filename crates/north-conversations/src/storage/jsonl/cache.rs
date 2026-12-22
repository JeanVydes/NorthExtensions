//! Bounded derived cache for immutable closed JSONL segments.
//!
//! Closed segments (`effective_metadata.next.is_some()`) are strictly
//! immutable on disk once published. Caching their validated [`SegmentScan`]
//! summaries behind file `(len, modified)` verification avoids re-reading,
//! re-decoding, re-encoding, and re-hashing the entire historical chain on
//! every longitudinal operation while keeping JSONL files the sole source of
//! truth and running full canonical validation on reopen/restart or any file
//! metadata change.

use crate::storage::jsonl::recovery::scan::SegmentScan;
use crate::{ConversationId, SegmentId};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// Maximum validated closed segments retained in memory per store handle.
const MAX_CACHED_SEGMENTS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileStamp {
    pub len: u64,
    pub modified: Option<SystemTime>,
}

struct Entry {
    stamp: FileStamp,
    scan: Arc<SegmentScan>,
}

#[derive(Default)]
struct CacheInner {
    entries: HashMap<(ConversationId, SegmentId), Entry>,
    order: VecDeque<(ConversationId, SegmentId)>,
}

/// Thread-safe bounded derived cache of immutable closed segment scans.
#[derive(Default)]
pub(crate) struct ClosedSegmentCache {
    inner: Mutex<CacheInner>,
}

impl std::fmt::Debug for ClosedSegmentCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClosedSegmentCache").finish_non_exhaustive()
    }
}

impl ClosedSegmentCache {
    pub(crate) fn get(
        &self,
        conversation: ConversationId,
        segment: SegmentId,
        stamp: FileStamp,
    ) -> Option<Arc<SegmentScan>> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.entries.get(&(conversation, segment))?;
        (entry.stamp == stamp && entry.scan.effective_metadata.next.is_some())
            .then(|| Arc::clone(&entry.scan))
    }

    pub(crate) fn insert(
        &self,
        conversation: ConversationId,
        segment: SegmentId,
        stamp: FileStamp,
        scan: Arc<SegmentScan>,
    ) {
        if scan.effective_metadata.next.is_none() {
            return;
        }
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (conversation, segment);
        if let std::collections::hash_map::Entry::Occupied(mut e) = guard.entries.entry(key) {
            e.insert(Entry { stamp, scan });
            return;
        }
        while guard.entries.len() >= MAX_CACHED_SEGMENTS {
            let Some(oldest) = guard.order.pop_front() else {
                break;
            };
            guard.entries.remove(&oldest);
        }
        guard.order.push_back(key);
        guard.entries.insert(key, Entry { stamp, scan });
    }

    pub(crate) fn invalidate_conversation(&self, conversation: ConversationId) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.entries.retain(|(conv, _), _| *conv != conversation);
        guard.order.retain(|(conv, _)| *conv != conversation);
    }
}
