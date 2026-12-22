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

pub fn binding(
    alias: &str,
    max_context: Option<u64>,
    max_output: Option<u64>,
) -> BindingDescriptor {
    let mut builder = GenerationCapabilities::builder();
    if let Some(mc) = max_context {
        builder = builder.max_context(mc);
    }
    if let Some(mo) = max_output {
        builder = builder.max_output(mo);
    }
    BindingDescriptor {
        alias: BindingAlias::new(alias).unwrap(),
        model: ModelRef::new(
            ProviderId::new("openai").unwrap(),
            ModelId::new("fake-model").unwrap(),
        ),
        capabilities: builder.build().unwrap(),
    }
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
            _ => Err(SelectionError::BindingUnavailable(
                BindingAlias::new("unknown").unwrap(),
            )),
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

struct EmptyHost;

impl HostServiceSource for EmptyHost {
    fn provided(&self) -> std::collections::BTreeSet<HostServiceDeclaration> {
        std::collections::BTreeSet::new()
    }

    fn services_for(&self, _extension: &ExtensionId) -> Result<HostServiceSet, HostError> {
        Ok(HostServiceSet::new())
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
            .unwrap()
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

pub async fn open_store() -> TestStore {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("north.toml");
    std::fs::write(&cfg, "").unwrap();
    let root = InstanceRoot::for_config(&cfg).unwrap();
    root.ensure_layout().unwrap();
    let digest = ManifestDigest::parse_hex("ab".repeat(32)).unwrap();
    let conv_manifest =
        manifest::parse(include_bytes!("../../north-conversations/extension.toml")).unwrap();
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
    )
    .unwrap();
    let registrations = vec![
        Registration::new(
            conv_manifest,
            None,
            digest.clone(),
            north_conversations::extension,
        ),
        Registration::new(cap_manifest, None, digest, capture_factory),
    ];
    let running = initialize_all(registrations, &root, &EmptyHost)
        .await
        .unwrap();
    let key = root.extension_dir(&ExtensionId::new("example.capture").unwrap());
    let store = CAPTURED
        .get()
        .unwrap()
        .lock()
        .unwrap()
        .remove(&key)
        .unwrap();
    TestStore {
        _dir: dir,
        _running: running,
        store,
    }
}

pub fn origin() -> ExtensionId {
    ExtensionId::new("north.compaction").unwrap()
}

pub fn seed_conversation(
    store: &CapturedStore,
    messages: Vec<(ItemId, Message, MessageProvenance)>,
) -> (ConversationId, SegmentId) {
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
    store
        .create(
            CreateConversation {
                id,
                operation_id: OperationId::generate(),
                name: ConversationName::new("test").unwrap(),
                messages: new_messages,
            },
            &Wait::new(Duration::from_secs(5)),
        )
        .unwrap();
    (id, SegmentId::root(id))
}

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
        output_reserve: Some(100),
        reasoning_reserve: Some(50),
        available_segment_records: Some(100),
        cancellation: CancellationToken::new(),
        force: false,
    }
}
