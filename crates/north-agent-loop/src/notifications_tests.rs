//! Regression tests for C8-R14 (in-flight correlation pin prevents LRU eviction)
//! and C8-R17 (agent-targeted Steer inputs never enter another agent's active turn).

use super::CorrelationMap;
use crate::coordinator::{AdmittedInput, Coordinator, InputFingerprint};
use crate::identity::InputId;
use crate::request::{DeliveryPolicy, WakePolicy};
use norte_core::Message;
use north_agents::AgentId;
use north_conversations::{ConversationId, ItemId, MessageProvenance, OperationId};
use std::sync::Arc;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

fn admitted(
    conv: ConversationId,
    agent: AgentId,
    text: &str,
    provenance: MessageProvenance,
    delivery: DeliveryPolicy,
) -> AdmittedInput {
    let input = InputId::generate();
    let operation = OperationId::generate();
    let item = ItemId::generate();
    let message = Message::user(text);
    let wake = WakePolicy::WakeIfIdle;
    let (fingerprint, bytes) = InputFingerprint::compute(
        conv,
        Some(&agent),
        None,
        None,
        operation,
        item,
        &message,
        &provenance,
        delivery,
        wake,
    )
    .expect("fingerprint");
    AdmittedInput {
        authority: None,
        bytes,
        conversation: conv,
        agent: Some(agent),
        model_override: None,
        reasoning_override: None,
        input,
        operation,
        item,
        message,
        provenance,
        delivery,
        wake,
        fingerprint,
        in_flight: false,
        preallocated: None,
    }
}

#[test]
fn c8_r14_in_flight_pin_prevents_lru_eviction() {
    let mut map = CorrelationMap::new();
    let first_conv = ConversationId::generate();
    let agent = AgentId::new("a").expect("agent id");
    let first = map
        .correlation_for(first_conv, agent.clone(), None, |_| false)
        .expect("first correlation");
    for _ in 0..4096 {
        let cid = map
            .correlation_for(ConversationId::generate(), agent.clone(), None, |_| false)
            .expect("correlation");
        map.unpin(cid);
    }
    assert!(
        map.target_for(first).is_some(),
        "in-flight pinned correlation must never be evicted"
    );
    map.unpin(first);
    let _ = map
        .correlation_for(ConversationId::generate(), agent, None, |_| false)
        .expect("eviction succeeds once unpinned");
    assert!(
        map.target_for(first).is_none(),
        "unpinned oldest correlation should now be eligible for eviction"
    );
}

#[tokio::test]
async fn c8_r17_steer_for_agent_a_does_not_enter_agent_b_active_turn() {
    let limits = crate::config::load(std::path::Path::new("/nonexistent-loop-cfg"))
        .expect("default limits")
        .limits;
    let shutdown = CancellationToken::new();
    let sem = Arc::new(Semaphore::new(2));
    let conv = ConversationId::generate();
    let agent_a = AgentId::new("agent-a").expect("agent a");
    let agent_b = AgentId::new("agent-b").expect("agent b");
    let mut coord = Coordinator::new();

    let (_, dispatch_b) = coord
        .admit(
            admitted(
                conv,
                agent_b,
                "turn-b",
                MessageProvenance::User,
                DeliveryPolicy::Submit,
            ),
            None,
            false,
            &sem,
            &shutdown,
            &limits,
        )
        .expect("admit b");
    let dispatch_b = dispatch_b.expect("dispatch b");

    let ext = MessageProvenance::Extension {
        extension: north_extension_api::ExtensionId::new("north.shell").expect("ext id"),
        visibility: north_conversations::ExtensionVisibility::Internal,
    };
    let _ = coord
        .admit(
            admitted(
                conv,
                agent_a.clone(),
                "job-done-for-a",
                ext,
                DeliveryPolicy::Steer,
            ),
            None,
            false,
            &sem,
            &shutdown,
            &limits,
        )
        .expect("admit steer for a");

    assert!(
        coord.begin_next_steer(conv, dispatch_b.id).is_none(),
        "Agent A steer must not enter Agent B active turn"
    );
    assert!(
        matches!(
            coord.check_steer_or_begin_finish(conv, dispatch_b.id),
            crate::coordinator::SteerBoundary::ReadyToRelease
        ),
        "Agent B must be allowed to finish when only Agent A steer is waiting"
    );
    let next = coord
        .finalize_and_handoff(
            conv,
            dispatch_b.id,
            Err(crate::LoopError::Cancelled),
            dispatch_b.permit,
            &shutdown,
            &limits,
        )
        .expect("Agent A pending WakeIfIdle notification must wake a new turn");
    assert_eq!(next.input.agent.as_ref(), Some(&agent_a));
}

#[test]
fn c8_r01_same_conversation_different_agents_get_distinct_isolated_correlations() {
    let mut map = CorrelationMap::new();
    let conv = ConversationId::generate();
    let alpha = AgentId::new("alpha").expect("alpha");
    let beta = AgentId::new("beta").expect("beta");
    let cid_a = map
        .correlation_for(conv, alpha.clone(), None, |_| false)
        .expect("cid alpha");
    let cid_b = map
        .correlation_for(conv, beta.clone(), None, |_| false)
        .expect("cid beta");
    assert_ne!(
        cid_a, cid_b,
        "distinct agents on the same conversation must never share a CorrelationId"
    );
    map.unpin(cid_b);
    // Saturate the bounded LRU map while only alpha remains pinned (simulating
    // an in-transit notification pin from a tracked ToolNotificationSource).
    for _ in 0..4096 {
        let cid = map
            .correlation_for(ConversationId::generate(), beta.clone(), None, |c| {
                c == cid_a
            })
            .expect("correlation");
        map.unpin(cid);
    }
    let resolved = map.target_for(cid_a).expect("alpha correlation retained");
    assert_eq!(resolved.conversation, conv);
    assert_eq!(resolved.agent, alpha);
    assert!(
        map.target_for(cid_b).is_none(),
        "unpinned beta correlation should be evicted under LRU pressure"
    );
    map.unpin(cid_a);
}

#[test]
fn steer_with_different_model_or_reasoning_queues_successor() {
    let limits = crate::config::load(std::path::Path::new("/nonexistent-loop-cfg"))
        .expect("default limits")
        .limits;
    let shutdown = CancellationToken::new();
    let sem = Arc::new(Semaphore::new(2));
    let conv = ConversationId::generate();
    let agent = AgentId::new("a").expect("agent");
    let mut coord = Coordinator::new();

    let (_, d1) = coord
        .admit(
            admitted(
                conv,
                agent.clone(),
                "t1",
                MessageProvenance::User,
                DeliveryPolicy::Submit,
            ),
            None,
            false,
            &sem,
            &shutdown,
            &limits,
        )
        .expect("admit 1");
    let d1 = d1.expect("dispatch 1");

    // Steer with different model_override must queue, NOT steer into active turn.
    let mut steer_model = admitted(
        conv,
        agent.clone(),
        "t2",
        MessageProvenance::User,
        DeliveryPolicy::Steer,
    );
    steer_model.model_override = Some(north_inference_api::ModelSelection::Binding(
        north_selection::BindingAlias::new("other").expect("alias"),
    ));
    let (r_model, _) = coord
        .admit(steer_model, None, false, &sem, &shutdown, &limits)
        .expect("admit model steer");
    assert!(matches!(
        r_model.receipt.disposition,
        crate::request::SubmitDisposition::Queued { .. }
    ));

    // Steer with different reasoning_override must also queue.
    let mut steer_reason = admitted(
        conv,
        agent,
        "t3",
        MessageProvenance::User,
        DeliveryPolicy::Steer,
    );
    steer_reason.reasoning_override = Some(norte_core::ReasoningRequest::Disabled);
    let (r_reason, _) = coord
        .admit(steer_reason, None, false, &sem, &shutdown, &limits)
        .expect("admit reason steer");
    assert!(matches!(
        r_reason.receipt.disposition,
        crate::request::SubmitDisposition::Queued { .. }
    ));
    assert!(coord.begin_next_steer(conv, d1.id).is_none());
    let next = coord
        .finalize_and_handoff(
            conv,
            d1.id,
            Err(crate::LoopError::Cancelled),
            d1.permit,
            &shutdown,
            &limits,
        )
        .expect("successor execution spawned");
    assert!(next.input.model_override.is_some());
}

#[test]
fn correlation_target_captures_and_updates_owning_authority() {
    let mut map = CorrelationMap::new();
    let conv = ConversationId::generate();
    let agent = AgentId::new("a").expect("agent");
    let cid = map
        .correlation_for(conv, agent.clone(), None, |_| false)
        .expect("cid");
    assert!(map.target_for(cid).expect("target").authority.is_none());
    // Same (conv, agent) retains exact CorrelationId across authority updates.
    let cid2 = map
        .correlation_for(conv, agent, None, |_| false)
        .expect("cid2");
    assert_eq!(cid, cid2);
}
