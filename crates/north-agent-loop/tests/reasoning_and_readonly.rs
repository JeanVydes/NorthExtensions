//! Regression tests for:
//! - CRITICAL #1: `north.agent-loop.query@0.1.0` and `north.agent-loop.catalog@0.1.0`
//!   are registered via `register_read_only` (`SideEffect::ReadOnly`,
//!   `Idempotency::Natural`) without going through `Admission::admit`.
//! - Multi-model reasoning persistence: `JsonlStore` preserves `Full`, `Summary`,
//!   `Redacted` `ReasoningPart`, `ContinuityToken`, and `MessageEvidence.continuity`
//!   losslessly across close/reopen/reconstruction.

#![cfg(feature = "native")]

mod support;

use norte_core::{
    ContinuityScope, ContinuityToken, Message, ModelId, ModelRef, Part, ProviderId, ReasoningPart,
    ReasoningVisibility, Role, TextPart, WireFamily,
};
use north_conversations::{
    AppendMessages, ConversationId, ConversationName, ConversationStore, CreateConversation,
    ItemId, MessageEvidence, MessageProvenance, NewMessage, OperationId, PageLimit, ReadRequest,
    Wait,
};
use north_conversations_jsonl::config::StorageConfig;
use north_conversations_jsonl::storage::jsonl::JsonlStore;
use north_inference_api::ContinuityProof;
use north_operation_api::{
    Admission, Behavior, ContractVersion, ExtensionName, Idempotency, InvocationView,
    OperationContractId, OperationRegistrar, OperationRegistry, ResourceRef, RuntimeError, Scope,
    ScopeCheck, SideEffect, StandardScope,
};
use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use support::{R, agents, host, models};
use tokio_util::sync::CancellationToken;

type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send>>;

struct CountingAdmission {
    admit_calls: AtomicUsize,
}

impl Admission for CountingAdmission {
    fn admit(
        &self,
        _invocation: InvocationView,
        _cancellation: CancellationToken,
        _work: BoxFut<Box<dyn Any + Send>>,
    ) -> BoxFut<Result<Box<dyn Any + Send>, RuntimeError>> {
        let _ = self.admit_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Err(RuntimeError::Denied {
                reason: "read-only query/catalog must never call Admission::admit".to_owned(),
            })
        })
    }
}

#[tokio::test]
async fn query_and_catalog_are_read_only_and_bypass_admission() -> R {
    let mut reg_agents = agents::Registry::new();
    reg_agents.add(agents::definition("alpha")?);
    let reg_agents = reg_agents.with_default("alpha")?;
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    let catalog = catalog.with_default("primary")?;
    let fixture = host::Fixture::start(host::Options {
        agents: reg_agents,
        models: catalog,
        ..host::Options::default()
    })
    .await?;

    let admission = Arc::new(CountingAdmission {
        admit_calls: AtomicUsize::new(0),
    });
    let mut op_registry = OperationRegistry::new(8, 64 * 1024, 64 * 1024);
    let mut registrar = OperationRegistrar::new(
        &mut op_registry,
        Behavior::new(Arc::clone(&admission) as Arc<dyn Admission>),
    );
    let query_id = OperationContractId {
        name: ExtensionName::new("north.agent-loop.query")?,
        version: ContractVersion::new("0.1.0")?,
    };
    let catalog_id = OperationContractId {
        name: ExtensionName::new("north.agent-loop.catalog")?,
        version: ContractVersion::new("0.1.0")?,
    };
    let execute_id = OperationContractId {
        name: ExtensionName::new("north.agent-loop.execute")?,
        version: ContractVersion::new("0.3.0")?,
    };
    let loop_source = fixture
        .operations
        .sources()?
        .into_iter()
        .find(|s| {
            s.authorize(&ScopeCheck {
                scope: Scope::Standard(StandardScope::Discover),
                resource: ResourceRef::Server,
                operation: Some(query_id.clone()),
            })
        })
        .ok_or("missing loop operation source")?;
    loop_source.register(&mut registrar)?;
    assert!(!registrar.failed());

    let q_desc = op_registry
        .get(&query_id)
        .ok_or("missing query descriptor")?;
    let c_desc = op_registry
        .get(&catalog_id)
        .ok_or("missing catalog descriptor")?;
    let e_desc = op_registry
        .get(&execute_id)
        .ok_or("missing execute descriptor")?;
    assert_eq!(q_desc.side_effect, SideEffect::ReadOnly);
    assert_eq!(q_desc.idempotency, Idempotency::Natural);
    assert_eq!(c_desc.side_effect, SideEffect::ReadOnly);
    assert_eq!(c_desc.idempotency, Idempotency::Natural);
    assert_eq!(e_desc.side_effect, SideEffect::Mutating);
    assert_eq!(admission.admit_calls.load(Ordering::SeqCst), 0);

    fixture.stop().await?;
    Ok(())
}

#[test]
fn jsonl_store_preserves_all_reasoning_variants_and_continuity_across_reopen() -> R {
    let dir = tempfile::tempdir()?;
    let config = StorageConfig::default();
    let store = JsonlStore::open(dir.path(), config.clone())?;
    let wait = Wait::new(Duration::from_secs(5));
    let conv = ConversationId::generate();
    store.create(
        CreateConversation {
            id: conv,
            operation_id: OperationId::generate(),
            name: ConversationName::new("reasoning")?,
            messages: vec![NewMessage {
                id: ItemId::generate(),
                message: Message::user("think"),
                provenance: MessageProvenance::User,
                evidence: MessageEvidence::default(),
            }],
        },
        &wait,
    )?;

    let model = ModelRef::new(ProviderId::new("p")?, ModelId::new("m")?);
    let token = ContinuityToken::new(
        WireFamily::new("vendor.wire")?,
        ContinuityScope::Exact(model),
        1,
        b"opaque-sig".to_vec(),
    );
    let full = Part::Reasoning(ReasoningPart {
        visibility: ReasoningVisibility::Full,
        text: "full reasoning".to_owned(),
        continuity: Some(token.clone()),
    });
    let summary = Part::Reasoning(ReasoningPart {
        visibility: ReasoningVisibility::Summary,
        text: "summary reasoning".to_owned(),
        continuity: None,
    });
    let redacted = Part::Reasoning(ReasoningPart {
        visibility: ReasoningVisibility::Redacted,
        text: String::new(),
        continuity: None,
    });
    let proof: ContinuityProof = serde_json::from_slice(&serde_json::to_vec(&[7_u8; 32])?)?;
    let evidence = MessageEvidence {
        continuity: Some(proof),
        ..Default::default()
    };

    let mut writer = store.acquire_writer(conv, &wait)?.ok_or("writer")?;
    let head = store.head(conv, &wait)?.ok_or("head")?;
    store.append(
        &mut writer,
        AppendMessages {
            operation_id: OperationId::generate(),
            expected: head.version.content_revision,
            messages: vec![NewMessage {
                id: ItemId::generate(),
                message: Message::new(
                    Role::Assistant,
                    vec![
                        full.clone(),
                        summary.clone(),
                        redacted.clone(),
                        Part::Text(TextPart::new("final answer")),
                    ],
                ),
                provenance: MessageProvenance::Model,
                evidence: evidence.clone(),
            }],
        },
        &wait,
    )?;
    drop(writer);
    drop(store);

    let reopened = JsonlStore::open(dir.path(), config)?;
    let snap = reopened.head(conv, &wait)?.ok_or("head2")?;
    let page = reopened.read(
        ReadRequest {
            snapshot: snap,
            after: None,
            limit: PageLimit::new(10)?,
        },
        &wait,
    )?;
    assert_eq!(page.entries.len(), 2);
    let saved = &page.entries[1];
    assert_eq!(saved.message.parts[0], full);
    assert_eq!(saved.message.parts[1], summary);
    assert_eq!(saved.message.parts[2], redacted);
    assert_eq!(saved.evidence.continuity, evidence.continuity);
    assert_eq!(saved.message.parts[0].continuity(), Some(&token));
    Ok(())
}
