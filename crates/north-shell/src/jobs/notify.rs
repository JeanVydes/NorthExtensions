//! Bounded notification fan-out, retry reconciliation from retained terminal
//! state, and observable loss accounting for [`super::JobRegistry`].

use super::JobRegistry;
use super::render::format_completion;
use crate::types::JobId;
use norte_core::{CorrelationId, Message};
use north_tools::{DEFAULT_NOTIFICATION_CAPACITY, ToolNotification};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::mpsc;

const MAX_SUBSCRIBERS: usize = 16;
const RETRY_INTERVAL: Duration = Duration::from_millis(25);

pub(super) struct Subscriber {
    sender: mpsc::Sender<ToolNotification>,
    pending: VecDeque<(JobId, CorrelationId)>,
}

impl Subscriber {
    fn new(sender: mpsc::Sender<ToolNotification>) -> Self {
        Self {
            sender,
            pending: VecDeque::new(),
        }
    }

    pub(super) fn has_pending_correlation(&self, correlation: CorrelationId) -> bool {
        self.pending.iter().any(|(_, cid)| *cid == correlation)
    }

    fn contains_job(&self, id: JobId) -> bool {
        self.pending.iter().any(|(job_id, _)| *job_id == id)
    }
}

impl JobRegistry {
    pub(super) fn add_subscriber(self: &Arc<Self>) -> mpsc::Receiver<ToolNotification> {
        let (tx, rx) = mpsc::channel(DEFAULT_NOTIFICATION_CAPACITY);
        let start_pump = {
            let Ok(mut subs) = self.subscribers.lock() else {
                return rx;
            };
            subs.retain(|sub| !sub.sender.is_closed());
            if subs.len() < MAX_SUBSCRIBERS {
                subs.push(Subscriber::new(tx));
            }
            !self.pump_started.swap(true, Ordering::AcqRel)
        };
        if start_pump {
            self.spawn_notification_pump();
        }
        rx
    }

    /// Atomically transitions `id` to `Finished`, queues any completion
    /// notification, and evicts stale records under one `subscribers -> table`
    /// lock order so correlations cannot drop between finish and enqueue.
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

    pub(super) fn emit_completion_locked(
        &self,
        subs: &mut Vec<Subscriber>,
        id: JobId,
        correlation: CorrelationId,
        text: String,
    ) -> bool {
        let notification = ToolNotification {
            id: id.as_uuid(),
            correlation,
            message: Message::user(text),
        };
        let mut need_retry = false;
        let max_pending = self.config.max_retained_results;
        subs.retain_mut(|sub| {
            // Preserve FIFO order when older completions are still queued.
            if !sub.pending.is_empty() {
                if sub.sender.is_closed() {
                    return false;
                }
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
                Ok(()) => true,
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
                    // Job was evicted before the subscriber drained its queue.
                    let _ = sub.pending.pop_front();
                    let _ = self.dropped_notifications.fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                let notification = ToolNotification {
                    id: job_id.as_uuid(),
                    correlation,
                    message: Message::user(format_completion(job_id, &output)),
                };
                match sub.sender.try_send(notification) {
                    Ok(()) => {
                        let _ = sub.pending.pop_front();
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
}

/// Thin `Arc`-backed handle implementing [`north_tools::ToolNotificationSource`]
/// so `subscribe()` can start the supervised notification retry pump lazily.
pub(crate) struct NotificationHandle(pub(crate) Arc<JobRegistry>);

impl north_tools::ToolNotificationSource for NotificationHandle {
    fn subscribe(&self) -> mpsc::Receiver<ToolNotification> {
        self.0.add_subscriber()
    }

    fn is_correlation_active(&self, correlation: CorrelationId) -> bool {
        self.0.is_correlation_active(correlation)
    }

    fn dropped_count(&self) -> u64 {
        self.0.dropped_count()
    }
}
