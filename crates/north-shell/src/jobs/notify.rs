//! Bounded notification fan-out, atomic finish-and-enqueue, retry
//! reconciliation from retained terminal state, and observable loss accounting
//! for [`super::JobRegistry`].

#[path = "notify_sub.rs"]
mod sub;

pub(crate) use sub::NotificationHandle;
pub(super) use sub::Subscriber;
use sub::SubscriberAck;

use super::JobRegistry;
use super::render::format_completion;
use crate::contract::JobId;
use norte_core::{CorrelationId, Message};
use north_tools::{DEFAULT_NOTIFICATION_CAPACITY, NotificationAck, ToolNotification};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::mpsc;

const MAX_SUBSCRIBERS: usize = 16;
const RETRY_INTERVAL: Duration = Duration::from_millis(25);

impl JobRegistry {
    pub(super) fn add_subscriber(self: &Arc<Self>) -> mpsc::Receiver<ToolNotification> {
        self.add_subscriber_inner(false).0
    }

    pub(super) fn add_tracked_subscriber(
        self: &Arc<Self>,
    ) -> (
        mpsc::Receiver<ToolNotification>,
        Option<Arc<dyn NotificationAck>>,
    ) {
        let (rx, maybe_id) = self.add_subscriber_inner(true);
        let ack = maybe_id.map(|subscriber_id| {
            Arc::new(SubscriberAck {
                registry: Arc::downgrade(self),
                subscriber_id,
            }) as Arc<dyn NotificationAck>
        });
        (rx, ack)
    }

    fn add_subscriber_inner(
        self: &Arc<Self>,
        tracked: bool,
    ) -> (mpsc::Receiver<ToolNotification>, Option<u64>) {
        let (tx, rx) = mpsc::channel(DEFAULT_NOTIFICATION_CAPACITY);
        let sub_id = self.next_subscriber_id.fetch_add(1, Ordering::Relaxed);
        let (registered, start_pump) = {
            let Ok(mut subs) = self.subscribers.lock() else {
                return (rx, None);
            };
            subs.retain(|sub| !sub.sender.is_closed());
            let registered = if subs.len() < MAX_SUBSCRIBERS {
                subs.push(Subscriber::new(sub_id, tracked, tx));
                true
            } else {
                false
            };
            (registered, !self.pump_started.swap(true, Ordering::AcqRel))
        };
        if start_pump {
            self.spawn_notification_pump();
        }
        (rx, registered.then_some(sub_id))
    }

    /// Atomically transitions `id` to `Finished`, queues or delivers any
    /// completion notification, and evicts stale records under one
    /// `subscribers -> table` lock order so correlations cannot drop between
    /// finish, enqueue, channel acceptance, and eviction.
    pub(super) fn finish_and_notify(&self, id: JobId, output: &Arc<norte_tools::ShellOutput>) {
        let mut need_retry = false;
        if let Ok(mut subs) = self.subscribers.lock()
            && let Ok(mut table) = self.lock_table()
        {
            let (should_notify, correlation) =
                table.mark_finished(id, Arc::clone(output), &self.config);
            if should_notify && let Some(correlation) = correlation {
                need_retry = self.emit_completion_locked(
                    &mut subs,
                    id,
                    correlation,
                    format_completion(id, output),
                );
            }
            table.evict(&self.config);
        }
        if need_retry {
            self.notify_pump.notify_one();
        }
    }

    fn emit_completion_locked(
        &self,
        subs: &mut Vec<Subscriber>,
        id: JobId,
        correlation: CorrelationId,
        text: String,
    ) -> bool {
        let notification = ToolNotification {
            id: id.as_uuid(),
            correlation,
            visibility: north_tools::notifications::NotificationVisibility::UserVisible,
            message: Message::user(text),
        };
        let mut need_retry = false;
        let max_pending = self.config.max_retained_results;
        subs.retain_mut(|sub| {
            if sub.sender.is_closed() {
                return false;
            }
            // Preserve FIFO order when older completions are still queued.
            if !sub.pending.is_empty() {
                if !sub.contains_job(id) {
                    if sub.pending.len() >= max_pending {
                        let _ = sub.pending.pop_front();
                        let _ = self.dropped_notifications.fetch_add(1, Ordering::Relaxed);
                    }
                    sub.pending.push_back((id, correlation));
                }
                need_retry = true;
                return true;
            }
            match sub.sender.try_send(notification.clone()) {
                Ok(()) => {
                    sub.record_sent(id, correlation);
                    true
                }
                Err(mpsc::error::TrySendError::Closed(_)) => false,
                Err(mpsc::error::TrySendError::Full(_)) => {
                    if !sub.contains_job(id) {
                        if sub.pending.len() >= max_pending {
                            let _ = sub.pending.pop_front();
                            let _ = self.dropped_notifications.fetch_add(1, Ordering::Relaxed);
                        }
                        sub.pending.push_back((id, correlation));
                    }
                    need_retry = true;
                    true
                }
            }
        });
        need_retry
    }

    fn spawn_notification_pump(self: &Arc<Self>) {
        let registry = Arc::clone(self);
        let mut spawn_allowed = false;
        if let Ok(table) = self.lock_table() {
            spawn_allowed = !table.shutting_down;
            if spawn_allowed {
                let task_registry = Arc::clone(&registry);
                self.tasks.spawn(async move {
                    task_registry.run_notification_pump().await;
                });
            }
        }
        if !spawn_allowed {
            self.pump_started.store(false, Ordering::Release);
        }
    }

    async fn run_notification_pump(&self) {
        loop {
            let pending_left = self.flush_pending_notifications();
            if pending_left {
                tokio::select! {
                    biased;
                    () = self.shutdown.cancelled() => break,
                    () = self.notify_pump.notified() => {}
                    () = tokio::time::sleep(RETRY_INTERVAL) => {}
                }
            } else {
                tokio::select! {
                    biased;
                    () = self.shutdown.cancelled() => break,
                    () = self.notify_pump.notified() => {}
                }
            }
        }
    }

    fn flush_pending_notifications(&self) -> bool {
        let mut any_remaining = false;
        let Ok(mut subs) = self.subscribers.lock() else {
            return false;
        };
        let Ok(mut table) = self.lock_table() else {
            return false;
        };
        table.evict(&self.config);
        subs.retain_mut(|sub| {
            if sub.sender.is_closed() {
                return false;
            }
            while let Some(&(job_id, _)) = sub.pending.front() {
                let Some((correlation, output)) = table.retained_output(job_id) else {
                    let _ = sub.pending.pop_front();
                    let _ = self.dropped_notifications.fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                let notification = ToolNotification {
                    id: job_id.as_uuid(),
                    correlation,
                    visibility: north_tools::notifications::NotificationVisibility::UserVisible,
                    message: Message::user(format_completion(job_id, &output)),
                };
                match sub.sender.try_send(notification) {
                    Ok(()) => {
                        let _ = sub.pending.pop_front();
                        sub.record_sent(job_id, correlation);
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => return false,
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        any_remaining = true;
                        break;
                    }
                }
            }
            true
        });
        any_remaining
    }

    pub(crate) fn is_correlation_active(&self, correlation: CorrelationId) -> bool {
        // Hold `subscribers` across the `table` check (matching
        // `finish_and_notify` and `flush_pending_notifications`) so eviction
        // cannot open a false-negative window while a notification transitions
        // from table retention into `pending` or `in_transit`.
        let Ok(subs) = self.subscribers.lock() else {
            return false;
        };
        if subs.iter().any(|s| s.pins_correlation(correlation)) {
            return true;
        }
        let Ok(mut table) = self.lock_table() else {
            return false;
        };
        table.evict(&self.config);
        table.is_correlation_active(correlation)
    }

    pub(crate) fn dropped_count(&self) -> u64 {
        self.dropped_notifications.load(Ordering::Relaxed)
    }
}
