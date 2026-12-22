//! Generic asynchronous tool-completion notification contract.
//!
//! Tool providers whose work outlives an originating tool call may publish a
//! [`ToolNotificationSource`] without depending on the Agent Loop or
//! Conversations. Consumers discover providers with
//! `ExtensionContext::require_all_with_origin` so every notification is bound
//! to the host-authenticated provider `ExtensionId`.

use norte_core::{CorrelationId, Message};
use north_extension_api::ServiceContract;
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

/// Source of asynchronous notifications published by a tool provider.
pub trait ToolNotificationSource: Send + Sync {
    /// Registers a bounded receiver for future notifications emitted by this
    /// provider. A slow or dropped receiver must never block worker execution.
    fn subscribe(&self) -> mpsc::Receiver<ToolNotification>;

    /// Returns whether `correlation` still has active or retained work that may
    /// emit notifications later. Used by consumers to avoid evicting live
    /// correlations under bounded map pressure.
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
