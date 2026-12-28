//! C.7 interactive steering, native multimodal preservation, pending removal,
//! deterministic interrupt ordering, and terminal-boundary linearization.
#![cfg(feature = "native")]

mod support;

use norte_core::{MediaKind, MediaPart, MediaSource, Message, MimeType, Part, Role, TextPart};
use north_agent_loop::{
    DeliveryPolicy, InputId, ObservationEvent, ObserveRequest, RemovePendingOutcome,
    RunTermination, SubmitDisposition, SubmitRequest, WakePolicy,
};
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, CreateConversation, ItemId, OperationId,
    PageLimit, ReadRequest, Wait,
};
use std::time::Duration;
use support::{R, agents, host, inference, models, tools};

fn req(
    conversation: ConversationId,
    message: Message,
    delivery: DeliveryPolicy,
    wake: WakePolicy,
) -> SubmitRequest {
    SubmitRequest {
        conversation,
        agent: None,
        model_override: None,
        reasoning_override: None,
        input: InputId::generate(),
        operation: OperationId::generate(),
        item: ItemId::generate(),
        message,
        delivery,
        wake,
    }
}

async fn start_fixture(
    gate_tool: bool,
    responses: Vec<inference::Response>,
) -> R<(host::Fixture, ConversationId)> {
    let mut registry = agents::Registry::new();
    let mut agent = agents::definition("primary")?;
    agent.tools.include = vec![north_tools::ToolSelector::Group {
        extension: north_extension_api::ExtensionId::new("example.tool-provider-a")?,
        group: north_tools::ToolGroupId::new("filesystem")?,
    }];
    registry.add(agent);
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    let fixture = host::Fixture::start(host::Options {
        agents: registry.with_default("primary")?,
        models: catalog.with_default("primary")?,
        tools: vec![tools::ProviderConfig {
            extension: "example.tool-provider-a".to_owned(),
            tool: "echo".to_owned(),
            group: "filesystem".to_owned(),
            fail: false,
            delay_ms: 0,
            cancel: false,
            gate: gate_tool,
        }],
        responses,
        scenario: "manual=true\n".to_owned(),
        ..host::Options::default()
    })
    .await?;
    let conversation = ConversationId::generate();
    fixture.read_store()?.create(
        CreateConversation {
            id: conversation,
            operation_id: OperationId::generate(),
            name: ConversationName::new("steering")?,
            messages: Vec::new(),
        },
        &Wait::new(Duration::from_secs(5)),
    )?;
    Ok((fixture, conversation))
}

#[tokio::test]
async fn multimodal_steer_during_tool_is_consumed_once_and_pending_removal_is_deterministic() -> R {
    let (fixture, conv) = start_fixture(
        true,
        vec![
            inference::Response::Calls(vec![inference::Call {
                name: "echo".to_owned(),
                arguments: serde_json::from_str(r#"{"text":"work"}"#)?,
            }]),
            inference::Response::Text("steered-reply".to_owned()),
        ],
    )
    .await?;
    let gate = support::gate::Gate::take(&fixture.root.extension_dir(
        &north_extension_api::ExtensionId::new("example.tool-provider-a")?,
    ))?;
    let service = fixture.take_service()?;

    let started = service
        .submit(req(
            conv,
            Message::user("start"),
            DeliveryPolicy::Submit,
            WakePolicy::WakeIfIdle,
        ))
        .await?;
    let SubmitDisposition::Started { execution } = started.disposition else {
        return Err("expected Started".into());
    };
    tokio::time::timeout(Duration::from_secs(5), gate.started.notified()).await?;

    let multimodal = Message::new(
        Role::User,
        vec![
            Part::Text(TextPart::new("also check image")),
            Part::Media(MediaPart::new(
                MediaKind::Image,
                MediaSource::Inline(vec![0x89, 0x50, 0x4e, 0x47]),
                MimeType::new("image/png")?,
            )),
        ],
    );
    let steer_req = req(
        conv,
        multimodal,
        DeliveryPolicy::Steer,
        WakePolicy::WakeIfIdle,
    );
    let steer_id = steer_req.input;
    assert_eq!(
        service.submit(steer_req).await?.disposition,
        SubmitDisposition::Steered { active: execution }
    );
    let drop_req = req(
        conv,
        Message::user("drop me"),
        DeliveryPolicy::Enqueue,
        WakePolicy::WakeIfIdle,
    );
    let drop_id = drop_req.input;
    assert!(matches!(
        service.submit(drop_req).await?.disposition,
        SubmitDisposition::Queued { active: Some(id) } if id == execution
    ));
    assert_eq!(
        service.remove_pending(conv, drop_id).await?,
        RemovePendingOutcome::Removed
    );
    assert_eq!(
        service.remove_pending(conv, drop_id).await?,
        RemovePendingOutcome::NotFound
    );
    gate.release()?;
    let outcome = service.await_execution(execution).await?;
    assert_eq!(outcome.termination, RunTermination::Completed);
    assert_eq!(outcome.inferences, 2);
    assert_eq!(
        service.remove_pending(conv, steer_id).await?,
        RemovePendingOutcome::AlreadyConsumed
    );
    assert_multimodal_steered(&fixture, service.as_ref(), execution, steer_id).await?;
    fixture.stop().await
}

async fn assert_multimodal_steered(
    fixture: &host::Fixture,
    service: &dyn north_agent_loop::AgentLoop,
    execution: north_agent_loop::LoopExecutionId,
    steer_id: InputId,
) -> R {
    let requests = fixture.inference.requests()?;
    let [_, second] = requests.as_slice() else {
        return Err("expected two inference requests".into());
    };
    let second_users: Vec<_> = second
        .messages
        .iter()
        .filter(|m| m.role == Role::User)
        .collect();
    let [_, steered] = second_users.as_slice() else {
        return Err("expected two user messages".into());
    };
    assert!(steered.parts.iter().any(|p| matches!(p, Part::Media(_))));
    let page = service
        .observe(ObserveRequest {
            execution,
            after: None,
            limit: 128,
        })
        .await?;
    assert!(page.events.iter().any(|r| matches!(
        r.event,
        ObservationEvent::PendingInputConsumed { input, .. } if input == steer_id
    )));
    Ok(())
}

#[tokio::test]
async fn interrupt_settles_active_execution_before_running_replacement() -> R {
    let (fixture, conv) = start_fixture(
        true,
        vec![
            inference::Response::Calls(vec![inference::Call {
                name: "echo".to_owned(),
                arguments: serde_json::from_str(r#"{"text":"old-work"}"#)?,
            }]),
            inference::Response::Text("replacement-answer".to_owned()),
        ],
    )
    .await?;
    let gate = support::gate::Gate::take(&fixture.root.extension_dir(
        &north_extension_api::ExtensionId::new("example.tool-provider-a")?,
    ))?;
    let service = fixture.take_service()?;

    let first = service
        .submit(req(
            conv,
            Message::user("first"),
            DeliveryPolicy::Submit,
            WakePolicy::WakeIfIdle,
        ))
        .await?;
    let SubmitDisposition::Started { execution: old_id } = first.disposition else {
        return Err("expected Started".into());
    };
    tokio::time::timeout(Duration::from_secs(5), gate.started.notified()).await?;

    let interrupt_receipt = service
        .submit(req(
            conv,
            Message::user("urgent redirect"),
            DeliveryPolicy::Interrupt,
            WakePolicy::WakeIfIdle,
        ))
        .await?;
    let SubmitDisposition::Interrupting {
        cancelling,
        replacement,
    } = interrupt_receipt.disposition
    else {
        return Err("expected Interrupting".into());
    };
    assert_eq!(cancelling, old_id);
    assert_ne!(replacement, old_id);

    tokio::time::timeout(Duration::from_secs(5), gate.cancelled.notified()).await?;
    gate.release()?;

    let old_outcome = service.await_execution(old_id).await?;
    assert_eq!(old_outcome.termination, RunTermination::Cancelled);
    let new_outcome = service.await_execution(replacement).await?;
    assert_eq!(new_outcome.termination, RunTermination::Completed);
    assert!(new_outcome.revision > old_outcome.revision);

    let store = fixture.read_store()?;
    let snap = store
        .head(conv, &Wait::new(Duration::from_secs(5)))?
        .ok_or("missing head")?;
    let entries = store
        .read(
            ReadRequest {
                snapshot: snap,
                after: None,
                limit: PageLimit::new(64)?,
            },
            &Wait::new(Duration::from_secs(5)),
        )?
        .entries;
    assert!(
        entries
            .iter()
            .any(|e| e.message.text() == "replacement-answer")
    );
    fixture.stop().await
}
