//! Self-contained extension-host harness for `compaction_integration`.
#![allow(
    dead_code,
    missing_docs,
    clippy::unwrap_used,
    reason = "integration test harness"
)]

mod ext;

#[allow(unused_imports, reason = "used by compaction_integration")]
pub use ext::storage_cfg;

use super::support::{R, agents, inference, models, operations, services, tools};
use ext::{
    CAP_TOML, COMP_TOML, capture_factory, compaction_factory, host_declarations, states,
    tool_manifest,
};
use norte_core::Message;
use north_agent_loop::{
    AgentLoop, ContextBudgetSnapshot, ContextManagerError, ContextPrepareRequest,
    ContextTransition, DeliveryPolicy, InputId, SubmitRequest, WakePolicy,
};
use north_conversations::{
    ConversationId, ConversationStore, CreateConversation, ItemId, MessageEvidence,
    MessageProvenance, NewMessage, OperationId, SegmentId, Wait,
};
use north_extension_api::ExtensionId;
use north_extension_host::{
    InstanceRoot, ManifestDigest, Registration, RunningExtensions, initialize_all, manifest,
};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub type PlanFn = Box<
    dyn Fn(&ContextPrepareRequest) -> Result<Option<ContextTransition>, ContextManagerError>
        + Send
        + Sync,
>;
pub type ErasedStore = Arc<dyn ConversationStore<Writer = north_conversations::ConversationWriter>>;

pub struct ScriptedState {
    pub plan: Mutex<Option<PlanFn>>,
    pub prepare_calls: std::sync::atomic::AtomicUsize,
    pub applied: Mutex<Vec<(ConversationId, OperationId, SegmentId)>>,
    pub rejected: Mutex<Vec<(ConversationId, OperationId, ContextManagerError)>>,
    pub unaccounted: Mutex<Option<norte_core::Usage>>,
    pub rejected_usage: Mutex<Option<norte_core::Usage>>,
    pub loop_handle: Mutex<Option<Arc<dyn AgentLoop>>>,
    pub store: Mutex<Option<ErasedStore>>,
}

pub struct Harness {
    _temp: tempfile::TempDir,
    pub root: InstanceRoot,
    running: RunningExtensions,
    pub state: Arc<ScriptedState>,
    pub inference: Arc<inference::Scripted>,
}

impl Harness {
    pub async fn start(
        responses: Vec<inference::Response>,
        with_tool: bool,
        plan: Option<PlanFn>,
    ) -> R<Self> {
        Self::start_custom(responses, with_tool, plan, None, None, None).await
    }

    pub async fn start_custom(
        responses: Vec<inference::Response>,
        with_tool: bool,
        plan: Option<PlanFn>,
        catalog: Option<models::Catalog>,
        continuity_limits: Option<north_inference_api::ContinuityLimits>,
        instructions: Option<north_agents::Instructions>,
    ) -> R<Self> {
        Self::start_with_config(
            responses,
            with_tool,
            plan,
            catalog,
            continuity_limits,
            instructions,
            "[authority]\ninteractive_extensions = [\"example.capture\"]\n",
        )
        .await
    }

    pub async fn start_with_config(
        responses: Vec<inference::Response>,
        with_tool: bool,
        plan: Option<PlanFn>,
        catalog: Option<models::Catalog>,
        continuity_limits: Option<north_inference_api::ContinuityLimits>,
        instructions: Option<north_agents::Instructions>,
        loop_config: &str,
    ) -> R<Self> {
        let temp = tempfile::tempdir()?;
        let cfg = temp.path().join("north.toml");
        std::fs::write(&cfg, "")?;
        let root = InstanceRoot::for_config(&cfg)?;
        root.ensure_layout()?;
        let loop_dir = root.extension_dir(&ExtensionId::new("north.agent-loop")?);
        std::fs::create_dir_all(&loop_dir)?;
        std::fs::write(loop_dir.join("config.toml"), loop_config)?;
        let comp_dir = root.extension_dir(&ExtensionId::new("example.compaction")?);
        std::fs::create_dir_all(&comp_dir)?;
        let state = Arc::new(ScriptedState {
            plan: Mutex::new(plan),
            prepare_calls: std::sync::atomic::AtomicUsize::new(0),
            applied: Mutex::new(Vec::new()),
            rejected: Mutex::new(Vec::new()),
            unaccounted: Mutex::new(None),
            rejected_usage: Mutex::new(None),
            loop_handle: Mutex::new(None),
            store: Mutex::new(None),
        });
        states()
            .lock()
            .unwrap()
            .insert(comp_dir, Arc::clone(&state));
        let mut reg = agents::Registry::new();
        let mut def = agents::definition("alpha")?;
        if let Some(inst) = instructions {
            def.instructions = inst;
        }
        if with_tool {
            def.tools = north_tools::ToolSelection {
                include: vec![north_tools::ToolSelector::Group {
                    extension: ExtensionId::new("example.tools")?,
                    group: north_tools::ToolGroupId::new("fs")?,
                }],
                exclude: Vec::new(),
                aliases: Vec::new(),
            };
        }
        reg.add(def);
        let cat = if let Some(c) = catalog {
            c
        } else {
            let mut c = models::Catalog::new();
            c.add("primary", "acme/edge", "family/model-a")?;
            c.with_default("primary")?
        };
        let mut inf_raw = inference::Scripted::new(responses);
        if let Some(cl) = continuity_limits {
            inf_raw = inf_raw.with_continuity_limits(cl);
        }
        let inf = Arc::new(inf_raw);
        let host_services = services::HostServices {
            agents: Arc::new(reg.with_default("alpha")?),
            models: Arc::new(cat),
            inference: Arc::clone(&inf),
            operations: Arc::new(operations::Operations::new()),
            conversations: None,
            missing: BTreeSet::default(),
            declarations: host_declarations()?,
        };
        let regs = build_registrations(&root, with_tool)?;
        let running = initialize_all(regs, &root, &host_services).await?;
        Ok(Self {
            _temp: temp,
            root,
            running,
            state,
            inference: inf,
        })
    }

    pub fn loop_svc(&self) -> Arc<dyn AgentLoop> {
        self.state.loop_handle.lock().unwrap().clone().unwrap()
    }

    pub fn store(&self) -> ErasedStore {
        self.state.store.lock().unwrap().clone().unwrap()
    }

    pub fn create_conv(
        &self,
        msgs: Vec<(ItemId, Message, MessageProvenance)>,
    ) -> R<ConversationId> {
        let id = ConversationId::generate();
        let store = self.state.store.lock().unwrap().clone().unwrap();
        let messages = msgs
            .into_iter()
            .map(|(id, message, provenance)| NewMessage {
                id,
                message,
                provenance,
                evidence: MessageEvidence::default(),
            })
            .collect();
        store.create(
            CreateConversation {
                id,
                operation_id: OperationId::generate(),
                name: north_conversations::ConversationName::new("c9")?,
                messages,
            },
            &Wait::new(Duration::from_secs(5)),
        )?;
        Ok(id)
    }

    pub async fn stop(self) -> R {
        let key = self
            .root
            .extension_dir(&ExtensionId::new("example.compaction")?);
        states().lock().unwrap().remove(&key);
        self.running.shutdown().await?;
        Ok(())
    }
}

fn build_registrations(root: &InstanceRoot, with_tool: bool) -> R<Vec<Registration>> {
    let d = ManifestDigest::parse_hex("ab".repeat(32))?;
    let conv_m = manifest::parse(include_bytes!(
        "../../../north-conversations-jsonl/extension.toml"
    ))?;
    let loop_m = manifest::parse(include_bytes!("../../extension.toml"))?;
    let mut regs = vec![
        Registration::new(
            conv_m,
            None,
            d.clone(),
            north_conversations_jsonl::extension,
        ),
        Registration::new(loop_m, None, d.clone(), north_agent_loop::extension),
        Registration::new(
            manifest::parse(COMP_TOML)?,
            None,
            d.clone(),
            compaction_factory,
        ),
        Registration::new(manifest::parse(CAP_TOML)?, None, d.clone(), capture_factory),
    ];
    if with_tool {
        let td = root.extension_dir(&ExtensionId::new("example.tools")?);
        std::fs::create_dir_all(&td)?;
        std::fs::write(
            td.join("provider.txt"),
            "tool=echo\ngroup=fs\nfail=0\ndelay_ms=0\ncancel=0\ngate=0\n",
        )?;
        regs.push(Registration::new(
            tool_manifest("example.tools")?,
            None,
            d,
            tools::extension,
        ));
    }
    Ok(regs)
}

pub fn budget_snap() -> ContextBudgetSnapshot {
    ContextBudgetSnapshot {
        context_window: Some(1000),
        reserved_output: 100,
        reserved_reasoning: 0,
        effective_input_budget: Some(900),
        current_input_tokens: 800,
        measurement: north_agent_loop::BudgetMeasurement::Observed,
        utilization_bps: Some(8888),
        post_transition_input_tokens: Some(120),
    }
}

pub fn submit_req(
    conversation: ConversationId,
    input: InputId,
    item: ItemId,
    text: &str,
) -> SubmitRequest {
    SubmitRequest {
        conversation,
        agent: None,
        model_override: None,
        reasoning_override: None,
        input,
        operation: OperationId::generate(),
        item,
        message: Message::user(text),
        delivery: DeliveryPolicy::Submit,
        wake: WakePolicy::WakeIfIdle,
    }
}
