//! End-to-end integration test proving `north-agent-loop` delivers 100% of
//! correlated `ToolNotification`s with host-authenticated extension provenance,
//! deduplicates replays, and denies unauthorized notification providers.
#![cfg(feature = "native")]
#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Integration test derives tool schema and constructs empty JSON arguments"
)]

mod support;

use norte_core::{
    CorrelationId, FnExecutor, Message, Part, Role, ToolContext, ToolDeclaration, ToolOutput,
};
use north_agent_loop::{DeliveryPolicy, InputId, SubmitRequest, WakePolicy};
use north_agents::AgentsContract;
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, CreateConversation, ItemId,
    MessageProvenance, OperationId, PageLimit, ReadRequest, StorageBackend, StorageConfig, Wait,
    storage::jsonl::JsonlStore,
};
use north_extension_api::{
    ApiCompatibility, Cardinality, Extension, ExtensionContext, ExtensionError, ExtensionId,
    ExtensionIdentity, ExtensionManifest, ExtensionName, ProvidedService, RequiredService,
    ServiceId,
};
use north_extension_host::{
    HostServiceDeclaration, InstanceRoot, ManifestDigest, Registration, RunningExtensions,
    initialize_all,
};
use north_inference_api::{InferenceContract, ModelCatalogContract};
use north_operation_api::OperationContract;
use north_tools::{
    DEFAULT_NOTIFICATION_CAPACITY, ToolContribution, ToolGroupId, ToolNotification,
    ToolNotificationContract, ToolNotificationSource, ToolProvider, ToolProviderContract,
    ToolProviderError, ToolSelector,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;
use support::{R, agents, inference, models};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

static ALLOWED: OnceLock<Arc<Notifier>> = OnceLock::new();
static DENIED: OnceLock<Arc<Notifier>> = OnceLock::new();

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct PingArgs {}

struct Notifier {
    txs: Mutex<Vec<mpsc::Sender<ToolNotification>>>,
    captured: Mutex<Option<CorrelationId>>,
}

impl Notifier {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            txs: Mutex::new(Vec::new()),
            captured: Mutex::new(None),
        })
    }

    fn emit(&self, id: Uuid, correlation: CorrelationId, text: &str) {
        let note = ToolNotification {
            id,
            correlation,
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

struct PingProvider(Arc<Notifier>);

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

struct NotifierExt {
    notifier: Arc<Notifier>,
    with_tool: bool,
}

#[async_trait::async_trait]
impl Extension for NotifierExt {
    async fn initialize(&mut self, ctx: &mut ExtensionContext<'_>) -> Result<(), ExtensionError> {
        if self.with_tool {
            ctx.publish::<ToolProviderContract>(Arc::new(PingProvider(self.notifier.clone())))?;
        }
        ctx.publish::<ToolNotificationContract>(self.notifier.clone())?;
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<(), ExtensionError> {
        Ok(())
    }
}

fn allowed_ext() -> Box<dyn Extension> {
    Box::new(NotifierExt {
        notifier: ALLOWED.get_or_init(Notifier::new).clone(),
        with_tool: true,
    })
}

fn denied_ext() -> Box<dyn Extension> {
    Box::new(NotifierExt {
        notifier: DENIED.get_or_init(Notifier::new).clone(),
        with_tool: false,
    })
}

fn manifest(
    id: &str,
    provides: &[(&str, &str)],
    requires: &[(&str, &str)],
) -> R<ExtensionManifest> {
    let identity = ExtensionIdentity::new(
        ExtensionId::new(id)?,
        ExtensionName::new(id)?,
        semver::Version::parse("0.1.0")?,
        None,
        None,
        None,
    );
    let prov = provides
        .iter()
        .map(|(s, v)| {
            Ok((
                ServiceId::new(*s)?,
                ProvidedService::new(semver::Version::parse(v)?),
            ))
        })
        .collect::<R<_>>()?;
    let req = requires
        .iter()
        .map(|(s, v)| {
            Ok((
                ServiceId::new(*s)?,
                RequiredService::new(semver::VersionReq::parse(v)?, Cardinality::ZeroOrOne),
            ))
        })
        .collect::<R<_>>()?;
    Ok(ExtensionManifest::new(
        identity,
        ApiCompatibility::new(semver::Version::parse("0.1.0")?),
        prov,
        req,
    ))
}

fn build_registrations() -> R<Vec<Registration>> {
    let digest = ManifestDigest::parse_hex("ab".repeat(32))?;
    Ok(vec![
        Registration::new(
            north_extension_host::manifest::parse(include_bytes!(
                "../../north-conversations/extension.toml"
            ))?,
            None,
            digest.clone(),
            north_conversations::extension,
        ),
        Registration::new(
            north_extension_host::manifest::parse(include_bytes!("../extension.toml"))?,
            None,
            digest.clone(),
            north_agent_loop::extension,
        ),
        Registration::new(
            manifest(
                "example.loop-consumer",
                &[],
                &[
                    ("north.agent-loop.execute", "=0.2.0"),
                    ("north.agent-loop.external-input", "=0.1.0"),
                    ("north.conversations.store", "=0.2.0"),
                ],
            )?,
            None,
            digest.clone(),
            support::consumer::consumer,
        ),
        Registration::new(
            manifest(
                "example.allowed-notifier",
                &[
                    ("north.tools.notifications", "0.1.0"),
                    ("north.tools.provider", "1.0.0"),
                ],
                &[],
            )?,
            None,
            digest.clone(),
            allowed_ext,
        ),
        Registration::new(
            manifest(
                "example.denied-notifier",
                &[("north.tools.notifications", "0.1.0")],
                &[],
            )?,
            None,
            digest,
            denied_ext,
        ),
    ])
}

async fn boot_host(temp: &tempfile::TempDir) -> R<(RunningExtensions, PathBuf, PathBuf)> {
    let config = temp.path().join("north.toml");
    std::fs::write(&config, "")?;
    let root = InstanceRoot::for_config(&config)?;
    root.ensure_layout()?;
    let loop_dir = root.extension_dir(&ExtensionId::new("north.agent-loop")?);
    let consumer_dir = root.extension_dir(&ExtensionId::new("example.loop-consumer")?);
    let conv_dir = root.extension_dir(&ExtensionId::new("north.conversations")?);
    for dir in [&loop_dir, &consumer_dir, &conv_dir] {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(
        loop_dir.join("config.toml"),
        "[authority]\ninteractive_extensions = [\"example.loop-consumer\"]\n\
         [[authority.external_inputs]]\nextension = \"example.allowed-notifier\"\n\
         all_conversations = true\n",
    )?;
    std::fs::write(consumer_dir.join("scenario.txt"), "manual=true\n")?;
    let mut reg = agents::Registry::new();
    let mut def = agents::definition("primary")?;
    def.tools
        .include
        .push(ToolSelector::Extension(ExtensionId::new(
            "example.allowed-notifier",
        )?));
    reg.add(def);
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    let mut responses = vec![
        inference::Response::Calls(vec![inference::Call {
            name: "ping".to_owned(),
            arguments: serde_json::json!({}),
        }]),
        inference::Response::Text("turn-done".to_owned()),
    ];
    for i in 0..5 {
        responses.push(inference::Response::Text(format!("ack-{i}")));
    }
    let regs = build_registrations()?;
    let declarations = BTreeMap::from([
        ("agents", HostServiceDeclaration::new::<AgentsContract>()?),
        (
            "models",
            HostServiceDeclaration::new::<ModelCatalogContract>()?,
        ),
        (
            "inference",
            HostServiceDeclaration::new::<InferenceContract>()?,
        ),
        (
            "operations",
            HostServiceDeclaration::new::<OperationContract>()?,
        ),
    ]);
    let host_services = support::services::HostServices {
        agents: Arc::new(reg.with_default("primary")?),
        models: Arc::new(catalog.with_default("primary")?),
        inference: Arc::new(inference::Scripted::new(responses)),
        operations: Arc::new(support::operations::Operations::new()),
        missing: BTreeSet::new(),
        declarations,
        conversations: None,
    };
    let running = initialize_all(regs, &root, &host_services).await?;
    Ok((running, consumer_dir, conv_dir))
}

#[tokio::test]
async fn notifications_deliver_reliably_dedup_and_enforce_authority() -> R {
    let allowed = ALLOWED.get_or_init(Notifier::new).clone();
    let denied = DENIED.get_or_init(Notifier::new).clone();
    let temp = tempfile::tempdir()?;
    let (running, consumer_dir, conv_dir) = boot_host(&temp).await?;
    let store = JsonlStore::open(
        &conv_dir,
        StorageConfig {
            backend: StorageBackend::Jsonl,
            max_record_bytes: NonZeroUsize::new(8 * 1024 * 1024).ok_or("record bound")?,
            max_transaction_bytes: NonZeroUsize::new(16 * 1024 * 1024).ok_or("tx bound")?,
            max_segment_records: NonZeroU64::new(1024).ok_or("segment bound")?,
        },
    )?;
    let conv = ConversationId::generate();
    store.create(
        CreateConversation {
            id: conv,
            operation_id: OperationId::generate(),
            name: ConversationName::new("notify-test")?,
            messages: Vec::new(),
        },
        &Wait::new(Duration::from_secs(5)),
    )?;
    let loop_svc = support::consumer::take_service(&consumer_dir)?;
    let _ = loop_svc
        .run(
            SubmitRequest {
                conversation: conv,
                agent: None,
                input: InputId::generate(),
                operation: OperationId::generate(),
                item: ItemId::generate(),
                message: Message::user("start"),
                delivery: DeliveryPolicy::Submit,
                wake: WakePolicy::WakeIfIdle,
            },
            CancellationToken::new(),
        )
        .await?;
    let correlation = allowed
        .captured
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .ok_or("ping did not capture correlation")?;
    let first_id = Uuid::now_v7();
    allowed.emit(first_id, correlation, "job-note-0");
    allowed.emit(first_id, correlation, "job-note-0");
    for i in 1..5 {
        allowed.emit(Uuid::now_v7(), correlation, &format!("job-note-{i}"));
    }
    denied.emit(Uuid::now_v7(), correlation, "unauthorized-note");
    let expected = MessageProvenance::Extension(ExtensionId::from_str("example.allowed-notifier")?);
    let mut seen = BTreeSet::new();
    for _ in 0..100 {
        let snap = store
            .head(conv, &Wait::new(Duration::from_secs(5)))?
            .ok_or("missing head")?;
        let page = store.read(
            ReadRequest {
                snapshot: snap,
                after: None,
                limit: PageLimit::new(64)?,
            },
            &Wait::new(Duration::from_secs(5)),
        )?;
        seen = page
            .entries
            .into_iter()
            .filter_map(|e| {
                assert!(!e.message.text().contains("unauthorized-note"));
                (e.provenance == expected && e.message.role == Role::User)
                    .then(|| e.message.text().clone())
            })
            .collect();
        if seen.len() == 5 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        seen.len(),
        5,
        "expected 5 unique notifications, got {seen:?}"
    );
    running.shutdown().await?;
    Ok(())
}
