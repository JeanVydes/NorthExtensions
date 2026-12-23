//! Supervised intake of generic asynchronous tool notifications.
//!
//! Each notification provider is discovered via `require_all_with_origin`, so
//! every delivered message carries the host-authenticated provider
//! `ExtensionId` and passes the fail-closed `[authority]` check. Correlations
//! map an opaque `norte_core::CorrelationId` to the originating `ConversationId` so
//! models and tool providers never supply or forge destination conversations.

use crate::identity::InputId;
use crate::request::{DeliveryPolicy, WakePolicy, validate_user_message};
use crate::service::Inner;
use norte_core::CorrelationId;
use north_conversations::{ConversationId, ItemId, MessageProvenance, OperationId};
use north_extension_api::{ExtensionId, ProvidedServiceRef};
use north_tools::{ToolNotification, ToolNotificationContract};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use uuid::Uuid;

/// Upper bound on retained opaque `CorrelationId <-> ConversationId` correlations.
const MAX_CORRELATIONS: usize = 4096;

/// Bounded LRU bidirectional map between opaque tool correlation IDs and
/// canonical conversation IDs.
pub(crate) struct CorrelationMap {
    by_correlation: HashMap<CorrelationId, ConversationId>,
    by_conversation: HashMap<ConversationId, CorrelationId>,
    order: VecDeque<CorrelationId>,
}

impl CorrelationMap {
    /// Creates an empty bounded correlation map.
    pub(crate) fn new() -> Self {
        Self {
            by_correlation: HashMap::new(),
            by_conversation: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// Returns the opaque `CorrelationId` assigned to `conversation`, refreshing
    /// recency on hit and evicting the least recently used entry at capacity.
    pub(crate) fn correlation_for(&mut self, conversation: ConversationId) -> CorrelationId {
        if let Some(&existing) = self.by_conversation.get(&conversation) {
            self.order.retain(|item| *item != existing);
            self.order.push_back(existing);
            return existing;
        }
        while self.order.len() >= MAX_CORRELATIONS {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(conv) = self.by_correlation.remove(&oldest) {
                self.by_conversation.remove(&conv);
            }
        }
        let correlation = CorrelationId::new();
        self.by_correlation.insert(correlation, conversation);
        self.by_conversation.insert(conversation, correlation);
        self.order.push_back(correlation);
        correlation
    }

    /// Resolves an opaque `CorrelationId` back to its canonical `ConversationId`.
    pub(crate) fn conversation_for(&self, correlation: CorrelationId) -> Option<ConversationId> {
        self.by_correlation.get(&correlation).copied()
    }
}

/// Spawns one supervised listener task per authenticated notification source.
pub(crate) fn start(
    inner: &Arc<Inner>,
    sources: Vec<ProvidedServiceRef<ToolNotificationContract>>,
) {
    for source in sources {
        let provider = source.provider;
        let mut receiver = source.service.subscribe();
        let owner = Arc::clone(inner);
        inner.spawn_notification_task(async move {
            loop {
                tokio::select! {
                    biased;
                    () = owner.shutdown.cancelled() => break,
                    next = receiver.recv() => match next {
                        Some(notification) => deliver(&owner, &provider, notification).await,
                        None => break,
                    }
                }
            }
        });
    }
}

async fn deliver(inner: &Arc<Inner>, provider: &ExtensionId, notification: ToolNotification) {
    let Some(conversation) = inner.lookup_correlation(notification.correlation) else {
        return;
    };
    if !inner.authority.allows_external(provider, conversation) {
        return;
    }
    if validate_user_message(&notification.message).is_err() {
        return;
    }
    let Some((input, operation, item)) = derive_ids(provider, notification.id) else {
        return;
    };
    let _ = inner
        .admit_input(
            conversation,
            None,
            input,
            operation,
            item,
            notification.message,
            MessageProvenance::Extension(provider.clone()),
            DeliveryPolicy::Steer,
            WakePolicy::WakeIfIdle,
            false,
            None,
        )
        .await;
}

fn derive_ids(provider: &ExtensionId, id: Uuid) -> Option<(InputId, OperationId, ItemId)> {
    Some((
        InputId::from_uuid(derive_uuid("input", provider, id)),
        OperationId::from_uuid(derive_uuid("operation", provider, id)).ok()?,
        ItemId::from_uuid(derive_uuid("item", provider, id)).ok()?,
    ))
}

fn derive_uuid(domain: &str, provider: &ExtensionId, id: Uuid) -> Uuid {
    let mut hasher = Sha256::new();
    hasher.update(b"north.agent-loop.tool-notification/v1\0");
    hasher.update(domain.as_bytes());
    hasher.update(b"\0");
    hasher.update(provider.as_str().as_bytes());
    hasher.update(b"\0");
    hasher.update(id.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0_u8; 16];
    if let Some(head) = digest.get(..16) {
        for (target, source) in bytes.iter_mut().zip(head) {
            *target = *source;
        }
    }
    // Stamp RFC 9562 UUIDv7 version and variant bits so OperationId/ItemId accept it.
    for (index, byte) in bytes.iter_mut().enumerate() {
        match index {
            6 => *byte = (*byte & 0x0f) | 0x70,
            8 => *byte = (*byte & 0x3f) | 0x80,
            _ => {}
        }
    }
    Uuid::from_bytes(bytes)
}
