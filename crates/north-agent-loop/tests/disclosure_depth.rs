//! Boundary regression tests for `D3-R07` / `H38-02`: structured JSON
//! nesting depth (64 accepted, 65 rejected without disclosure) and wide arrays.
#![cfg(feature = "native")]
#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Integration test asserts JSON tool arguments and non-disclosure of deep payloads"
)]

#[path = "disclosure_depth/provider.rs"]
mod provider;
mod support;

use norte_core::{Message, Role};
use north_agent_loop::{DeliveryPolicy, InputId, LoopError, SubmitRequest, WakePolicy};
use north_agents::AgentsContract;
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, CreateConversation, ItemId, OperationId,
    PageLimit, ReadRequest, Wait,
};
use north_conversations_jsonl::{StorageBackend, StorageConfig, storage::jsonl::JsonlStore};
use north_extension_api::ExtensionId;
use north_extension_host::{
    HostServiceDeclaration, InstanceRoot, ManifestDigest, Registration, initialize_all,
};
use north_inference_api::{InferenceContract, ModelCatalogContract};
use north_operation_api::{OperationContract, SessionBindingContract};
use north_tools::ToolSelector;
use provider::{DepthExt, manifest};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::num::{NonZeroU64, NonZeroUsize};
use std::sync::Arc;
use std::time::Duration;
use support::{R, agents, inference, models};
use tokio_util::sync::CancellationToken;

fn build_registrations() -> R<Vec<Registration>> {
    let digest = ManifestDigest::parse_hex("ab".repeat(32))?;
    Ok(vec![
        Registration::new(
            north_extension_host::manifest::parse(include_bytes!(
                "../../north-conversations-jsonl/extension.toml"
            ))?,
            None,
            digest.clone(),
            north_conversations_jsonl::extension,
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
                    ("north.agent-loop.execute", "=0.3.0"),
                    ("north.agent-loop.external-input", "=0.1.0"),
                    ("north.conversations.store", "=0.3.0"),
                ],
            )?,
            None,
            digest.clone(),
            support::consumer::consumer,
        ),
        Registration::new(
            manifest(
                "example.depth-provider",
                &[("north.tools.provider", "1.0.0")],
                &[],
            )?,
            None,
            digest,
            || Box::new(DepthExt),
        ),
    ])
}

fn build_host_services(mode: &str) -> R<support::services::HostServices> {
    let mut reg = agents::Registry::new();
    let mut def = agents::definition("primary")?;
    def.tools
        .include
        .push(ToolSelector::Extension(ExtensionId::new(
            "example.depth-provider",
        )?));
    reg.add(def);
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    let responses = vec![
        inference::Response::Calls(vec![inference::Call {
            name: "depth_probe".to_owned(),
            arguments: json!({ "mode": mode }),
        }]),
        inference::Response::Text("done".to_owned()),
    ];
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
        (
            "session_binding",
            HostServiceDeclaration::new::<SessionBindingContract>()?,
        ),
    ]);
    Ok(support::services::HostServices {
        agents: Arc::new(reg.with_default("primary")?),
        models: Arc::new(catalog.with_default("primary")?),
        inference: Arc::new(inference::Scripted::new(responses)),
        operations: Arc::new(support::operations::Operations::new()),
        missing: BTreeSet::new(),
        declarations,
        conversations: None,
    })
}

async fn run_case(
    mode: &str,
) -> R<(
    Result<north_agent_loop::RunOutcome, LoopError>,
    Vec<Message>,
)> {
    let temp = tempfile::tempdir()?;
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
        "[authority]\ninteractive_extensions = [\"example.loop-consumer\"]\n",
    )?;
    std::fs::write(consumer_dir.join("scenario.txt"), "manual=true\n")?;
    let host_services = build_host_services(mode)?;
    let running = initialize_all(build_registrations()?, &root, &host_services).await?;
    let store = JsonlStore::open(
        &conv_dir,
        StorageConfig {
            backend: StorageBackend::Jsonl,
            max_record_bytes: NonZeroUsize::new(8 * 1024 * 1024).ok_or("record bound")?,
            max_transaction_bytes: NonZeroUsize::new(16 * 1024 * 1024).ok_or("tx bound")?,
            max_segment_records: NonZeroU64::new(1024).ok_or("segment bound")?,
        },
    )?;
    let conv_id = ConversationId::generate();
    let wait = Wait::new(Duration::from_secs(5));
    store.create(
        CreateConversation {
            id: conv_id,
            operation_id: OperationId::generate(),
            name: ConversationName::new("depth")?,
            messages: Vec::new(),
        },
        &wait,
    )?;
    let loop_svc = support::consumer::take_service(&consumer_dir)?;
    let outcome = loop_svc
        .run(
            SubmitRequest {
                conversation: conv_id,
                agent: None,
                model_override: None,
                reasoning_override: None,
                input: InputId::generate(),
                operation: OperationId::generate(),
                item: ItemId::generate(),
                message: Message::user("probe"),
                delivery: DeliveryPolicy::Submit,
                wake: WakePolicy::WakeIfIdle,
            },
            CancellationToken::new(),
        )
        .await;
    let snap = store.head(conv_id, &wait)?.ok_or("missing head")?;
    let page = store.read(
        ReadRequest {
            snapshot: snap,
            after: None,
            limit: PageLimit::new(64)?,
        },
        &wait,
    )?;
    let msgs = page.entries.into_iter().map(|e| e.message).collect();
    running.shutdown().await?;
    Ok((outcome, msgs))
}

#[tokio::test]
async fn structured_json_depth_64_accepted_65_rejected_and_wide_array_supported() -> R {
    let (ok64, msgs64) = run_case("d64").await?;
    assert!(ok64.is_ok(), "depth 64 must succeed: {ok64:?}");
    assert!(msgs64.iter().any(|m| m.role == Role::Tool));

    let (err65, msgs65) = run_case("d65").await?;
    assert!(
        matches!(err65, Err(LoopError::RequestLimit)),
        "depth 65 must reject with RequestLimit: {err65:?}"
    );
    let serialized = serde_json::to_string(&msgs65)?;
    assert!(
        !serialized.contains("secret-depth-leaf"),
        "depth-65 payload must never be disclosed"
    );

    let (ok_wide, msgs_wide) = run_case("wide").await?;
    assert!(ok_wide.is_ok(), "wide array must succeed: {ok_wide:?}");
    assert!(msgs_wide.iter().any(|m| m.role == Role::Tool));
    Ok(())
}
