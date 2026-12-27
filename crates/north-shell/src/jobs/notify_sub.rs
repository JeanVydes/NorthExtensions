//! Per-subscriber queue, in-transit correlation tracking, and RAII ack handle.

use super::JobRegistry;
use norte_core::CorrelationId;
use north_shell_contract::JobId;
use north_tools::{NotificationAck, ToolNotification};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Weak};
use tokio::sync::mpsc;
use uuid::Uuid;

pub(crate) struct Subscriber {
    pub(super) id: u64,
    tracked: bool,
    pub(super) sender: mpsc::Sender<ToolNotification>,
    pub(super) pending: VecDeque<(JobId, CorrelationId)>,
    in_transit: HashMap<Uuid, CorrelationId>,
}

impl Subscriber {
    pub(super) fn new(id: u64, tracked: bool, sender: mpsc::Sender<ToolNotification>) -> Self {
        Self {
            id,
            tracked,
            sender,
            pending: VecDeque::new(),
            in_transit: HashMap::new(),
        }
    }

    pub(crate) fn pins_correlation(&self, correlation: CorrelationId) -> bool {
        !self.sender.is_closed()
            && (self.pending.iter().any(|(_, cid)| *cid == correlation)
                || self.in_transit.values().any(|cid| *cid == correlation))
    }

    pub(super) fn contains_job(&self, id: JobId) -> bool {
        self.pending.iter().any(|(job_id, _)| *job_id == id)
    }

    pub(super) fn record_sent(&mut self, id: JobId, correlation: CorrelationId) {
        if self.tracked {
            self.in_transit.insert(id.as_uuid(), correlation);
        }
    }
}

pub(super) struct SubscriberAck {
    pub(super) registry: Weak<JobRegistry>,
    pub(super) subscriber_id: u64,
}

impl NotificationAck for SubscriberAck {
    fn acknowledge(&self, id: Uuid, correlation: CorrelationId) {
        let Some(registry) = self.registry.upgrade() else {
            return;
        };
        if let Ok(mut subs) = registry.subscribers.lock()
            && let Some(sub) = subs.iter_mut().find(|s| s.id == self.subscriber_id)
            && sub.in_transit.get(&id) == Some(&correlation)
        {
            sub.in_transit.remove(&id);
        }
    }
}

impl Drop for SubscriberAck {
    fn drop(&mut self) {
        let Some(registry) = self.registry.upgrade() else {
            return;
        };
        if let Ok(mut subs) = registry.subscribers.lock() {
            subs.retain(|s| s.id != self.subscriber_id);
        }
    }
}

/// Thin `Arc`-backed handle implementing [`north_tools::ToolNotificationSource`]
/// so `subscribe()` can start the supervised notification retry pump lazily.
pub(crate) struct NotificationHandle(pub(crate) Arc<JobRegistry>);

impl north_tools::ToolNotificationSource for NotificationHandle {
    fn subscribe(&self) -> mpsc::Receiver<ToolNotification> {
        self.0.add_subscriber()
    }

    fn subscribe_tracked(
        &self,
    ) -> (
        mpsc::Receiver<ToolNotification>,
        Option<Arc<dyn NotificationAck>>,
    ) {
        self.0.add_tracked_subscriber()
    }

    fn is_correlation_active(&self, correlation: CorrelationId) -> bool {
        self.0.is_correlation_active(correlation)
    }

    fn dropped_count(&self) -> u64 {
        self.0.dropped_count()
    }
}
