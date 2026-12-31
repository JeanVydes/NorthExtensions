//! RAII acknowledgment guard for tracked tool notifications.

use crate::identity::InputId;
use norte_core::CorrelationId;
use north_conversations::{ItemId, OperationId};
use north_extension_api::ExtensionId;
use north_tools::NotificationAck;
use sha2::{Digest, Sha256};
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

pub(super) fn map_visibility(
    visibility: north_tools::notifications::NotificationVisibility,
) -> north_conversations::ExtensionVisibility {
    match visibility {
        north_tools::notifications::NotificationVisibility::UserVisible => {
            north_conversations::ExtensionVisibility::UserVisible
        }
        north_tools::notifications::NotificationVisibility::ActivityOnly => {
            north_conversations::ExtensionVisibility::ActivityOnly
        }
        north_tools::notifications::NotificationVisibility::Internal => {
            north_conversations::ExtensionVisibility::Internal
        }
    }
}

pub(super) fn derive_ids(
    provider: &ExtensionId,
    id: Uuid,
) -> Option<(InputId, OperationId, ItemId)> {
    Some((
        InputId::from_uuid(derive_uuid("input", provider, id)),
        OperationId::from_uuid(derive_uuid("operation", provider, id)).ok()?,
        ItemId::from_uuid(derive_uuid("item", provider, id)).ok()?,
    ))
}

fn derive_uuid(domain: &str, provider: &ExtensionId, id: Uuid) -> Uuid {
    let mut hasher = Sha256::new();
    let prefix = format!("north.agent-loop.tool-notification/v1\0{domain}\0{provider}\0");
    hasher.update(prefix.as_bytes());
    hasher.update(id.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0_u8; 16];
    if let Some(head) = digest.get(..16) {
        for (target, source) in bytes.iter_mut().zip(head) {
            *target = *source;
        }
    }
    for (index, byte) in bytes.iter_mut().enumerate() {
        match index {
            6 => *byte = (*byte & 0x0f) | 0x70,
            8 => *byte = (*byte & 0x3f) | 0x80,
            _ => {}
        }
    }
    Uuid::from_bytes(bytes)
}
