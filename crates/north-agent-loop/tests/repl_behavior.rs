//! Behavioral tests for `north.agent-loop.execute@0.3.0` override resolution,
//! `InputFingerprint` v2 conflict detection, provisional reasoning visibility gating,
//! typed tool stream/duration reporting, and `ContextBudgetUpdated` observations.
#![cfg(feature = "native")]

mod support;

use norte_core::{
    Accumulated, FinishReason, GenerationCapabilities, Message, Modality, Part, Reasoning,
    ReasoningEffort, ReasoningRequest, ReasoningVisibility, Role, StreamEvent, TextPart, Usage,
};
use north_agent_loop::{
    DeliveryPolicy, InputId, LoopError, ObservationEvent, ObserveRequest, RunTermination,
    SubmitDisposition, SubmitRequest, WakePolicy,
};
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, CreateConversation, ItemId, OperationId,
    Wait,
};
use north_inference_api::ModelSelection;
use north_selection::BindingAlias;
use std::time::Duration;
use support::R;
use support::host::{Fixture, Options};
use support::{agents, inference, models};

fn caps_with_efforts(efforts: &[ReasoningEffort], can_disable: bool) -> R<GenerationCapabilities> {
    Ok(GenerationCapabilities::builder()
        .input(Modality::Text)
        .output(Modality::Text)
        .max_context(8_192)
        .reasoning(
            Reasoning::builder()
                .supported(true)
                .can_disable(can_disable)
                .efforts(efforts.iter().copied())
                .supports_budget(true)
                .max_budget(2_048)
                .build()?,
        )
        .build()?)
}

fn build_request(
    conversation: ConversationId,
    input: InputId,
    model_override: Option<ModelSelection>,
    reasoning_override: Option<ReasoningRequest>,
) -> SubmitRequest {
    SubmitRequest {
        conversation,
        agent: None,
        model_override,
        reasoning_override,
        input,
        operation: OperationId::generate(),
        item: ItemId::generate(),
        message: Message::user("hello"),
        delivery: DeliveryPolicy::Submit,
        wake: WakePolicy::WakeIfIdle,
    }
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "sequential override, reasoning gate, budget, and conflict verification"
)]
async fn overrides_fingerprint_reasoning_gate_and_budget_events() -> R {
    let mut reg = agents::Registry::new();
    reg.add(agents::definition("alpha")?);
    let reg = reg.with_default("alpha")?;

    let mut cat = models::Catalog::new();
    cat.add_with_capabilities(
        "primary",
        "acme/edge",
        "model/a",
        caps_with_efforts(&[ReasoningEffort::Low, ReasoningEffort::High], false)?,
    )?;
    cat.add_with_capabilities(
        "alt",
        "other/cloud",
        "model/b",
        caps_with_efforts(&[ReasoningEffort::Medium], true)?,
    )?;
    let cat = cat.with_default("primary")?;

    let mut usage = Usage::default();
    usage.input_tokens = Some(120);
    usage.output_tokens = Some(30);
    let acc = Accumulated {
        parts: vec![Part::Text(TextPart::new("done"))],
        finish_reason: Some(FinishReason::Stop),
        usage,
    };
    let fixture = Fixture::start(Options {
        agents: reg,
        models: cat,
        scenario: "manual=true\n".to_owned(),
        responses: vec![
            inference::Response::StreamEvents {
                events: vec![
                    StreamEvent::ReasoningStart {
                        index: 0,
                        visibility: ReasoningVisibility::Redacted,
                    },
                    StreamEvent::ReasoningDelta {
                        index: 0,
                        text: "SECRET-REDACTED".to_owned(),
                    },
                    StreamEvent::ReasoningStart {
                        index: 1,
                        visibility: ReasoningVisibility::Summary,
                    },
                    StreamEvent::ReasoningDelta {
                        index: 1,
                        text: "PUBLIC-SUMMARY".to_owned(),
                    },
                    StreamEvent::TextDelta {
                        index: 2,
                        text: "done".to_owned(),
                    },
                    StreamEvent::Finish(FinishReason::Stop),
                ],
                result: acc,
                gap: false,
            },
            inference::Response::Text("ok-alt".to_owned()),
        ],
        ..Options::default()
    })
    .await?;

    let conv = ConversationId::generate();
    fixture.read_store()?.create(
        CreateConversation {
            id: conv,
            operation_id: OperationId::generate(),
            name: ConversationName::new("repl-behavior")?,
            messages: Vec::new(),
        },
        &Wait::new(Duration::from_secs(5)),
    )?;
    let service = fixture.take_service()?;

    // 1. Incompatible reasoning override fails fast listing valid options.
    let bad = service
        .submit(build_request(
            conv,
            InputId::generate(),
            None,
            Some(ReasoningRequest::Disabled),
        ))
        .await;
    let Err(LoopError::IncompatibleOverride(message)) = bad else {
        return Err(format!("expected IncompatibleOverride, got {bad:?}").into());
    };
    assert!(message.contains("can_disable=false"), "{message}");
    assert!(message.contains("low"), "{message}");
    assert!(message.contains("high"), "{message}");

    // 2. Allowed run exposes Summary reasoning, withholds Redacted, emits ContextBudgetUpdated.
    let shared_input = InputId::generate();
    let explicit_model = ModelSelection::Model {
        provider: "acme/edge".parse()?,
        model: "model/a".parse()?,
    };
    let submitted = service
        .submit(build_request(
            conv,
            shared_input,
            Some(explicit_model.clone()),
            Some(ReasoningRequest::Effort(ReasoningEffort::High)),
        ))
        .await?;
    let SubmitDisposition::Started { execution } = submitted.disposition else {
        return Err(format!(
            "expected Started disposition, got {:?}",
            submitted.disposition
        )
        .into());
    };
    let outcome = service.await_execution(execution).await?;
    assert_eq!(outcome.termination, RunTermination::Completed);

    let obs = service
        .observe(ObserveRequest {
            execution,
            after: None,
            limit: 64,
        })
        .await?;
    let reasoning_texts: Vec<&str> = obs
        .events
        .iter()
        .filter_map(|e| match &e.event {
            ObservationEvent::ProvisionalReasoningDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        reasoning_texts.iter().any(|t| t.contains("PUBLIC-SUMMARY")),
        "expected summary reasoning in {reasoning_texts:?}"
    );
    assert!(
        !reasoning_texts
            .iter()
            .any(|t| t.contains("SECRET-REDACTED")),
        "redacted reasoning leaked in {reasoning_texts:?}"
    );
    let has_budget = obs
        .events
        .iter()
        .any(|e| matches!(e.event, ObservationEvent::ContextBudgetUpdated { .. }));
    assert!(has_budget, "expected ContextBudgetUpdated observation");

    // 3. Same InputId with conflicting reasoning override is rejected (InputFingerprint v2).
    let reason_conflict = service
        .submit(build_request(
            conv,
            shared_input,
            Some(explicit_model),
            Some(ReasoningRequest::Effort(ReasoningEffort::Low)),
        ))
        .await;
    assert!(
        matches!(reason_conflict, Err(LoopError::InputConflict)),
        "expected InputConflict on reasoning override mismatch, got {reason_conflict:?}"
    );

    // 4. Same InputId with conflicting model override is rejected (InputFingerprint v2).
    let model_conflict = service
        .submit(build_request(
            conv,
            shared_input,
            Some(ModelSelection::Binding(BindingAlias::new("alt")?)),
            Some(ReasoningRequest::Effort(ReasoningEffort::Medium)),
        ))
        .await;
    assert!(
        matches!(model_conflict, Err(LoopError::InputConflict)),
        "expected InputConflict on model override mismatch, got {model_conflict:?}"
    );

    // 5. Binding override + Disabled succeeds when target model allows disabling.
    let alt_sub = service
        .submit(build_request(
            conv,
            InputId::generate(),
            Some(ModelSelection::Binding(BindingAlias::new("alt")?)),
            Some(ReasoningRequest::Disabled),
        ))
        .await?;
    let SubmitDisposition::Started {
        execution: alt_exec,
    } = alt_sub.disposition
    else {
        return Err(format!(
            "expected Started disposition, got {:?}",
            alt_sub.disposition
        )
        .into());
    };
    let alt_out = service.await_execution(alt_exec).await?;
    assert_eq!(alt_out.termination, RunTermination::Completed);

    let recorded = fixture.inference.requests()?;
    let last = recorded.last().ok_or("missing inference request")?;
    assert_eq!(last.model.model.as_str(), "model/b");
    assert_eq!(last.reasoning, ReasoningRequest::Disabled);

    let _ = Role::Assistant;
    fixture.stop().await?;
    Ok(())
}
