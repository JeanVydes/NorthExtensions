//! Validated derivation of every path below the plugin directory.
//!
//! Only validated UUID identities become path components; names, model
//! identifiers, and message data never reach the filesystem layout.

use crate::storage::jsonl::cache::ClosedSegmentCache;
use north_conversations::{ConversationId, SegmentId};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// All directories and lock files of one plugin directory.
#[derive(Clone, Debug)]
pub struct Layout {
    root: PathBuf,
    closed_cache: Arc<ClosedSegmentCache>,
}

impl Layout {
    /// Creates a layout handle for an explicit plugin directory.
    #[must_use]
    pub fn new(plugin_directory: &Path) -> Self {
        Self {
            root: plugin_directory.to_path_buf(),
            closed_cache: Arc::new(ClosedSegmentCache::default()),
        }
    }

    /// Derived cache for validated immutable closed segments.
    pub(crate) fn closed_cache(&self) -> &ClosedSegmentCache {
        &self.closed_cache
    }

    /// The plugin directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Published conversations.
    #[must_use]
    pub fn data(&self) -> PathBuf {
        self.root.join("data")
    }

    /// Stable OS lock files, outside every deletable conversation folder.
    #[must_use]
    pub fn locks(&self) -> PathBuf {
        self.root.join("locks")
    }

    /// Unpublished preparations and pending deletions.
    #[must_use]
    pub fn staging(&self) -> PathBuf {
        self.root.join("staging")
    }

    /// Durable markers of explicitly deleted identities.
    #[must_use]
    pub fn retired(&self) -> PathBuf {
        self.root.join("retired")
    }

    /// Directory of one logical conversation.
    #[must_use]
    pub fn conversation_dir(&self, id: ConversationId) -> PathBuf {
        self.data().join(id.to_string())
    }

    /// Segment file of one segment inside its conversation directory.
    #[must_use]
    pub fn segment_file(&self, conversation: ConversationId, segment: SegmentId) -> PathBuf {
        self.conversation_dir(conversation)
            .join(format!("{segment}.jsonl"))
    }

    /// Logical-writer lock file of a conversation.
    #[must_use]
    pub fn writer_lock(&self, id: ConversationId) -> PathBuf {
        self.locks().join(format!("{id}.writer.lock"))
    }

    /// Commit lock file of a conversation.
    #[must_use]
    pub fn commit_lock(&self, id: ConversationId) -> PathBuf {
        self.locks().join(format!("{id}.commit.lock"))
    }

    /// Deterministic staging directory for deleting one conversation.
    ///
    /// Recovery derives this path from the typed identity alone, so an
    /// interrupted deletion is locatable after a crash at any point.
    #[must_use]
    pub fn delete_staging(&self, id: ConversationId) -> PathBuf {
        self.staging().join(format!("delete-{id}"))
    }

    /// Retired marker of a conversation identity.
    #[must_use]
    pub fn retired_marker(&self, id: ConversationId) -> PathBuf {
        self.retired().join(format!("{id}.retired"))
    }
}
