//! Public loop contract values.

use norte_core::{Message, Role};
use north_agent_loop::{AgentLoopContract, RunRequest};
use north_conversations::{ConversationId, ItemId, OperationId};
use north_extension_api::ServiceContract;

#[test]
fn the_loop_service_has_one_canonical_identity() {
    assert_eq!(AgentLoopContract::ID, "north.agent-loop.execute");
    assert_eq!(AgentLoopContract::VERSION, "0.1.0");
}

#[test]
fn a_user_request_is_built_from_native_identities() {
    let request = RunRequest {
        conversation: ConversationId::generate(),
        agent: None,
        operation: OperationId::generate(),
        item: ItemId::generate(),
        message: Message::user("hello"),
    };
    assert!(request.agent.is_none());
    assert_eq!(request.message.role, Role::User);
    assert_eq!(request.message.text(), "hello");
}
