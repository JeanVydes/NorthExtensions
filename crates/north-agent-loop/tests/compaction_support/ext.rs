//! Extension registrations and manifests for `compaction_integration`.
#![allow(
    dead_code,
    missing_docs,
    clippy::unwrap_used,
    reason = "integration test harness"
)]

use super::{ErasedStore, ScriptedState};
use crate::support::R;
use north_agent_loop::{
    ContextManager, ContextManagerContract, ContextManagerError, ContextPrepareRequest,
    ContextTransition,
};
use north_agents::AgentsContract;
use north_conversations::{ConversationId, OperationId, SegmentId};
use north_conversations_jsonl::{StorageBackend, StorageConfig};
use north_extension_api::{
    ApiCompatibility, Extension, ExtensionContext, ExtensionError, ExtensionId, ExtensionIdentity,
    ExtensionManifest, ExtensionName, ProvidedService, RequiredService, ServiceId,
};
use north_extension_host::HostServiceDeclaration;
use north_inference_api::{InferenceContract, ModelCatalogContract};
use north_operation_api::{OperationContract, SessionBindingContract};
use std::collections::BTreeMap;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

pub static STATES: OnceLock<Mutex<BTreeMap<PathBuf, Arc<ScriptedState>>>> = OnceLock::new();

pub fn states() -> &'static Mutex<BTreeMap<PathBuf, Arc<ScriptedState>>> {
    STATES.get_or_init(|| Mutex::new(BTreeMap::new()))
}

struct ScriptedManager(Arc<ScriptedState>);

#[async_trait::async_trait]
impl ContextManager for ScriptedManager {
    async fn prepare(
        &self,
        request: ContextPrepareRequest,
    ) -> Result<Option<ContextTransition>, ContextManagerError> {
        self.0
            .prepare_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let maybe = self.0.plan.lock().unwrap().take();
        match maybe {
            Some(f) => f(&request),
            None => Ok(None),
        }
    }

    async fn notify_applied(&self, c: ConversationId, op: OperationId, s: SegmentId) {
        self.0.applied.lock().unwrap().push((c, op, s));
    }

    async fn notify_rejected(&self, c: ConversationId, op: OperationId, r: ContextManagerError) {
        self.0.rejected.lock().unwrap().push((c, op, r));
        if let Some(usage) = self.0.rejected_usage.lock().unwrap().take() {
            *self.0.unaccounted.lock().unwrap() = Some(usage);
        }
    }

    fn take_unaccounted_usage(&self, _conversation: ConversationId) -> Option<norte_core::Usage> {
        self.0.unaccounted.lock().unwrap().take()
    }
}

struct CompactionProviderExt;
pub fn compaction_factory() -> Box<dyn Extension> {
    Box::new(CompactionProviderExt)
}

#[async_trait::async_trait]
impl Extension for CompactionProviderExt {
    async fn initialize(&mut self, ctx: &mut ExtensionContext<'_>) -> Result<(), ExtensionError> {
        let key = ctx.directory().root().to_path_buf();
        let state = states()
            .lock()
            .unwrap()
            .get(&key)
            .cloned()
            .unwrap_or_else(|| {
                Arc::new(ScriptedState {
                    plan: Mutex::new(None),
                    prepare_calls: std::sync::atomic::AtomicUsize::new(0),
                    applied: Mutex::new(Vec::new()),
                    rejected: Mutex::new(Vec::new()),
                    unaccounted: Mutex::new(None),
                    rejected_usage: Mutex::new(None),
                    loop_handle: Mutex::new(None),
                    store: Mutex::new(None),
                })
            });
        ctx.publish::<ContextManagerContract>(Arc::new(ScriptedManager(state)))?;
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<(), ExtensionError> {
        Ok(())
    }
}

struct CaptureConsumerExt;
pub fn capture_factory() -> Box<dyn Extension> {
    Box::new(CaptureConsumerExt)
}

#[async_trait::async_trait]
impl Extension for CaptureConsumerExt {
    async fn initialize(&mut self, ctx: &mut ExtensionContext<'_>) -> Result<(), ExtensionError> {
        let parent = ctx
            .directory()
            .root()
            .parent()
            .ok_or_else(|| ExtensionError::message("missing parent"))?;
        let state = states()
            .lock()
            .unwrap()
            .get(&parent.join("example.compaction"))
            .cloned()
            .ok_or_else(|| ExtensionError::message("missing state"))?;
        *state.loop_handle.lock().unwrap() =
            Some(ctx.require::<north_agent_loop::AgentLoopContract>()?);
        let store: ErasedStore = ctx.require::<north_conversations::ConversationsContract>()?;
        *state.store.lock().unwrap() = Some(store);
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<(), ExtensionError> {
        Ok(())
    }
}

pub fn storage_cfg() -> R<StorageConfig> {
    Ok(StorageConfig {
        backend: StorageBackend::Jsonl,
        max_record_bytes: NonZeroUsize::new(8 * 1024 * 1024).ok_or("record bound")?,
        max_transaction_bytes: NonZeroUsize::new(16 * 1024 * 1024).ok_or("tx bound")?,
        max_segment_records: NonZeroU64::new(1024).ok_or("segment bound")?,
    })
}

pub fn host_declarations() -> R<BTreeMap<&'static str, HostServiceDeclaration>> {
    let mut map = BTreeMap::new();
    map.insert("agents", HostServiceDeclaration::new::<AgentsContract>()?);
    map.insert(
        "models",
        HostServiceDeclaration::new::<ModelCatalogContract>()?,
    );
    map.insert(
        "inference",
        HostServiceDeclaration::new::<InferenceContract>()?,
    );
    map.insert(
        "operations",
        HostServiceDeclaration::new::<OperationContract>()?,
    );
    map.insert(
        "session_binding",
        HostServiceDeclaration::new::<SessionBindingContract>()?,
    );
    Ok(map)
}

pub fn tool_manifest(id: &str) -> R<ExtensionManifest> {
    let mut provides = BTreeMap::new();
    provides.insert(
        ServiceId::new("north.tools.provider")?,
        ProvidedService::new(semver::Version::parse("1.0.0")?),
    );
    Ok(ExtensionManifest::new(
        ExtensionIdentity::new(
            ExtensionId::new(id)?,
            ExtensionName::new("Tools")?,
            semver::Version::parse("0.1.0")?,
            None,
            None,
            None,
        ),
        ApiCompatibility::new(semver::Version::parse("0.1.0")?),
        provides,
        BTreeMap::<ServiceId, RequiredService>::new(),
    ))
}

pub const COMP_TOML: &[u8] = br#"[extension]
id = "example.compaction"
name = "Compaction"
version = "0.1.0"
description = "Scripted compaction provider"
[compatibility]
extension_api = "0.1.0"
[provides."north.agent-loop.context-manager"]
version = "0.1.0"
"#;

pub const CAP_TOML: &[u8] = br#"[extension]
id = "example.capture"
name = "Capture"
version = "0.1.0"
description = "Loop capture consumer"
[compatibility]
extension_api = "0.1.0"
[requires."north.agent-loop.execute"]
version = "0.2.0"
cardinality = "exactly-one"
[requires."north.conversations.store"]
version = "0.2.0"
cardinality = "exactly-one"
"#;
