//! Supervised intake of generic asynchronous tool notifications.
//!
//! Each notification provider is discovered via `require_all_with_origin`, so
//! every delivered message carries the host-authenticated provider
//! `ExtensionId` and passes the fail-closed `[authority]` check. Correlations
//! map an opaque `norte_core::CorrelationId` to the originating
//! `(ConversationId, AgentId)` so models and tool providers never supply or
//! forge destination conversations or agents.

use crate::LoopError;
use crate::identity::InputId;
use crate::request::{DeliveryPolicy, WakePolicy, validate_user_message};
use crate::service::Inner;
use norte_core::CorrelationId;
use north_agents::AgentId;
use north_conversations::{ConversationId, ItemId, MessageProvenance, OperationId};
use north_extension_api::{ExtensionId, ProvidedServiceRef};
use north_tools::{ToolNotification, ToolNotificationContract};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use uuid::Uuid;

/// Upper bound on retained opaque `CorrelationId <-> ConversationId` correlations.
const MAX_CORRELATIONS: usize = 4096;
/// Maximum admission attempts for one notification under transient backpressure.
const MAX_DELIVERY_ATTEMPTS: usize = 8;
/// Initial retry backoff for transient admission backpressure.
const INITIAL_RETRY_DELAY: Duration = Duration::from_millis(20);
/// Upper bound on retry backoff between attempts.
const MAX_RETRY_DELAY: Duration = Duration::from_millis(250);

/// Resolved routing metadata associated with one opaque `CorrelationId`.
#[derive(Clone)]
pub(crate) struct CorrelationTarget {
    pub(crate) conversation: ConversationId,
    pub(crate) agent: AgentId,
}

/// Bounded LRU bidirectional map between opaque tool correlation IDs and
/// canonical `(ConversationId, AgentId)` targets. Active correlations pinned
/// by tool providers are skipped during eviction.
pub(crate) struct CorrelationMap {
    by_correlation: HashMap<CorrelationId, CorrelationTarget>,
    by_target: HashMap<(ConversationId, AgentId), CorrelationId>,
    order: VecDeque<CorrelationId>,
}

impl CorrelationMap {
    /// Creates an empty bounded correlation map.
    pub(crate) fn new() -> Self {
        Self {
            by_correlation: HashMap::new(),
            by_target: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// Returns the opaque `CorrelationId` assigned to `(conversation, agent)`,
    /// refreshing recency without overwriting any other agent's correlation.
    /// Evicts the oldest unpinned entry at capacity; returns `None` only when
    /// every slot is pinned.
    pub(crate) fn correlation_for(
        &mut self,
        conversation: ConversationId,
        agent: AgentId,
        is_pinned: impl Fn(CorrelationId) -> bool,
    ) -> Option<CorrelationId> {
        let key = (conversation, agent.clone());
        if let Some(&existing) = self.by_target.get(&key) {
            self.order.retain(|item| *item != existing);
            self.order.push_back(existing);
            return Some(existing);
        }
        while self.order.len() >= MAX_CORRELATIONS {
            let pos = self.order.iter().position(|cid| !is_pinned(*cid))?;
            let victim = self.order.remove(pos)?;
            if let Some(target) = self.by_correlation.remove(&victim) {
                self.by_target.remove(&(target.conversation, target.agent));
            }
        }
        let correlation = CorrelationId::new();
        self.by_correlation.insert(
            correlation,
            CorrelationTarget {
                conversation,
                agent,
            },
        );
        self.by_target.insert(key, correlation);
        self.order.push_back(correlation);
        Some(correlation)
    }

    /// Resolves an opaque `CorrelationId` back to its conversation and agent.
    pub(crate) fn target_for(&self, correlation: CorrelationId) -> Option<CorrelationTarget> {
        self.by_correlation.get(&correlation).cloned()
    }
}

/// Spawns one supervised listener task per authenticated notification source.
pub(crate) fn start(
    inner: &Arc<Inner>,
    sources: Vec<ProvidedServiceRef<ToolNotificationContract>>,
) {
    let handles = sources
        .iter()
        .map(|source| Arc::clone(&source.service))
        .collect();
    inner.register_notification_sources(handles);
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
    let Some(target) = inner.lookup_correlation(notification.correlation) else {
        inner.record_dropped_notification();
        return;
    };
    if !inner
        .authority
        .allows_external(provider, target.conversation)
    {
        return;
    }
    if validate_user_message(&notification.message).is_err() {
        inner.record_dropped_notification();
        return;
    }
    let Some((input, operation, item)) = derive_ids(provider, notification.id) else {
        inner.record_dropped_notification();
        return;
    };
    let mut delay = INITIAL_RETRY_DELAY;
    for attempt in 0..MAX_DELIVERY_ATTEMPTS {
        if !inner
            .authority
            .allows_external(provider, target.conversation)
        {
            return;
        }
        let result = inner
            .admit_input(
                target.conversation,
                Some(target.agent.clone()),
                input,
                operation,
                item,
                notification.message.clone(),
                MessageProvenance::Extension(provider.clone()),
                DeliveryPolicy::Steer,
                WakePolicy::WakeIfIdle,
                false,
            )
            .await;
        match result {
            Ok(_) | Err(LoopError::ShuttingDown) => return,
            Err(LoopError::Capacity | LoopError::PendingQueueFull)
                if attempt.saturating_add(1) < MAX_DELIVERY_ATTEMPTS =>
            {
                tokio::select! {
                    biased;
                    () = inner.shutdown.cancelled() => return,
                    () = tokio::time::sleep(delay) => {}
                }
                delay = delay.saturating_mul(2).min(MAX_RETRY_DELAY);
            }
            Err(_) => {
                inner.record_dropped_notification();
                return;
            }
        }
    }
}

impl Inner {
    pub(crate) fn record_dropped_notification(&self) {
        let _ = self.dropped_notifications.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn dropped_notifications(&self) -> u64 {
        self.dropped_notifications.load(Ordering::Relaxed)
    }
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
