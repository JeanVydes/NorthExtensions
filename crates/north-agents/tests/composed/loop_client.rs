//! RAEP client for the composed loop witness.
use super::support::{R, TOKEN};
use raep_client::Client;
use raep_net::{Endpoint, NetworkCarrier};
use raep_types::{
    AttachAccess, AttachRequest, Attachment, ClientId, ContractVersion, DiscoverRequest, Envelope,
    ExtensionName, Frame, FrameId, InvocationId, InvocationOutcome, InvokeRequest, Negotiate,
    OperationContractId, Request, ResourceRef, Response, SessionTarget,
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

pub(super) async fn connect(address: SocketAddr) -> R<Client<NetworkCarrier>> {
    let endpoint = Endpoint::new(&format!("http://{address}"), TOKEN)?;
    let offer = Negotiate {
        client: ClientId::generate(),
        capabilities: vec![],
    };
    Ok(Client::connect(endpoint.websocket().await?, offer, 16).await?)
}

async fn exchange(client: &mut Client<NetworkCarrier>, request: Request) -> R<Response> {
    let id = client
        .send(Envelope::new(FrameId::generate(), 0, (), request))
        .await?;
    let Frame::Response(reply) = client.receive().await?.ok_or("missing reply")?.frame else {
        return Err("unexpected event".into());
    };
    assert_eq!(id, reply.header.metadata.request);
    Ok(reply.message)
}

pub(super) async fn attach(client: &mut Client<NetworkCarrier>) -> R<Attachment> {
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
            target: SessionTarget::Create(agent.id.clone()),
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

#[derive(Serialize)]
struct Input<'a> {
    conversation: &'a str,
    task: &'a str,
}

#[derive(Serialize)]
struct Invocation<'a> {
    attachment: &'a raep_types::AttachmentId,
    #[serde(rename = "invocation")]
    id: InvocationId,
    contract: OperationContractId,
    resource: ResourceRef,
    input: Input<'a>,
}

#[derive(Deserialize)]
pub(super) struct Outcome {
    pub(super) termination: String,
    pub(super) inferences: u32,
    pub(super) tool_calls: u32,
}

pub(super) async fn invoke(
    client: &mut Client<NetworkCarrier>,
    binding: &Attachment,
    conversation: &str,
    task: &str,
) -> R<Outcome> {
    let invocation = Invocation {
        attachment: &binding.attachment,
        id: InvocationId::generate(),
        contract: OperationContractId {
            name: ExtensionName::new("north.agent-loop.execute")?,
            version: ContractVersion::new("0.1.0")?,
        },
        resource: ResourceRef::Session(binding.session.clone()),
        input: Input { conversation, task },
    };
    let request: InvokeRequest = serde_json::from_slice(&serde_json::to_vec(&invocation)?)?;
    match exchange(client, Request::Invoke(request)).await? {
        Response::Invoked(InvocationOutcome::Returned(value)) => Ok(Outcome::deserialize(value)?),
        other => Err(format!("invocation failed: {other:?}").into()),
    }
}
