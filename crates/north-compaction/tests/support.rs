//! Shared deterministic test doubles for `north-compaction` integration tests.
#![allow(
    dead_code,
    missing_docs,
    reason = "shared test harness across integration test binaries"
)]

use norte_core::{GenerationCapabilities, Message, ModelId, ModelRef, ProviderId, Usage};
use north_agent_loop::ContextPrepareRequest;
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, ConversationWriter, ConversationsContract,
    CreateConversation, ItemId, MessageEvidence, MessageProvenance, NewMessage, OperationId,
    SegmentId, Wait,
};
use north_extension_api::{Extension, ExtensionContext, ExtensionError, ExtensionId};
use north_extension_host::{
    HostError, HostServiceDeclaration, HostServiceSet, HostServiceSource, InstanceRoot,
    ManifestDigest, Registration, RunningExtensions, initialize_all, manifest,
};
use north_inference_api::{BindingDescriptor, ModelCatalog, ModelSelection, SelectionError};
use north_operation_api::{
    OperationContract, OperationContributor, OperationError, OperationSource,
};
use north_selection::BindingAlias;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[path = "support_inference.rs"]
pub mod inference;

#[allow(unused_imports, reason = "re-exported for test binaries")]
pub use inference::{FakeInference, usage};

pub type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Builds a deterministic [`BindingDescriptor`] for compaction tests.
///
/// # Errors
/// Returns an error if the alias, provider, model, or capabilities are invalid.
pub fn binding(
    alias: &str,
    max_context: Option<u64>,
    max_output: Option<u64>,
) -> R<BindingDescriptor> {
    let mut builder = GenerationCapabilities::builder();
    if let Some(mc) = max_context {
        builder = builder.max_context(mc);
    }
    if let Some(mo) = max_output {
        builder = builder.max_output(mo);
    }
    Ok(BindingDescriptor {
        alias: BindingAlias::new(alias)?,
        model: ModelRef::new(ProviderId::new("openai")?, ModelId::new("fake-model")?),
        capabilities: builder.build()?,
    })
}

pub struct FakeCatalog {
    pub bindings: Vec<BindingDescriptor>,
}

impl ModelCatalog for FakeCatalog {
    fn list(&self) -> Vec<BindingDescriptor> {
        self.bindings.clone()
    }

    fn resolve(&self, selection: &ModelSelection) -> Result<BindingDescriptor, SelectionError> {
        match selection {
            ModelSelection::Binding(alias) => self
                .bindings
                .iter()
                .find(|b| b.alias == *alias)
                .cloned()
                .ok_or_else(|| SelectionError::BindingUnavailable(alias.clone())),
            ModelSelection::Model { provider, model } => Err(SelectionError::ModelUnavailable {
                provider: provider.clone(),
                model: model.clone(),
            }),
        }
    }

    fn default_binding(&self) -> Option<BindingDescriptor> {
        self.bindings.first().cloned()
    }
}

type CapturedStore = Arc<dyn ConversationStore<Writer = ConversationWriter>>;

static CAPTURED: OnceLock<Mutex<BTreeMap<PathBuf, CapturedStore>>> = OnceLock::new();

struct CaptureStoreExt;

fn capture_factory() -> Box<dyn Extension> {
    Box::new(CaptureStoreExt)
}

struct EmptyOperations;

impl OperationContributor for EmptyOperations {
    fn contribute(&self, _source: Arc<dyn OperationSource>) -> Result<(), OperationError> {
        Ok(())
    }
}

struct EmptyHost;

impl HostServiceSource for EmptyHost {
    fn provided(&self) -> std::collections::BTreeSet<HostServiceDeclaration> {
        let mut services = std::collections::BTreeSet::new();
        if let Ok(declaration) = HostServiceDeclaration::new::<OperationContract>() {
            services.insert(declaration);
        }
        services
    }

    fn services_for(&self, _extension: &ExtensionId) -> Result<HostServiceSet, HostError> {
        let mut set = HostServiceSet::new();
        set.provide::<OperationContract>(Arc::new(EmptyOperations))?;
        Ok(set)
    }
}

#[async_trait::async_trait]
impl Extension for CaptureStoreExt {
    async fn initialize(
        &mut self,
        context: &mut ExtensionContext<'_>,
    ) -> Result<(), ExtensionError> {
        let store = context.require::<ConversationsContract>()?;
        let key = context.directory().root().to_path_buf();
        CAPTURED
            .get_or_init(|| Mutex::new(BTreeMap::new()))
            .lock()
            .map_err(|_| ExtensionError::message("capture mutex poisoned"))?
            .insert(key, store);
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<(), ExtensionError> {
        Ok(())
    }
}

pub struct TestStore {
    _dir: tempfile::TempDir,
    _running: RunningExtensions,
    pub store: CapturedStore,
}

/// Opens an isolated `north-conversations` JSONL store via the extension host.
///
/// # Errors
/// Returns an error if temporary directory creation, manifest parsing, or initialization fails.
pub async fn open_store() -> R<TestStore> {
    let dir = tempfile::tempdir()?;
    let cfg = dir.path().join("north.toml");
    std::fs::write(&cfg, "")?;
    let root = InstanceRoot::for_config(&cfg)?;
    root.ensure_layout()?;
    let digest = ManifestDigest::parse_hex("ab".repeat(32))?;
    let conv_manifest = manifest::parse(include_bytes!(
        "../../north-conversations-jsonl/extension.toml"
    ))?;
    let cap_manifest = manifest::parse(
        br#"[extension]
id = "example.capture"
name = "Capture"
version = "0.1.0"
description = "Test capture"
[compatibility]
extension_api = "0.1.0"
[requires."north.conversations.store"]
version = "0.2.0"
cardinality = "exactly-one"
"#,
    )?;
    let registrations = vec![
        Registration::new(
            conv_manifest,
            None,
            digest.clone(),
            north_conversations_jsonl::extension,
        ),
        Registration::new(cap_manifest, None, digest, capture_factory),
    ];
    let running = initialize_all(registrations, &root, &EmptyHost).await?;
    let key = root.extension_dir(&ExtensionId::new("example.capture")?);
    let store = CAPTURED
        .get()
        .ok_or("capture map missing")?
        .lock()
        .map_err(|_| "capture mutex poisoned")?
        .remove(&key)
        .ok_or("captured store missing")?;
    Ok(TestStore {
        _dir: dir,
        _running: running,
        store,
    })
}

/// Canonical test origin identifier for `north.compaction`.
///
/// # Errors
/// Returns an error if the static extension identifier fails validation.
pub fn origin() -> R<ExtensionId> {
    Ok(ExtensionId::new("north.compaction")?)
}

/// Seeds a new conversation with the provided ordered messages.
///
/// # Errors
/// Returns an error if creating the conversation fails.
pub fn seed_conversation(
    store: &CapturedStore,
    messages: Vec<(ItemId, Message, MessageProvenance)>,
) -> R<(ConversationId, SegmentId)> {
    let id = ConversationId::generate();
    let new_messages = messages
        .into_iter()
        .map(|(item_id, message, provenance)| NewMessage {
            id: item_id,
            message,
            provenance,
            evidence: MessageEvidence::default(),
        })
        .collect();
    store.create(
        CreateConversation {
            id,
            operation_id: OperationId::generate(),
            name: ConversationName::new("test")?,
            messages: new_messages,
        },
        &Wait::new(Duration::from_secs(5)),
    )?;
    Ok((id, SegmentId::root(id)))
}

#[must_use]
pub fn make_request(
    conversation: ConversationId,
    segment_id: SegmentId,
    binding: BindingDescriptor,
    messages: Vec<Message>,
    item_ids: Vec<ItemId>,
    last_usage: Option<Usage>,
) -> ContextPrepareRequest {
    let len = messages.len();
    let provenances = messages
        .iter()
        .map(|m| match m.role {
            norte_core::Role::Assistant => MessageProvenance::Model,
            _ => MessageProvenance::User,
        })
        .collect();
    ContextPrepareRequest {
        conversation,
        segment_id,
        content_revision: north_conversations::ContentRevision::new(1),
        binding,
        instructions_bytes: 200,
        tools_bytes: 120,
        messages,
        item_ids,
        evidence: vec![MessageEvidence::default(); len],
        provenances,
        last_usage,
        last_usage_message_count: None,
        output_reserve: Some(100),
        reasoning_reserve: Some(50),
        available_segment_records: Some(100),
        continuity_token_count: 0,
        max_continuity_tokens: 256,
        max_continuity_token_bytes: 64 * 1024,
        cancellation: CancellationToken::new(),
        force: false,
    }
}
