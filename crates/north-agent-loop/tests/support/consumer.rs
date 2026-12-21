//! Consumer extension exercising the published loop contract.
//!
//! Its scenario is operator-style configuration in its own extension
//! directory. It creates the conversation when absent, optionally seeds an
//! interrupted tool call, runs the loop the configured number of times and
//! writes a content-free result summary.

use async_trait::async_trait;
use norte_core::{CallId, Message, Part, Role, ToolCallPart, ToolName};
use north_agent_loop::{AgentLoopContract, RunRequest};
use north_agents::AgentId;
use north_conversations::{
    ConversationId, ConversationName, ConversationsContract, CreateConversation, ItemId,
    NewMessage, OperationId, Wait,
};
use north_extension_api::{Extension, ExtensionContext, ExtensionError};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

type Services = Mutex<std::collections::BTreeMap<PathBuf, Arc<dyn north_agent_loop::AgentLoop>>>;
fn services() -> &'static Services {
    static SERVICES: OnceLock<Services> = OnceLock::new();
    SERVICES.get_or_init(Mutex::default)
}
type Stores = Mutex<
    std::collections::BTreeMap<
        PathBuf,
        Arc<
            dyn north_conversations::ConversationStore<
                    Writer = north_conversations::ConversationWriter,
                >,
        >,
    >,
>;
fn stores() -> &'static Stores {
    static STORES: OnceLock<Stores> = OnceLock::new();
    STORES.get_or_init(Mutex::default)
}
/// Takes the native store delivered to a manual test consumer.
pub fn take_store(
    directory: &Path,
) -> Result<
    Arc<
        dyn north_conversations::ConversationStore<Writer = north_conversations::ConversationWriter>,
    >,
    ExtensionError,
> {
    stores()
        .lock()
        .map_err(|_| ExtensionError::message("store registry poisoned"))?
        .remove(directory)
        .ok_or_else(|| ExtensionError::message("store missing"))
}
/// Takes the published contract delivered to a manual test consumer.
pub fn take_service(
    directory: &Path,
) -> Result<Arc<dyn north_agent_loop::AgentLoop>, ExtensionError> {
    services()
        .lock()
        .map_err(|_| ExtensionError::message("service registry poisoned"))?
        .remove(directory)
        .ok_or_else(|| ExtensionError::message("service missing"))
}
/// Consumer extension instance.
pub struct Consumer;

#[async_trait]
impl Extension for Consumer {
    async fn initialize(
        &mut self,
        context: &mut ExtensionContext<'_>,
    ) -> Result<(), ExtensionError> {
        let directory = context.directory().root().to_path_buf();
        let text = std::fs::read_to_string(directory.join("scenario.txt"))
            .map_err(|_| ExtensionError::message("scenario is missing"))?;
        let scenario = Scenario::parse(&text)?;
        let service = context.require::<AgentLoopContract>()?;
        if text.lines().any(|line| line == "manual=true") {
            let store = context.require::<ConversationsContract>()?;
            stores()
                .lock()
                .map_err(|_| ExtensionError::message("store registry poisoned"))?
                .insert(directory.clone(), store);
            services()
                .lock()
                .map_err(|_| ExtensionError::message("service registry poisoned"))?
                .insert(directory, service);
            return Ok(());
        }
        let conversations = context.require::<ConversationsContract>()?;
        let conversation = match &scenario.conversation {
            Some(id) => ConversationId::from_str(id)
                .map_err(|_| ExtensionError::message("conversation identity is invalid"))?,
            None => ConversationId::generate(),
        };
        if scenario.conversation.is_none() {
            let store = std::sync::Arc::clone(&conversations);
            let messages = seed(&scenario)?;
            let request = CreateConversation {
                id: conversation,
                operation_id: OperationId::generate(),
                name: ConversationName::new("fixture")
                    .map_err(|_| ExtensionError::message("conversation name is invalid"))?,
                messages,
            };
            tokio::task::spawn_blocking(move || {
                let wait = Wait::new(Duration::from_secs(5));
                store.create(request, &wait)
            })
            .await
            .map_err(|_| ExtensionError::message("conversation task failed"))?
            .map_err(|_| ExtensionError::message("conversation creation failed"))?;
        }
        let agents: Vec<Option<AgentId>> = scenario
            .agents
            .iter()
            .map(|agent| AgentId::new(agent.clone()).map(Some))
            .collect::<Result<_, _>>()
            .map_err(|_| ExtensionError::message("agent identity is invalid"))?;
        let mut output = format!("conversation={conversation}\n");
        let mut repeated: Option<(OperationId, ItemId)> = None;
        for run in 0..scenario.runs {
            let agent = agents
                .get(usize::try_from(run).unwrap_or(usize::MAX))
                .or_else(|| agents.first())
                .cloned()
                .flatten();
            let (operation, item) = match repeated {
                Some((operation, item)) if scenario.repeat => {
                    if scenario.repeat_operation {
                        (operation, ItemId::generate())
                    } else {
                        (operation, item)
                    }
                }
                _ => (OperationId::generate(), ItemId::generate()),
            };
            repeated = Some((operation, item));
            let request = RunRequest {
                conversation,
                agent,
                operation,
                item,
                message: Message::user(scenario.prompt.clone()),
            };
            let cancellation = CancellationToken::new();
            if scenario.cancel {
                cancellation.cancel();
            }
            match service.run(request, cancellation).await {
                Ok(outcome) => writeln!(
                    output,
                    "run={run} termination={:?} inferences={} tool_calls={} revision={} last_assistant={:?}",
                    outcome.termination,
                    outcome.inferences,
                    outcome.tool_calls,
                    outcome.revision.get(),
                    outcome.last_assistant.is_some(),
                )
                .map_err(|_| ExtensionError::message("result formatting failed"))?,
                Err(error) => writeln!(output, "run={run} error={error:?}")
                    .map_err(|_| ExtensionError::message("result formatting failed"))?,
            }
        }
        std::fs::write(directory.join("result.txt"), output)
            .map_err(|_| ExtensionError::message("result write failed"))?;
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<(), ExtensionError> {
        Ok(())
    }
}

/// Fixed conventional factory for this fixture package.
#[must_use]
pub fn consumer() -> Box<dyn Extension> {
    Box::new(Consumer)
}

fn seed(scenario: &Scenario) -> Result<Vec<NewMessage>, ExtensionError> {
    let kind = scenario.seed.as_deref();
    if kind == Some("misordered") {
        return Ok(vec![
            NewMessage {
                id: ItemId::generate(),
                message: Message::tool(vec![norte_core::ToolResultPart::text(
                    CallId::new(),
                    "orphan result",
                )]),
            },
            NewMessage {
                id: ItemId::generate(),
                message: Message::user("earlier turn"),
            },
        ]);
    }
    if !matches!(kind, Some("interrupted" | "partial")) {
        return Ok(Vec::new());
    }
    let call = |text: &str| -> Result<ToolCallPart, ExtensionError> {
        Ok(ToolCallPart {
            call_id: CallId::new(),
            name: ToolName::new("echo")
                .map_err(|_| ExtensionError::message("tool identity is invalid"))?,
            arguments: serde_json::from_str(text)
                .map_err(|_| ExtensionError::message("tool arguments are invalid"))?,
            continuity: None,
        })
    };
    let first = call(r#"{"text":"first"}"#)?;
    let mut assistant = vec![Part::ToolCall(first.clone())];
    if kind == Some("partial") {
        assistant.push(Part::ToolCall(call(r#"{"text":"second"}"#)?));
        let result = norte_core::ToolResultPart::text(first.call_id, "already committed");
        return Ok(vec![
            NewMessage {
                id: ItemId::generate(),
                message: Message::user("earlier turn"),
            },
            NewMessage {
                id: ItemId::generate(),
                message: Message::new(Role::Assistant, assistant),
            },
            NewMessage {
                id: ItemId::generate(),
                message: Message::tool(vec![result]),
            },
        ]);
    }
    Ok(vec![
        NewMessage {
            id: ItemId::generate(),
            message: Message::user("earlier turn"),
        },
        NewMessage {
            id: ItemId::generate(),
            message: Message::new(Role::Assistant, assistant),
        },
    ])
}

struct Scenario {
    prompt: String,
    agents: Vec<String>,
    runs: u32,
    conversation: Option<String>,
    seed: Option<String>,
    repeat: bool,
    repeat_operation: bool,
    cancel: bool,
}

impl Scenario {
    fn parse(text: &str) -> Result<Self, ExtensionError> {
        let mut scenario = Self {
            prompt: "hello".to_owned(),
            agents: Vec::new(),
            runs: 1,
            conversation: None,
            seed: None,
            repeat: false,
            repeat_operation: false,
            cancel: false,
        };
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key {
                "prompt" => value.clone_into(&mut scenario.prompt),
                "agents" => {
                    scenario.agents = value
                        .split(',')
                        .filter(|agent| !agent.is_empty())
                        .map(str::to_owned)
                        .collect();
                }
                "runs" => {
                    scenario.runs = value
                        .parse()
                        .map_err(|_| ExtensionError::message("run count is invalid"))?;
                }
                "conversation" => scenario.conversation = Some(value.to_owned()),
                "seed" => scenario.seed = Some(value.to_owned()),
                "repeat" => scenario.repeat = value == "true",
                "repeat_operation" => scenario.repeat_operation = value == "true",
                "cancel" => scenario.cancel = value == "true",
                _ => {}
            }
        }
        Ok(scenario)
    }
}
