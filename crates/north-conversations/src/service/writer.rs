//! Backend-independent logical writer ownership.

use std::any::Any;
use std::sync::Arc;

/// Private identity of one adapted store instance.
///
/// Writer handles are tied to the instance that issued them; a handle from
/// another instance is rejected before any backend operation.
pub(super) struct StoreIdentity {
    _private: (),
}

impl StoreIdentity {
    #[cfg(feature = "jsonl")]
    pub(super) fn new() -> Self {
        Self { _private: () }
    }
}

/// Owned writer of one conversation, independent of the backend type.
///
/// It represents actual acquired ownership, is not clonable and holds no
/// public backend handle. Dropping it drops the backend writer and its
/// resources.
pub struct ConversationWriter {
    #[allow(
        dead_code,
        reason = "fields are consumed by the JSONL service adapter when that feature is enabled"
    )]
    pub(super) owner: Arc<StoreIdentity>,
    #[allow(
        dead_code,
        reason = "fields are consumed by the JSONL service adapter when that feature is enabled"
    )]
    pub(super) writer: Box<dyn Any + Send>,
}
