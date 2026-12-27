//! RAEP client for the composed loop witnesses (W01-W12).
use super::loop_client_dto::{
    ActiveDto, ActiveInput, ExecInput, Invocation, MultimodalInput, ObservationPageDto,
    ObserveInput, Outcome, ReceiptDto, RemoveInput, StatusDto, TaskInput,
};
use super::support::{R, TOKEN};
use north_domain::{
    AttachAccess, AttachRequest, Attachment, ClientId, ContractVersion, DiscoverRequest, Envelope,
    ExtensionName, Frame, FrameId, InvocationId, InvocationOutcome, InvokeRequest, Negotiate,
    OperationContractId, Request, ResourceRef, Response, SessionTarget,
};
use north_domain::{Domain, NorthDomain, NorthSessionTarget};
use raep_client::Client;
use raep_net::{Endpoint, NetworkCarrier};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

pub(super) use super::loop_client_dto::{MediaSourceInput, PartInput};

pub(super) async fn connect(
    address: SocketAddr,
) -> R<Client<NorthDomain, NetworkCarrier<NorthDomain>>> {
    connect_with_token(address, TOKEN).await
}

pub(super) async fn connect_with_token(
    address: SocketAddr,
    token: &str,
) -> R<Client<NorthDomain, NetworkCarrier<NorthDomain>>> {
    let endpoint = Endpoint::new(&format!("http://{address}"), token)?;
    let offer = Negotiate {
        client: ClientId::generate(),
        domain: NorthDomain::identity()?,
        capabilities: vec![],
    };
    Ok(Client::connect(endpoint.websocket::<NorthDomain>().await?, offer, 16).await?)
}

pub(super) async fn exchange(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    request: Request,
) -> R<Response> {
    let id = client
        .send(Envelope::new(FrameId::generate(), 0, (), request))
        .await?;
    let Frame::Response(reply) = client.receive().await?.ok_or("missing reply")?.frame else {
        return Err("unexpected event".into());
    };
    assert_eq!(id, reply.header.metadata.request);
    Ok(reply.message)
}

pub(super) async fn attach(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
) -> R<Attachment> {
    let Response::Discovery(catalog) =
        exchange(client, Request::Discover(DiscoverRequest {})).await?
    else {
        return Err("missing discovery".into());
    };
    assert!(
        catalog
            .operations
            .iter()
            .any(|op| op.id.name.as_str() == "north.agent-loop.execute")
    );
    let agent = catalog.agents.first().ok_or("missing session agent")?;
    let response = exchange(
        client,
        Request::Attach(AttachRequest {
            target: SessionTarget::Create(NorthSessionTarget::Agent(agent.agent.id.clone())),
            access: AttachAccess::AcquireController,
            invocation: InvocationId::generate(),
            after: None,
        }),
    )
    .await?;
    match response {
        Response::Attached(binding) => Ok(binding),
        other => Err(format!("attachment rejected: {other:?}").into()),
    }
}

/// Reattach to the same session after the previous transport disconnected.
pub(super) async fn reattach(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    session: &north_domain::SessionId,
) -> R<Attachment> {
    let response = exchange(
        client,
        Request::Attach(AttachRequest {
            target: SessionTarget::Existing(session.clone()),
            access: AttachAccess::AcquireController,
            invocation: InvocationId::generate(),
            after: None,
        }),
    )
    .await?;
    match response {
        Response::Attached(binding) => Ok(binding),
        other => Err(format!("reattachment rejected: {other:?}").into()),
    }
}

#[derive(Deserialize)]
struct ActionOnly<'a> {
    action: &'a str,
}

#[derive(Deserialize)]
struct Peek<'a> {
    #[serde(borrow)]
    input: ActionOnly<'a>,
}

pub(super) async fn call_raw<I: Serialize, O: for<'de> Deserialize<'de>>(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    invocation_id: InvocationId,
    input: I,
) -> R<O> {
    let invocation = Invocation {
        attachment: &binding.attachment,
        id: invocation_id,
        contract: OperationContractId {
            name: ExtensionName::new("north.agent-loop.execute")?,
            version: ContractVersion::new("0.2.0")?,
        },
        resource: ResourceRef::Session(binding.session.clone()),
        input,
    };
    let payload = serde_json::to_vec(&invocation)?;
    let action = serde_json::from_slice::<Peek<'_>>(&payload)
        .map_or("unknown", |peek| peek.input.action)
        .to_owned();
    let request: InvokeRequest = serde_json::from_slice(&payload)?;
    match exchange(client, Request::Invoke(request)).await? {
        Response::Invoked(InvocationOutcome::Returned(value)) => Ok(O::deserialize(value)?),
        other => Err(format!("invocation failed ({action}): {other:?}").into()),
    }
}

pub(super) async fn invoke(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    conversation: &str,
    task: &str,
) -> R<Outcome> {
    let input = TaskInput {
        action: "run",
        conversation,
        task,
        delivery: None,
        wake: None,
        input_id: None,
    };
    call_raw(client, binding, InvocationId::generate(), input).await
}

pub(super) async fn submit(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    conversation: &str,
    task: &str,
    delivery: Option<&'static str>,
    wake: Option<&'static str>,
    input_id: Option<&str>,
) -> R<ReceiptDto> {
    let input = TaskInput {
        action: "submit",
        conversation,
        task,
        delivery,
        wake,
        input_id,
    };
    call_raw(client, binding, InvocationId::generate(), input).await
}

pub(super) async fn run_multimodal(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    conversation: &str,
    parts: &[PartInput<'_>],
) -> R<Outcome> {
    let input = MultimodalInput {
        action: "run",
        conversation,
        parts,
    };
    call_raw(client, binding, InvocationId::generate(), input).await
}

pub(super) async fn cancel_exec(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    execution: &str,
) -> R<StatusDto> {
    let input = ExecInput {
        action: "cancel",
        execution,
    };
    call_raw(client, binding, InvocationId::generate(), input).await
}

pub(super) async fn remove_pending(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    conversation: &str,
    input_id: &str,
) -> R<StatusDto> {
    let input = RemoveInput {
        action: "remove-pending",
        conversation,
        input_id,
    };
    call_raw(client, binding, InvocationId::generate(), input).await
}

pub(super) async fn await_exec(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    execution: &str,
) -> R<Outcome> {
    let input = ExecInput {
        action: "await",
        execution,
    };
    call_raw(client, binding, InvocationId::generate(), input).await
}

pub(super) async fn observe(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    execution: &str,
) -> R<ObservationPageDto> {
    let input = ObserveInput {
        action: "observe",
        execution,
        limit: 64,
    };
    call_raw(client, binding, InvocationId::generate(), input).await
}

pub(super) async fn active(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    conversation: &str,
) -> R<ActiveDto> {
    let input = ActiveInput {
        action: "active",
        conversation,
    };
    call_raw(client, binding, InvocationId::generate(), input).await
}

pub(super) async fn wait_streaming(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    execution: &str,
) -> R {
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(10))
        .ok_or("deadline")?;
    loop {
        let page = observe(client, binding, execution).await?;
        if page
            .events
            .iter()
            .any(|e| e.event == "provisional-text-delta")
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("execution {execution} never started streaming").into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}
