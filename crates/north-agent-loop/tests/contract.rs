//! Public loop contract values.
#![cfg(feature = "contract")]

use norte_core::{Message, Role};
use north_agent_loop::{
    AgentLoopContract, DeliveryPolicy, ExternalInputContract, InputId, SubmitRequest, WakePolicy,
};
use north_conversations::{ConversationId, ItemId, OperationId};
use north_extension_api::ServiceContract;

#[test]
fn the_loop_services_have_canonical_identities() {
    assert_eq!(AgentLoopContract::ID, "north.agent-loop.execute");
    assert_eq!(AgentLoopContract::VERSION, "0.3.0");
    assert_eq!(ExternalInputContract::ID, "north.agent-loop.external-input");
    assert_eq!(ExternalInputContract::VERSION, "0.1.0");
}

#[test]
fn a_user_request_is_built_from_native_identities() {
    let request = SubmitRequest {
        conversation: ConversationId::generate(),
        agent: None,
        model_override: None,
        reasoning_override: None,
        input: InputId::generate(),
        operation: OperationId::generate(),
        item: ItemId::generate(),
        message: Message::user("hello"),
        delivery: DeliveryPolicy::Submit,
        wake: WakePolicy::WakeIfIdle,
    };
    assert!(request.agent.is_none());
    assert_eq!(request.message.role, Role::User);
    assert_eq!(request.message.text(), "hello");
}
