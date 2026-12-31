//! Malformed causal histories fail before inference or repair.
#![cfg(feature = "native")]
mod support;

use norte_core::{CallId, Message, Part, Role, ToolCallPart, ToolName, ToolResultPart};
use north_agent_loop::{DeliveryPolicy, InputId, LoopError, SubmitRequest, WakePolicy};
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, CreateConversation, ItemId, NewMessage,
    OperationId, Wait,
};
use std::time::Duration;
use support::{R, agents, host, models};
use tokio_util::sync::CancellationToken;

fn histories() -> R<Vec<Vec<Message>>> {
    let id = CallId::new();
    let call = ToolCallPart {
        call_id: id,
        name: ToolName::new("echo")?,
        arguments: serde_json::Value::Null,
        continuity: None,
    };
    let assistant = |parts| Message::new(Role::Assistant, parts);
    let result = || ToolResultPart::text(id, "done");
    Ok(vec![
        vec![assistant(vec![
            Part::ToolCall(call.clone()),
            Part::ToolCall(call.clone()),
        ])],
        vec![
            assistant(vec![Part::ToolCall(call.clone())]),
            Message::tool(vec![result(), result()]),
        ],
        vec![Message::tool(vec![result()])],
        vec![
            Message::tool(vec![result()]),
            assistant(vec![Part::ToolCall(call)]),
        ],
    ])
}

#[tokio::test]
async fn malformed_causal_histories_are_rejected_without_inference() -> R {
    let mut registry = agents::Registry::new();
    registry.add(agents::definition("primary")?);
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    let fixture = host::Fixture::start(host::Options {
        agents: registry.with_default("primary")?,
        models: catalog.with_default("primary")?,
        scenario: "manual=true\n".to_owned(),
        ..host::Options::default()
    })
    .await?;
    let store = fixture.read_store()?;
    let service = fixture.take_service()?;
    for history in histories()? {
        let conversation = ConversationId::generate();
        store.create(
            CreateConversation {
                id: conversation,
                operation_id: OperationId::generate(),
                name: ConversationName::new("malformed")?,
                messages: history
                    .into_iter()
                    .map(|message| {
                        let provenance = match message.role {
                            norte_core::Role::Assistant => {
                                north_conversations::MessageProvenance::Model
                            }
                            norte_core::Role::Tool => {
                                north_conversations::MessageProvenance::Extension {
                                    extension: north_extension_api::ExtensionId::new(
                                        "example.provider",
                                    )
                                    .expect("valid extension id"),
                                    visibility: north_conversations::ExtensionVisibility::Internal,
                                }
                            }
                            _ => north_conversations::MessageProvenance::User,
                        };
                        NewMessage {
                            evidence: north_conversations::MessageEvidence::default(),
                            id: ItemId::generate(),
                            message,
                            provenance,
                        }
                    })
                    .collect(),
            },
            &Wait::new(Duration::from_secs(5)),
        )?;
        let result = service
            .run(
                SubmitRequest {
                    conversation,
                    agent: None,
                    model_override: None,
                    reasoning_override: None,
                    operation: OperationId::generate(),
                    item: ItemId::generate(),
                    input: InputId::generate(),
                    delivery: DeliveryPolicy::Submit,
                    wake: WakePolicy::WakeIfIdle,
                    message: Message::user("continue"),
                },
                CancellationToken::new(),
            )
            .await;
        assert!(matches!(result, Err(LoopError::InvalidHistory)));
    }
    assert_eq!(fixture.inference.requests()?.len(), 0);
    fixture.stop().await
}
