//! Standard Conversations operations over the real JSONL backend, the
//! North daemon and the real RAEP client carrier.
//!
//! Proves the D.1 corrections against the production backend:
//! - canonical read returns complete native Norte messages (every part kind,
//!   order preserved, continuity withheld);
//! - pagination is pinned to the first page's snapshot and survives an
//!   intervening segment transition;
//! - create/list/get/read/resolve/rename/fork/revert/delete are all served
//!   by the domain-owned standard source.

#![cfg(target_os = "linux")]
#![allow(
    clippy::disallowed_types,
    reason = "wire test compares native message JSON at the boundary"
)]

use norte_core::{
    CallId, Citation, CitationSource, ContinuityAdapter, ContinuityScope, ContinuityToken,
    ExtensionPart, GenerationCapabilities, MediaKind, MediaPart, MediaSource, Message, MimeType,
    Model, ModelId, ModelRef, ModelRequest, ModelStream, Part, ProviderId, ProviderTool,
    ProviderToolCallPart, ProviderToolResultPart, ReasoningPart, ReasoningVisibility, RefusalPart,
    Role, TextPart, ToolCallPart, ToolResultPart, WireFamily, no_continuity::NoContinuity,
};
use north_agents::empty_registry;
use north_conversations::contract::{
    CreateConversationInput, CreateConversationOutput, DeleteConversationInput,
    DeleteConversationOutput, ForkConversationInput, ForkConversationOutput, GetConversationInput,
    GetConversationOutput, ListConversationsInput, ListConversationsOutput, MessageBoundaryWire,
    ReadConversationInput, ReadConversationOutput, RenameConversationInput,
    RenameConversationOutput, ResolveConversationInput, ResolveConversationOutput,
    RevertConversationInput, RevertConversationOutput,
};
use north_conversations::{
    ContentRevision, ConversationId, ConversationName, ConversationOperationSource,
    ConversationStore, ConversationWriter, CreateConversation, ItemId, MessageEvidence,
    MessageProvenance, NewMessage, OperationId, SegmentId, TransitionConversation, Wait,
    service::adapter::StoreAdapter,
};
use north_conversations_jsonl::{StorageConfig, storage::jsonl::JsonlStore};
use north_daemon::{RuntimeSettings, run};
use north_domain::{
    AttachAccess, AttachRequest, DiscoverRequest, Domain, Envelope, Frame, FrameId, InvocationId,
    InvocationOutcome, InvokeRequest, Negotiate, NorthDomain, NorthSessionTarget,
    OperationContractId, Request, ResourceRef, Response, SessionTarget,
};
use north_operation_api::{
    Admission, Behavior, InvocationView, OperationRegistrar, OperationRegistry, RuntimeError,
    Scope, ScopeCheck, StandardScope,
};
use north_runtime::{Owner, PrincipalId, ScopeId};
use raep_client::Client;
use raep_net::{Endpoint, NetworkCarrier};
use raep_ports::BoxFuture;
use serde::{Serialize, de::DeserializeOwned};
use std::{any::Any, net::SocketAddr, num::NonZeroUsize, sync::Arc, time::Duration};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
const TOKEN: &str = "loopback-test-standard-conversations-0001";
const OPS: [&str; 9] = [
    "north.conversations.create",
    "north.conversations.list",
    "north.conversations.get",
    "north.conversations.read",
    "north.conversations.resolve",
    "north.conversations.rename",
    "north.conversations.fork",
    "north.conversations.revert",
    "north.conversations.delete",
];

struct Idle(ModelRef, GenerationCapabilities);

#[async_trait::async_trait]
impl Model for Idle {
    fn reference(&self) -> &ModelRef {
        &self.0
    }
    fn capabilities(&self) -> &GenerationCapabilities {
        &self.1
    }
    fn continuity(&self) -> &dyn ContinuityAdapter {
        &NoContinuity
    }
    async fn stream(&self, _: ModelRequest) -> norte_core::Result<ModelStream> {
        Ok(Box::pin(futures_util::stream::empty()))
    }
}

struct DirectAdmission;

impl Admission for DirectAdmission {
    fn admit(
        &self,
        _invocation: InvocationView,
        _cancellation: CancellationToken,
        work: BoxFuture<'static, Box<dyn Any + Send>>,
    ) -> BoxFuture<'static, Result<Box<dyn Any + Send>, RuntimeError>> {
        Box::pin(async move { Ok(work.await) })
    }
}

struct Seeded {
    _temp: tempfile::TempDir,
    service: Arc<dyn ConversationStore<Writer = ConversationWriter>>,
    conversation: ConversationId,
}

fn rich_message() -> Check<Message> {
    let token = ContinuityToken::new(
        WireFamily::new("test.wire")?,
        ContinuityScope::Any,
        1,
        vec![1, 2, 3],
    );
    let call = CallId::new();
    let media = Part::Media(MediaPart::new(
        MediaKind::Image,
        MediaSource::Url("https://example.test/image.png".into()),
        MimeType::new("image/png")?,
    ));
    let text = Part::Text(TextPart {
        text: "rich".into(),
        citations: vec![Citation {
            source: CitationSource::Url("https://example.test/source".into()),
            title: Some("source".into()),
        }],
        continuity: Some(token.clone()),
    });
    let reasoning = Part::Reasoning(ReasoningPart {
        visibility: ReasoningVisibility::Full,
        text: "why".into(),
        continuity: Some(token.clone()),
    });
    let tool_call = Part::ToolCall(ToolCallPart {
        call_id: call,
        name: norte_core::ToolName::new("calc")?,
        arguments: serde_json::from_str("{\"n\":2}")?,
        continuity: Some(token.clone()),
    });
    let tool_result = Part::ToolResult(ToolResultPart {
        call_id: call,
        parts: vec![media.clone()],
        structured: Some(serde_json::from_str("{\"ok\":true}")?),
        is_error: false,
    });
    let provider = ProviderTool {
        namespace: "acme".into(),
        name: "search".into(),
    };
    let provider_call = Part::ProviderToolCall(ProviderToolCallPart {
        call_id: call,
        tool: provider.clone(),
        input: serde_json::from_str("{}")?,
        continuity: Some(token.clone()),
    });
    let provider_result = Part::ProviderToolResult(ProviderToolResultPart {
        call_id: call,
        tool: provider,
        output: serde_json::from_str("{}")?,
        citations: vec![],
        continuity: Some(token.clone()),
    });
    let refusal = Part::Refusal(RefusalPart {
        text: "cannot".into(),
    });
    let extension = Part::Extension(ExtensionPart {
        namespace: "acme.custom".into(),
        data: serde_json::from_str("{\"k\":1}")?,
    });
    Ok(Message::new(
        Role::Assistant,
        vec![
            text,
            reasoning,
            media,
            tool_call,
            tool_result,
            provider_call,
            provider_result,
            refusal,
            extension,
        ],
    ))
}

fn seed() -> Check<Seeded> {
    let temp = tempfile::tempdir()?;
    let backend = JsonlStore::open(temp.path(), StorageConfig::default())?;
    let service: Arc<dyn ConversationStore<Writer = ConversationWriter>> =
        Arc::new(StoreAdapter::new(backend));
    let conversation = ConversationId::generate();
    service.create(
        CreateConversation {
            id: conversation,
            operation_id: OperationId::generate(),
            name: ConversationName::new("seeded")?,
            messages: vec![
                NewMessage {
                    id: ItemId::generate(),
                    message: Message::user("one"),
                    provenance: MessageProvenance::User,
                    evidence: MessageEvidence::default(),
                },
                NewMessage {
                    id: ItemId::generate(),
                    message: rich_message()?,
                    provenance: MessageProvenance::Model,
                    evidence: MessageEvidence::default(),
                },
                NewMessage {
                    id: ItemId::generate(),
                    message: Message::user("three"),
                    provenance: MessageProvenance::User,
                    evidence: MessageEvidence::default(),
                },
            ],
        },
        &Wait::new(Duration::from_secs(10)),
    )?;
    Ok(Seeded {
        _temp: temp,
        service,
        conversation,
    })
}

fn contract(name: &str) -> Check<OperationContractId> {
    Ok(OperationContractId {
        name: name.parse()?,
        version: "0.2.0".parse()?,
    })
}

fn registry(
    store: Arc<dyn ConversationStore<Writer = ConversationWriter>>,
) -> Check<OperationRegistry> {
    let mut registry = OperationRegistry::new(9, 16_384, 16_384);
    let mut registrar =
        OperationRegistrar::new(&mut registry, Behavior::new(Arc::new(DirectAdmission)));
    ConversationOperationSource::standard(store)?.register(&mut registrar)?;
    if registrar.failed() {
        return Err("registration failed".into());
    }
    Ok(registry)
}

fn permits(check: &ScopeCheck) -> bool {
    match (&check.scope, &check.resource) {
        (Scope::Standard(StandardScope::Discover), ResourceRef::Server) => true,
        (Scope::Extension(name), ResourceRef::Session(_)) => OPS.contains(&name.as_str()),
        _ => false,
    }
}

async fn exchange(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    request: Request,
) -> Check<Response> {
    let id = client
        .send(Envelope::new(FrameId::generate(), 0, (), request))
        .await?;
    let Frame::Response(response) = client.receive().await?.ok_or("no reply")?.frame else {
        return Err("not a response".into());
    };
    assert_eq!(id, response.header.metadata.request);
    Ok(response.message)
}

#[derive(Serialize)]
struct Call<'a, I> {
    attachment: &'a north_domain::AttachmentId,
    invocation: InvocationId,
    contract: &'a OperationContractId,
    resource: ResourceRef,
    input: I,
}

async fn invoke_raw<I: Serialize>(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &north_domain::Attachment,
    contract: &OperationContractId,
    input: I,
) -> Check<Response> {
    let wire = serde_json::to_vec(&Call {
        attachment: &binding.attachment,
        invocation: InvocationId::generate(),
        contract,
        resource: ResourceRef::Session(binding.session.clone()),
        input,
    })?;
    let request: InvokeRequest = serde_json::from_slice(&wire)?;
    exchange(client, Request::Invoke(request)).await
}

fn unexpected() -> Box<dyn std::error::Error> {
    "expected returned invocation".into()
}

async fn invoke<O: DeserializeOwned, I: Serialize>(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &north_domain::Attachment,
    contract: &OperationContractId,
    input: I,
) -> Check<O> {
    let Response::Invoked(InvocationOutcome::Returned(value)) =
        invoke_raw(client, binding, contract, input).await?
    else {
        return Err(unexpected());
    };
    Ok(serde_json::from_slice(&serde_json::to_vec(&value)?)?)
}

fn assert_rich(entry: &north_conversations::contract::EntryWire) -> Check {
    let expected_args: serde_json::Value = serde_json::from_str("{\"n\":2}")?;
    let expected_structured: serde_json::Value = serde_json::from_str("{\"ok\":true}")?;
    let message = &entry.message;
    assert_eq!(message.role, Role::Assistant);
    assert_eq!(message.parts.len(), 9);
    assert!(matches!(
        message.parts.first(),
        Some(Part::Text(part))
            if part.text == "rich"
                && part.citations.len() == 1
                && part.continuity.is_none()
    ));
    assert!(matches!(
        message.parts.get(1),
        Some(Part::Reasoning(part)) if part.text == "why" && part.continuity.is_none()
    ));
    assert!(matches!(message.parts.get(2), Some(Part::Media(_))));
    assert!(matches!(
        message.parts.get(3),
        Some(Part::ToolCall(part))
            if part.arguments == expected_args && part.continuity.is_none()
    ));
    assert!(matches!(
        message.parts.get(4),
        Some(Part::ToolResult(part))
            if part.parts.len() == 1
                && matches!(part.parts.first(), Some(Part::Media(_)))
                && part.structured.as_ref() == Some(&expected_structured)
    ));
    assert!(matches!(
        message.parts.get(5),
        Some(Part::ProviderToolCall(part)) if part.continuity.is_none()
    ));
    assert!(matches!(
        message.parts.get(6),
        Some(Part::ProviderToolResult(part)) if part.continuity.is_none()
    ));
    assert!(matches!(
        message.parts.get(7),
        Some(Part::Refusal(part)) if part.text == "cannot"
    ));
    assert!(matches!(
        message.parts.get(8),
        Some(Part::Extension(part)) if part.namespace == "acme.custom"
    ));
    Ok(())
}

#[allow(
    clippy::too_many_lines,
    reason = "one sequential end-to-end scenario covers every standard operation and snapshot pinning"
)]
async fn exercise(
    endpoint: Endpoint,
    seeded: Seeded,
    store: Arc<dyn ConversationStore<Writer = ConversationWriter>>,
) -> Check {
    let offer = Negotiate {
        client: north_domain::ClientId::generate(),
        domain: NorthDomain::identity()?,
        capabilities: vec![],
    };
    let mut client = Client::connect(endpoint.websocket::<NorthDomain>().await?, offer, 16).await?;
    let Response::Discovery(catalog) =
        exchange(&mut client, Request::Discover(DiscoverRequest {})).await?
    else {
        return Err("missing discovery".into());
    };
    assert_eq!(catalog.operations.len(), 9);
    let Response::Attached(binding) = exchange(
        &mut client,
        Request::Attach(AttachRequest {
            target: SessionTarget::Create(NorthSessionTarget::Service),
            access: AttachAccess::AcquireController,
            invocation: InvocationId::generate(),
            after: None,
        }),
    )
    .await?
    else {
        return Err("missing service session".into());
    };

    let created: CreateConversationOutput = invoke(
        &mut client,
        &binding,
        &contract("north.conversations.create")?,
        CreateConversationInput {
            name: "created".to_owned(),
        },
    )
    .await?;
    assert_eq!(created.name, "created");
    let listed: ListConversationsOutput = invoke(
        &mut client,
        &binding,
        &contract("north.conversations.list")?,
        ListConversationsInput {
            after: None,
            limit: None,
        },
    )
    .await?;
    assert!(
        listed
            .conversations
            .iter()
            .any(|entry| { entry.conversation == seeded.conversation.to_string() })
    );
    assert!(
        listed
            .conversations
            .iter()
            .any(|entry| { entry.conversation == created.conversation })
    );

    let first_page: ReadConversationOutput = invoke(
        &mut client,
        &binding,
        &contract("north.conversations.read")?,
        ReadConversationInput {
            conversation: seeded.conversation.to_string(),
            snapshot: None,
            after: None,
            limit: Some(1),
        },
    )
    .await?;
    assert_eq!(first_page.entries.len(), 1);
    assert!(matches!(
        first_page.entries.first().and_then(|e| e.message.parts.first()),
        Some(Part::Text(part)) if part.text == "one"
    ));
    let pinned = first_page.snapshot.clone();
    assert!(first_page.next.is_some());

    // Transition the real JSONL history to a new segment between pages.
    let mut writer = store
        .acquire_writer(seeded.conversation, &Wait::new(Duration::from_secs(10)))?
        .ok_or("missing writer")?;
    store.transition(
        &mut writer,
        TransitionConversation {
            operation_id: OperationId::generate(),
            expected: ContentRevision::new(pinned.content_revision),
            successor: SegmentId::generate(),
            messages: vec![NewMessage {
                id: ItemId::generate(),
                message: Message::user("after transition"),
                provenance: MessageProvenance::User,
                evidence: MessageEvidence::default(),
            }],
        },
        &Wait::new(Duration::from_secs(10)),
    )?;
    store.release_writer(writer)?;

    // Pinned continuation still reads the original segment snapshot.
    let second_page: ReadConversationOutput = invoke(
        &mut client,
        &binding,
        &contract("north.conversations.read")?,
        ReadConversationInput {
            conversation: seeded.conversation.to_string(),
            snapshot: Some(pinned.clone()),
            after: first_page.next,
            limit: Some(4),
        },
    )
    .await?;
    assert_eq!(second_page.snapshot, pinned);
    assert_eq!(second_page.entries.len(), 2);
    let rich_entry = second_page.entries.first().ok_or("missing rich")?;
    assert_eq!(
        rich_entry.provenance,
        north_conversations::contract::MessageProvenanceWire::Model
    );
    assert_rich(rich_entry)?;
    assert!(matches!(
        second_page.entries.get(1).and_then(|e| e.message.parts.first()),
        Some(Part::Text(part)) if part.text == "three"
    ));

    // A fresh read observes the new active segment.
    let fresh: ReadConversationOutput = invoke(
        &mut client,
        &binding,
        &contract("north.conversations.read")?,
        ReadConversationInput {
            conversation: seeded.conversation.to_string(),
            snapshot: None,
            after: None,
            limit: None,
        },
    )
    .await?;
    assert_eq!(fresh.entries.len(), 1);
    assert!(matches!(
        fresh.entries.first().and_then(|e| e.message.parts.first()),
        Some(Part::Text(part)) if part.text == "after transition"
    ));

    let got: GetConversationOutput = invoke(
        &mut client,
        &binding,
        &contract("north.conversations.get")?,
        GetConversationInput {
            conversation: seeded.conversation.to_string(),
        },
    )
    .await?;
    assert_eq!(got.name, "seeded");
    let resolved: ResolveConversationOutput = invoke(
        &mut client,
        &binding,
        &contract("north.conversations.resolve")?,
        ResolveConversationInput {
            conversation: seeded.conversation.to_string(),
            segment: rich_entry.segment.clone(),
            item: rich_entry.item.clone(),
        },
    )
    .await?;
    assert_eq!(resolved.entry.as_ref(), Some(rich_entry));

    let renamed: RenameConversationOutput = invoke(
        &mut client,
        &binding,
        &contract("north.conversations.rename")?,
        RenameConversationInput {
            conversation: seeded.conversation.to_string(),
            name: "renamed".to_owned(),
        },
    )
    .await?;
    assert_eq!(
        renamed.receipt.conversation,
        seeded.conversation.to_string()
    );

    let forked: ForkConversationOutput = invoke(
        &mut client,
        &binding,
        &contract("north.conversations.fork")?,
        ForkConversationInput {
            conversation: seeded.conversation.to_string(),
            segment: rich_entry.segment.clone(),
            item: rich_entry.item.clone(),
            boundary: MessageBoundaryWire::Through,
            name: "fork".to_owned(),
        },
    )
    .await?;
    let fork_read: ReadConversationOutput = invoke(
        &mut client,
        &binding,
        &contract("north.conversations.read")?,
        ReadConversationInput {
            conversation: forked.conversation.clone(),
            snapshot: None,
            after: None,
            limit: None,
        },
    )
    .await?;
    assert_eq!(fork_read.entries.len(), 2);

    let fork_first = fork_read.entries.first().ok_or("missing fork entry")?;
    let reverted: RevertConversationOutput = invoke(
        &mut client,
        &binding,
        &contract("north.conversations.revert")?,
        RevertConversationInput {
            conversation: forked.conversation.clone(),
            expected_content_revision: fork_read.snapshot.content_revision,
            segment: fork_first.segment.clone(),
            item: fork_first.item.clone(),
            boundary: MessageBoundaryWire::Before,
        },
    )
    .await?;
    assert_eq!(reverted.receipt.conversation, forked.conversation);

    let deleted: DeleteConversationOutput = invoke(
        &mut client,
        &binding,
        &contract("north.conversations.delete")?,
        DeleteConversationInput {
            conversation: forked.conversation.clone(),
            expected_content_revision: reverted.receipt.content_revision,
        },
    )
    .await?;
    assert_eq!(deleted.conversation, forked.conversation);
    assert!(matches!(
        invoke_raw(
            &mut client,
            &binding,
            &contract("north.conversations.get")?,
            GetConversationInput {
                conversation: forked.conversation,
            },
        )
        .await?,
        Response::Rejected(_)
    ));

    client.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn standard_conversations_work_on_real_jsonl_store() -> Check {
    let seeded = seed()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let listen: SocketAddr = listener.local_addr()?;
    drop(listener);
    let endpoint = Endpoint::new(&format!("http://{listen}"), TOKEN)?;
    let settings = RuntimeSettings {
        listen,
        bearer: TOKEN.into(),
        owner: Owner::new(PrincipalId::new("owner")?, ScopeId::new("local")?),
        parallelism: NonZeroUsize::MIN,
        recovery_bound: NonZeroUsize::MIN,
    };
    let store = Arc::clone(&seeded.service);
    let operations = registry(Arc::clone(&store))?;
    let model = ModelRef::new(ProviderId::new("fixture")?, ModelId::new("idle")?);
    let stop = CancellationToken::new();
    let (ready, start) = tokio::sync::oneshot::channel();
    let server = run(
        settings,
        north_store_memory::Memory::new(),
        Idle(model, GenerationCapabilities::default()),
        [0; 32],
        empty_registry(),
        stop.clone().cancelled_owned(),
        move |_| {
            ready
                .send(())
                .map_err(|()| "client readiness receiver closed")?;
            Ok((operations, permits))
        },
    );
    let client = async {
        let result = tokio::time::timeout(Duration::from_secs(15), async {
            start.await?;
            exercise(endpoint.clone(), seeded, store).await
        })
        .await;
        stop.cancel();
        result
    };
    let joined = Box::pin(async { tokio::join!(server, client) });
    let (server, client) = tokio::time::timeout(Duration::from_secs(30), joined).await?;
    server?;
    client??;
    Ok(())
}
