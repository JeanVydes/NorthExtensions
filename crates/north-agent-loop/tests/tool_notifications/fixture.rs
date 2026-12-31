//! Notifier and tool provider test doubles for tool-notification tests.

use norte_core::{
    CorrelationId, FnExecutor, Message, Part, ToolContext, ToolDeclaration, ToolOutput,
};
use north_tools::{
    DEFAULT_NOTIFICATION_CAPACITY, ToolContribution, ToolGroupId, ToolNotification,
    ToolNotificationSource, ToolProvider, ToolProviderError,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use tokio::sync::mpsc;
use uuid::Uuid;

pub static ALLOWED: OnceLock<Arc<Notifier>> = OnceLock::new();
pub static DENIED: OnceLock<Arc<Notifier>> = OnceLock::new();

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct PingArgs {}

pub struct Notifier {
    txs: Mutex<Vec<mpsc::Sender<ToolNotification>>>,
    captured: Mutex<Option<CorrelationId>>,
}

impl Notifier {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            txs: Mutex::new(Vec::new()),
            captured: Mutex::new(None),
        })
    }

    pub fn captured(&self) -> Option<CorrelationId> {
        *self.captured.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn emit(&self, id: Uuid, correlation: CorrelationId, text: &str) {
        let note = ToolNotification {
            id,
            correlation,
            visibility: north_tools::notifications::NotificationVisibility::UserVisible,
            message: Message::user(text),
        };
        for tx in self
            .txs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            let _ = tx.try_send(note.clone());
        }
    }
}

impl ToolNotificationSource for Notifier {
    fn subscribe(&self) -> mpsc::Receiver<ToolNotification> {
        let (tx, rx) = mpsc::channel(DEFAULT_NOTIFICATION_CAPACITY);
        self.txs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(tx);
        rx
    }
}

#[async_trait::async_trait]
impl FnExecutor<PingArgs, ToolOutput> for Notifier {
    async fn call(&self, _args: PingArgs) -> norte_core::Result<ToolOutput> {
        self.call_with_context(&ToolContext::new(), PingArgs {})
            .await
    }

    async fn call_with_context(
        &self,
        context: &ToolContext,
        _args: PingArgs,
    ) -> norte_core::Result<ToolOutput> {
        *self.captured.lock().unwrap_or_else(PoisonError::into_inner) = context.correlation;
        Ok(ToolOutput {
            parts: vec![Part::text("pong")],
            structured: None,
            is_error: false,
        })
    }
}

pub struct PingProvider(pub Arc<Notifier>);

#[async_trait::async_trait]
impl ToolProvider for PingProvider {
    async fn tools(&self) -> Result<Vec<ToolContribution>, ToolProviderError> {
        let group = ToolGroupId::new("notify").map_err(ToolProviderError::unavailable)?;
        let decl = ToolDeclaration::<PingArgs>::new("ping", "capture correlation", self.0.clone());
        Ok(vec![ToolContribution {
            function: Arc::new(decl),
            groups: BTreeSet::from([group]),
        }])
    }
}
