//! Minimal RAEP WebSocket client for composed `north-compaction` witnesses.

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

#[derive(Serialize)]
struct OpEnvelope<'a, I> {
    attachment: &'a north_domain::AttachmentId,
    invocation: InvocationId,
    contract: OperationContractId,
    resource: ResourceRef,
    input: I,
}

#[derive(Serialize)]
struct RunTask<'a> {
    action: &'static str,
    conversation: &'a str,
    task: &'a str,
}

#[derive(Serialize)]
struct ObserveInput<'a> {
    action: &'static str,
    execution: &'a str,
    limit: usize,
}

#[derive(Serialize)]
struct CompactInput<'a> {
    conversation: &'a str,
}

#[derive(Serialize)]
struct EmptyInput {}

#[derive(Deserialize, Debug)]
pub(super) struct WireUsageDto {
    pub(super) input_tokens: Option<u64>,
    pub(super) output_tokens: Option<u64>,
}

#[derive(Deserialize, Debug)]
pub(super) struct OutcomeDto {
    pub(super) execution: String,
    pub(super) termination: String,
    #[serde(default)]
    pub(super) compaction_usage: Option<WireUsageDto>,
}

#[derive(Deserialize, Debug)]
pub(super) struct EventDto {
    pub(super) event: String,
}

#[derive(Deserialize, Debug)]
pub(super) struct ObservationDto {
    pub(super) events: Vec<EventDto>,
}

#[derive(Deserialize, Debug)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum CompactOutputDto {
    Applied {
        from_segment: String,
        to_segment: String,
        covered_prefix_len: usize,
    },
    Prepared {
        #[allow(dead_code, reason = "deserialized from wire enum")]
        successor: String,
    },
}

pub(super) async fn connect(
    address: SocketAddr,
) -> R<Client<NorthDomain, NetworkCarrier<NorthDomain>>> {
    let endpoint = Endpoint::new(&format!("http://{address}"), TOKEN)?;
    let offer = Negotiate {
        client: ClientId::generate(),
        domain: NorthDomain::identity()?,
        capabilities: vec![],
    };
    Ok(Client::connect(endpoint.websocket::<NorthDomain>().await?, offer, 16).await?)
}

async fn exchange(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    request: Request,
) -> R<Response> {
    let id = client
        .send(Envelope::new(FrameId::generate(), 0, (), request))
        .await?;
    let Frame::Response(reply) = client.receive().await?.ok_or("missing reply")?.frame else {
        return Err("unexpected frame".into());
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
    for name in [
        "north.agent-loop.execute",
        "north.compaction.compact",
        "north.compaction.status",
    ] {
        assert!(
            catalog
                .operations
                .iter()
                .any(|op| op.id.name.as_str() == name),
            "missing discovered operation {name}"
        );
    }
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
        other => Err(format!("attach rejected: {other:?}").into()),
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

async fn invoke_op<I: Serialize>(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    name: &str,
    version: &str,
    input: I,
) -> R<Response> {
    let invocation = OpEnvelope {
        attachment: &binding.attachment,
        invocation: InvocationId::generate(),
        contract: OperationContractId {
            name: ExtensionName::new(name)?,
            version: ContractVersion::new(version)?,
        },
        resource: ResourceRef::Session(binding.session.clone()),
        input,
    };
    let request: InvokeRequest = serde_json::from_slice(&serde_json::to_vec(&invocation)?)?;
    exchange(client, Request::Invoke(request)).await
}

pub(super) async fn run_turn(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    conversation: &str,
    task: &str,
) -> R<OutcomeDto> {
    match invoke_op(
        client,
        binding,
        "north.agent-loop.execute",
        "0.2.0",
        RunTask {
            action: "run",
            conversation,
            task,
        },
    )
    .await?
    {
        Response::Invoked(InvocationOutcome::Returned(value)) => {
            Ok(OutcomeDto::deserialize(value)?)
        }
        other => Err(format!("run failed: {other:?}").into()),
    }
}

pub(super) async fn observe(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    execution: &str,
) -> R<ObservationDto> {
    match invoke_op(
        client,
        binding,
        "north.agent-loop.execute",
        "0.2.0",
        ObserveInput {
            action: "observe",
            execution,
            limit: 64,
        },
    )
    .await?
    {
        Response::Invoked(InvocationOutcome::Returned(value)) => {
            Ok(ObservationDto::deserialize(value)?)
        }
        other => Err(format!("observe failed: {other:?}").into()),
    }
}

pub(super) async fn compact_raw(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    conversation: &str,
) -> R<Response> {
    invoke_op(
        client,
        binding,
        "north.compaction.compact",
        "0.1.0",
        CompactInput { conversation },
    )
    .await
}

pub(super) async fn status_raw(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
) -> R<Response> {
    invoke_op(
        client,
        binding,
        "north.compaction.status",
        "0.1.0",
        EmptyInput {},
    )
    .await
}

pub(super) fn parse_compact(response: Response) -> R<CompactOutputDto> {
    match response {
        Response::Invoked(InvocationOutcome::Returned(value)) => {
            Ok(CompactOutputDto::deserialize(value)?)
        }
        other => Err(format!("compact failed: {other:?}").into()),
    }
}
