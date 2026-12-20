//! A provider that owns a worker and a bounded channel.
#![allow(
    clippy::disallowed_types,
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::expect_used,
    reason = "tool fixtures implement the SDK AnyFunction boundary, whose arguments and schemas are serde_json values, and use valid fixture constants"
)]

#[path = "common/mod.rs"]
mod common;

use norte_core::ToolOutput;
use north_tools::{
    ToolCompositionError, ToolContribution, ToolProvider, ToolProviderError, ToolSelection,
    ToolSelector, ToolSnapshot,
};
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

enum Command {
    List {
        reply: oneshot::Sender<Vec<ToolContribution>>,
    },
    Add {
        name: String,
        reply: oneshot::Sender<()>,
    },
    Stop {
        reply: oneshot::Sender<()>,
    },
}

/// Provider whose state is owned by one worker.
struct WorkerProvider {
    commands: mpsc::Sender<Command>,
    worker: std::sync::Mutex<Option<JoinHandle<()>>>,
}

impl WorkerProvider {
    fn start() -> Self {
        let (commands, mut receiver) = mpsc::channel::<Command>(8);
        let worker = tokio::spawn(async move {
            let mut tools: Vec<ToolContribution> = Vec::new();
            while let Some(command) = receiver.recv().await {
                match command {
                    Command::List { reply } => {
                        let snapshot: Vec<ToolContribution> = tools
                            .iter()
                            .map(|tool| ToolContribution {
                                function: Arc::clone(&tool.function),
                                groups: tool.groups.clone(),
                            })
                            .collect();
                        let _ = reply.send(snapshot);
                    }
                    Command::Add { name, reply } => {
                        let (function, _) =
                            common::StubTool::new(&name, ToolOutput::text(name.clone()));
                        tools.push(ToolContribution {
                            function: Arc::new(function),
                            groups: std::collections::BTreeSet::new(),
                        });
                        let _ = reply.send(());
                    }
                    Command::Stop { reply } => {
                        let _ = reply.send(());
                        break;
                    }
                }
            }
        });
        Self {
            commands,
            worker: std::sync::Mutex::new(Some(worker)),
        }
    }

    async fn stop(&self) -> Check {
        let (reply, wait) = oneshot::channel();
        if self.commands.send(Command::Stop { reply }).await.is_err() {
            return Err("worker stopped".into());
        }
        let _ = wait.await;
        let worker = self
            .worker
            .lock()
            .map_err(|_| "worker lock")?
            .take()
            .ok_or("worker missing")?;
        worker.await?;
        Ok(())
    }
}

#[async_trait::async_trait]
impl ToolProvider for WorkerProvider {
    async fn tools(&self) -> Result<Vec<ToolContribution>, ToolProviderError> {
        let (reply, wait) = oneshot::channel();
        self.commands
            .send(Command::List { reply })
            .await
            .map_err(|_| ToolProviderError::WorkerStopped)?;
        wait.await.map_err(|_| ToolProviderError::WorkerStopped)
    }
}

#[tokio::test]
async fn worker_backed_provider_contributes_through_its_channel() -> Check {
    let provider = Arc::new(WorkerProvider::start());
    let (add_reply, added) = oneshot::channel();
    provider
        .commands
        .send(Command::Add {
            name: "worker-tool".to_owned(),
            reply: add_reply,
        })
        .await
        .map_err(|_| "worker stopped")?;
    added.await?;
    let service: Arc<dyn ToolProvider> = Arc::clone(&provider) as Arc<dyn ToolProvider>;
    let reference = north_extension_api::ProvidedServiceRef {
        provider: common::extension_id("worker"),
        service,
    };
    let snapshot = ToolSnapshot::collect(std::slice::from_ref(&reference)).await?;
    assert_eq!(snapshot.list().len(), 1);
    let registry = snapshot.compose(&ToolSelection {
        include: vec![ToolSelector::Extension(common::extension_id("worker"))],
        ..ToolSelection::default()
    })?;
    let context = norte_core::ToolContext::new();
    let output = registry
        .execute(
            &context,
            &common::tool_name("worker-tool"),
            serde_json::json!({}),
        )
        .await?;
    assert_eq!(output.parts.len(), 1);

    provider.stop().await?;

    // A provider failure stays explicit.
    let broken: north_extension_api::ProvidedServiceRef<north_tools::ToolProviderContract> =
        north_extension_api::ProvidedServiceRef {
            provider: common::extension_id("broken"),
            service: Arc::new(BrokenProvider),
        };
    let result = ToolSnapshot::collect(&[broken]).await;
    assert!(matches!(
        result,
        Err(ToolCompositionError::ProviderUnavailable { .. })
    ));
    Ok(())
}

struct BrokenProvider;

#[async_trait::async_trait]
impl ToolProvider for BrokenProvider {
    async fn tools(&self) -> Result<Vec<ToolContribution>, ToolProviderError> {
        Err(ToolProviderError::WorkerStopped)
    }
}
