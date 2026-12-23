//! Generic asynchronous tool-completion notification contract.
//!
//! Tool providers whose work outlives an originating tool call may publish a
//! [`ToolNotificationSource`] without depending on the Agent Loop or
//! Conversations. Consumers discover providers with
//! `ExtensionContext::require_all_with_origin` so every notification is bound
//! to the host-authenticated provider `ExtensionId`.

use norte_core::{CorrelationId, Message};
use north_extension_api::ServiceContract;
use std::sync::Arc;
use tokio::sync::mpsc;
use uuid::Uuid;

/// Recommended bounded queue capacity for a single notification subscriber.
pub const DEFAULT_NOTIFICATION_CAPACITY: usize = 128;

/// One asynchronous notification emitted by a tool provider after the
/// originating tool call has already settled.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolNotification {
    /// Stable provider-owned deduplication identity (for example derived from
    /// a job ID). Replaying the same notification reuses this identifier.
    pub id: Uuid,
    /// Opaque correlation session supplied by the caller on the originating
    /// [`norte_core::ToolContext`].
    pub correlation: CorrelationId,
    /// Native message payload delivered with host-authenticated extension
    /// provenance, never as human-authored input.
    pub message: Message,
}

/// Per-subscriber acknowledgment handle tying notification channel transit to
/// correlation lifetime. Dropping the handle releases any unacknowledged
/// in-transit pins for that subscriber.
pub trait NotificationAck: Send + Sync {
    /// Confirms that the consumer has popped and resolved `id` for
    /// `correlation`, allowing the provider to release its in-transit pin.
    fn acknowledge(&self, id: Uuid, correlation: CorrelationId);
}

/// Source of asynchronous notifications published by a tool provider.
pub trait ToolNotificationSource: Send + Sync {
    /// Registers a bounded receiver for future notifications emitted by this
    /// provider. A slow or dropped receiver must never block worker execution.
    fn subscribe(&self) -> mpsc::Receiver<ToolNotification>;

    /// Registers a bounded receiver paired with a per-subscriber
    /// [`NotificationAck`] handle so correlations stay pinned while accepted
    /// notifications remain in transit inside the channel buffer.
    fn subscribe_tracked(
        &self,
    ) -> (
        mpsc::Receiver<ToolNotification>,
        Option<Arc<dyn NotificationAck>>,
    ) {
        (self.subscribe(), None)
    }

    /// Returns whether `correlation` still has active, retained, queued, or
    /// unacknowledged in-transit work that may deliver notifications later.
    fn is_correlation_active(&self, _correlation: CorrelationId) -> bool {
        false
    }

    /// Returns the number of notifications dropped after backpressure or
    /// retention eviction prevented delivery to a subscriber.
    fn dropped_count(&self) -> u64 {
        0
    }
}

/// Service contract published by tool providers emitting asynchronous updates.
pub struct ToolNotificationContract;

impl ServiceContract for ToolNotificationContract {
    type Service = dyn ToolNotificationSource;

    const ID: &'static str = "north.tools.notifications";
    const VERSION: &'static str = "0.1.0";
}
