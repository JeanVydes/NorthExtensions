//! Bounded derived cache for immutable closed JSONL segments.
//!
//! Closed segments (`effective_metadata.next.is_some()`) are strictly
//! immutable on disk once published. Caching their validated [`SegmentScan`]
//! summaries behind file `(len, modified, content_digest)` verification avoids
//! re-parsing, re-decoding, and re-validating the entire historical chain on
//! every longitudinal operation while keeping JSONL files the sole source of
//! truth, enforcing both entry-count and byte memory bounds, and catching even
//! same-length, same-mtime on-disk corruption (`C9-A08`, `H42`).

use crate::storage::jsonl::recovery::scan::SegmentScan;
use north_conversations::{ConversationId, SegmentId};
use sha2::{Digest as _, Sha256};
use std::collections::{HashMap, VecDeque};
use std::io::Read as _;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// Maximum validated closed segments retained in memory per store handle.
const MAX_CACHED_SEGMENTS: usize = 4096;
/// Maximum estimated memory retained for cached closed segment summaries.
const MAX_CACHED_BYTES: usize = 32 * 1024 * 1024;
/// Fixed streaming read buffer for file content digest verification.
const DIGEST_BUF_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileStamp {
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub content_digest: [u8; 32],
}

/// Computes a SHA-256 digest over the exact on-disk segment bytes using a
/// bounded read buffer (no JSONL parsing or full-file buffering).
///
/// Rejects symlinks and non-regular files (such as FIFOs) before opening.
pub(crate) fn file_digest(path: &Path) -> Result<[u8; 32], north_conversations::StoreError> {
    let mut file = crate::storage::jsonl::filesystem::open_read(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0_u8; DIGEST_BUF_BYTES].into_boxed_slice();
    loop {
        let n = file.read(&mut buf).map_err(|error| {
            crate::storage::jsonl::filesystem::backend(
                north_conversations::StorageOperation::Read,
                error,
            )
        })?;
        if n == 0 {
            break;
        }
        if let Some(chunk) = buf.get(..n) {
            hasher.update(chunk);
        }
    }
    Ok(hasher.finalize().into())
}

fn estimate_scan_bytes(scan: &SegmentScan) -> usize {
    let ids_bytes = scan
        .ids
        .len()
        .saturating_mul(std::mem::size_of::<north_conversations::ItemId>().saturating_add(16));
    let ops_bytes = scan.operations.len().saturating_mul(std::mem::size_of::<
        crate::storage::jsonl::recovery::CommitInfo,
    >());
    std::mem::size_of::<SegmentScan>()
        .saturating_add(ids_bytes)
        .saturating_add(ops_bytes)
        .saturating_add(256)
}

struct Entry {
    stamp: FileStamp,
    bytes: usize,
    scan: Arc<SegmentScan>,
}

#[derive(Default)]
struct CacheInner {
    entries: HashMap<(ConversationId, SegmentId), Entry>,
    order: VecDeque<(ConversationId, SegmentId)>,
    total_bytes: usize,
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
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (conversation, segment);
        let valid = guard
            .entries
            .get(&key)
            .is_some_and(|e| e.stamp == stamp && e.scan.effective_metadata.next.is_some());
        if valid {
            return guard.entries.get(&key).map(|e| Arc::clone(&e.scan));
        }
        if let Some(stale) = guard.entries.remove(&key) {
            guard.total_bytes = guard.total_bytes.saturating_sub(stale.bytes);
            guard.order.retain(|k| *k != key);
        }
        None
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
        let bytes = estimate_scan_bytes(&scan);
        if bytes > MAX_CACHED_BYTES {
            return;
        }
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (conversation, segment);
        if let Some(prev) = guard.entries.remove(&key) {
            guard.total_bytes = guard.total_bytes.saturating_sub(prev.bytes);
            guard.order.retain(|k| *k != key);
        }
        while !guard.entries.is_empty()
            && (guard.entries.len() >= MAX_CACHED_SEGMENTS
                || guard.total_bytes.saturating_add(bytes) > MAX_CACHED_BYTES)
        {
            let Some(oldest) = guard.order.pop_front() else {
                break;
            };
            if let Some(evicted) = guard.entries.remove(&oldest) {
                guard.total_bytes = guard.total_bytes.saturating_sub(evicted.bytes);
            }
        }
        guard.total_bytes = guard.total_bytes.saturating_add(bytes);
        guard.order.push_back(key);
        guard.entries.insert(key, Entry { stamp, bytes, scan });
    }

    pub(crate) fn invalidate_conversation(&self, conversation: ConversationId) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut removed_bytes = 0_usize;
        guard.entries.retain(|(conv, _), entry| {
            if *conv == conversation {
                removed_bytes = removed_bytes.saturating_add(entry.bytes);
                false
            } else {
                true
            }
        });
        guard.total_bytes = guard.total_bytes.saturating_sub(removed_bytes);
        guard.order.retain(|(conv, _)| *conv != conversation);
    }
}
