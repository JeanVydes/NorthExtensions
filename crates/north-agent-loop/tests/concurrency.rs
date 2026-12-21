//! Deterministic admission, writer serialization and inference cancellation.
#![cfg(feature = "native")]
mod support;

use north_agent_loop::{AgentLoop, LoopError, RunRequest};
use north_conversations::{
    ConversationId, ConversationName, CreateConversation, ItemId, OperationId, Wait,
};
use std::sync::Arc;
use std::time::Duration;
use support::{
    R, agents, host, inference, models,
    store::{Fault, Intercept},
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

struct Setup {
    source: host::Fixture,
    fixture: host::Fixture,
    service: Arc<dyn AgentLoop>,
    gate: Arc<inference::Gate>,
    acquiring: Arc<Notify>,
    first: ConversationId,
    second: ConversationId,
}

impl Setup {
    async fn new() -> R<Self> {
        let source = host::Fixture::start(host::Options {
            scenario: "manual=true\n".to_owned(),
            ..host::Options::default()
        })
        .await?;
        let store = support::consumer::take_store(&source.consumer_dir())?;
        let _service = source.take_service()?;
        let first = ConversationId::generate();
        let second = ConversationId::generate();
        for conversation in [first, second] {
            store.create(
                CreateConversation {
                    id: conversation,
                    operation_id: OperationId::generate(),
                    name: ConversationName::new("concurrency")?,
                    messages: Vec::new(),
                },
                &Wait::new(Duration::from_secs(5)),
            )?;
        }
        let acquiring = Arc::new(Notify::new());
        let gate = Arc::new(inference::Gate::default());
        let mut registry = agents::Registry::new();
        registry.add(agents::definition("primary")?);
        let mut catalog = models::Catalog::new();
        catalog.add("primary", "acme/edge", "family/model-a")?;
        let fixture = host::Fixture::start(host::Options {
            agents: registry.with_default("primary")?,
            models: catalog.with_default("primary")?,
            store: Some(Arc::new(Intercept {
                inner: store,
                fault: Fault::None,
                acquiring: Some(Arc::clone(&acquiring)),
                committed: None,
            })),
            conversations: false,
            responses: vec![
                inference::Response::Gate(Arc::clone(&gate)),
                inference::Response::Text("second".to_owned()),
            ],
            scenario: "manual=true\n".to_owned(),
            ..host::Options::default()
        })
        .await?;
        let service = fixture.take_service()?;
        Ok(Self {
            source,
            fixture,
            service,
            gate,
            acquiring,
            first,
            second,
        })
    }

    fn start(
        &self,
        conversation: ConversationId,
        token: CancellationToken,
    ) -> tokio::task::JoinHandle<Result<north_agent_loop::RunOutcome, LoopError>> {
        let service = Arc::clone(&self.service);
        tokio::spawn(async move {
            service
                .run(
                    RunRequest {
                        conversation,
                        agent: None,
                        operation: OperationId::generate(),
                        item: ItemId::generate(),
                        message: norte_core::Message::user("hello"),
                    },
                    token,
                )
                .await
        })
    }

    async fn started(&self) -> R {
        tokio::time::timeout(Duration::from_secs(5), self.gate.started.notified()).await?;
        self.acquiring.notified().await;
        Ok(())
    }

    async fn stop(self) -> R {
        self.fixture.stop().await?;
        self.source.stop().await
    }
}

#[tokio::test]
async fn independent_conversations_progress_while_another_infers() -> R {
    let setup = Setup::new().await?;
    let first = setup.start(setup.first, CancellationToken::new());
    setup.started().await?;
    let second = setup.start(setup.second, CancellationToken::new());
    let outcome = tokio::time::timeout(Duration::from_secs(5), second).await???;
    assert_eq!(
        outcome.termination,
        north_agent_loop::RunTermination::Completed
    );
    assert!(!first.is_finished());
    assert_eq!(setup.fixture.inference.requests()?.len(), 2);
    setup.gate.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), first).await???;
    setup.stop().await
}

#[tokio::test]
async fn writers_for_the_same_conversation_serialize() -> R {
    let setup = Setup::new().await?;
    let first = setup.start(setup.first, CancellationToken::new());
    setup.started().await?;
    let second = setup.start(setup.first, CancellationToken::new());
    tokio::time::timeout(Duration::from_secs(5), setup.acquiring.notified()).await?;
    assert_eq!(setup.fixture.inference.requests()?.len(), 1);
    setup.gate.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), first).await???;
    tokio::time::timeout(Duration::from_secs(5), second).await???;
    let requests = setup.fixture.inference.requests()?;
    let [_, second] = requests.as_slice() else {
        return Err("expected two inferences".into());
    };
    assert!(
        second
            .messages
            .iter()
            .any(|message| message.text() == "released")
    );
    setup.stop().await
}

#[tokio::test]
async fn cancellation_during_inference_drops_the_provider_future() -> R {
    let setup = Setup::new().await?;
    let token = CancellationToken::new();
    let run = setup.start(setup.first, token.clone());
    setup.started().await?;
    token.cancel();
    let outcome = tokio::time::timeout(Duration::from_secs(5), run).await??;
    assert!(matches!(outcome, Err(LoopError::Cancelled)));
    tokio::time::timeout(Duration::from_secs(5), setup.gate.finished.notified()).await?;
    assert_eq!(setup.fixture.inference.requests()?.len(), 1);
    setup.stop().await
}
