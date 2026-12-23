//! RAII acknowledgment guard for tracked tool notifications.

use norte_core::CorrelationId;
use north_tools::NotificationAck;
use std::sync::Arc;
use uuid::Uuid;

/// Ensures every popped notification from a tracked [`north_tools::ToolNotificationSource`]
/// is acknowledged once resolved or dropped, releasing its provider-side in-transit pin.
pub(super) struct AckGuard<'a> {
    ack: Option<&'a Arc<dyn NotificationAck>>,
    id: Uuid,
    correlation: CorrelationId,
    done: bool,
}

impl<'a> AckGuard<'a> {
    pub(super) fn new(
        ack: Option<&'a Arc<dyn NotificationAck>>,
        id: Uuid,
        correlation: CorrelationId,
    ) -> Self {
        Self {
            ack,
            id,
            correlation,
            done: false,
        }
    }

    pub(super) fn finish(&mut self) {
        if !self.done {
            self.done = true;
            if let Some(ack) = self.ack {
                ack.acknowledge(self.id, self.correlation);
            }
        }
    }
}

impl Drop for AckGuard<'_> {
    fn drop(&mut self) {
        self.finish();
    }
}
