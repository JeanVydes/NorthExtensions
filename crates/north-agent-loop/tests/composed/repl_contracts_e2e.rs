//! End-to-end verification of `AgentWorkspace` policies, `north.agent-loop.catalog@0.1.0`,
//! and chunked PNG/PDF `ContentTransfer` blob resolution through the real composed daemon.
use super::production::{Outcome, invoke, returned};
use super::shell_client;
use super::support::{R, TOKEN};
use north_agent_loop::wire_contract::{
    CATALOG_NAME, CATALOG_VERSION, EXECUTE_NAME, EXECUTE_VERSION, WireCatalogRequest,
    WireCatalogResponse, WireInputPart, WireMediaKind, WireMediaSource, WireSessionPolicy,
};
use north_agents::AgentId;
use north_domain::{
    AdvertisedCapability, AgentWorkspaceScope, ArtifactId, AttachAccess, AttachRequest, Attachment,
    BoundedBytes, ClientId, Domain, ErrorCode, InvocationId, Negotiate, NorthDomain,
    NorthSessionTarget, Request, ResourceRef, Response, SessionTarget, StandardCapability,
    StandardErrorCode, TransferChunk, TransferRequest, artifact_resource_ref,
};
use raep_client::Client;
use raep_net::{Endpoint, NetworkCarrier};
use serde::Serialize;
use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::Path;

#[derive(Serialize)]
struct RunInput<'a> {
    action: &'static str,
    conversation: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    task: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parts: Option<Vec<WireInputPart>>,
}

#[derive(Serialize)]
struct CreateConv<'a> {
    name: &'a str,
}

#[derive(serde::Deserialize)]
struct CreatedConv {
    conversation: String,
}

async fn connect_with_transfer(
    address: SocketAddr,
) -> R<Client<NorthDomain, NetworkCarrier<NorthDomain>>> {
    let endpoint = Endpoint::new(&format!("http://{address}"), TOKEN)?;
    let offer = Negotiate {
        client: ClientId::generate(),
        domain: NorthDomain::identity()?,
        capabilities: vec![AdvertisedCapability::Known(
            StandardCapability::ContentTransfer,
        )],
    };
    Ok(Client::connect(endpoint.websocket::<NorthDomain>().await?, offer, 16).await?)
}

async fn attach_ok(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    target: SessionTarget,
) -> R<Attachment> {
    let response = shell_client::exchange(
        client,
        Request::Attach(AttachRequest {
            target,
            access: AttachAccess::AcquireController,
            invocation: InvocationId::generate(),
            after: None,
        }),
    )
    .await?;
    match response {
        Response::Attached(binding) => Ok(binding),
        other => Err(format!("expected attached session, got {other:?}").into()),
    }
}

async fn upload_blob(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    bytes: &[u8],
) -> R<ArtifactId> {
    let Response::Transferred(transfer_id) = shell_client::exchange(
        client,
        Request::Transfer(TransferRequest {
            attachment: binding.attachment.clone(),
            invocation: InvocationId::generate(),
            resource: ResourceRef::Session(binding.session.clone()),
            offset: 0,
            chunk: TransferChunk::Data(BoundedBytes::new(bytes.to_vec())?),
        }),
    )
    .await?
    else {
        return Err("expected transferred staging id".into());
    };
    let Response::Transferred(final_id) = shell_client::exchange(
        client,
        Request::Transfer(TransferRequest {
            attachment: binding.attachment.clone(),
            invocation: InvocationId::generate(),
            resource: artifact_resource_ref(transfer_id)?,
            offset: u64::try_from(bytes.len())?,
            chunk: TransferChunk::Finish,
        }),
    )
    .await?
    else {
        return Err("expected finalized blob id".into());
    };
    Ok(ArtifactId::from_resource_id(&final_id)?)
}

fn is_forbidden(response: &Response) -> bool {
    matches!(
        response,
        Response::Rejected(error)
            if error.code == ErrorCode::Standard(StandardErrorCode::Forbidden)
    )
}

fn raw_requests(dir: &Path) -> R<Vec<String>> {
    Ok(std::fs::read_to_string(dir.join("requests.jsonl"))?
        .lines()
        .map(ToOwned::to_owned)
        .collect())
}

#[allow(
    clippy::too_many_lines,
    reason = "sequential composed E2E covering workspace policies, catalog, and blob transfer"
)]
pub(super) async fn verify(address: SocketAddr, dir: &Path) -> R {
    let dev = AgentId::new("developer")?;
    let rev = AgentId::new("reviewer")?;
    let mut allowed = BTreeSet::new();
    allowed.insert(dev.clone());

    // 1. AgentWorkspace::AllowList allows listed agent, rejects unlisted with Forbidden.
    let mut allow_client = connect_with_transfer(address).await?;
    let allow_binding = attach_ok(
        &mut allow_client,
        SessionTarget::Create(NorthSessionTarget::AgentWorkspace(
            AgentWorkspaceScope::AllowList(allowed),
        )),
    )
    .await?;
    let conv: CreatedConv = returned(
        &mut allow_client,
        &allow_binding,
        "north.conversations.create",
        "0.2.0",
        CreateConv {
            name: "workspace-e2e",
        },
    )
    .await?;
    let conv_id = conv.conversation;

    let cat_allow: WireCatalogResponse = returned(
        &mut allow_client,
        &allow_binding,
        CATALOG_NAME,
        CATALOG_VERSION,
        WireCatalogRequest {},
    )
    .await?;
    assert_eq!(cat_allow.default_agent.as_deref(), Some("developer"));
    assert_eq!(
        cat_allow.session_policy,
        WireSessionPolicy::WorkspaceAllowList {
            agents: ["developer".to_owned()].into_iter().collect(),
        }
    );
    let primary = cat_allow
        .bindings
        .iter()
        .find(|b| b.alias == "primary")
        .ok_or("missing primary binding in catalog")?;
    assert_eq!(primary.provider, "local-ci");
    assert_eq!(primary.model, "fixture-chat");
    let cat_json = serde_json::to_string(&cat_allow)?;
    assert!(!cat_json.contains(TOKEN));
    assert!(!cat_json.contains("OPENAI_API_KEY"));

    let ok_dev: Outcome = returned(
        &mut allow_client,
        &allow_binding,
        EXECUTE_NAME,
        EXECUTE_VERSION,
        RunInput {
            action: "run",
            conversation: &conv_id,
            agent: Some("developer"),
            task: Some("ws-allow-dev"),
            parts: None,
        },
    )
    .await?;
    assert_eq!(ok_dev.termination, "completed");

    let denied_rev = invoke(
        &mut allow_client,
        &allow_binding,
        EXECUTE_NAME,
        EXECUTE_VERSION,
        RunInput {
            action: "run",
            conversation: &conv_id,
            agent: Some("reviewer"),
            task: Some("ws-deny-rev"),
            parts: None,
        },
    )
    .await?;
    assert!(
        is_forbidden(&denied_rev),
        "expected Forbidden for unlisted agent, got {denied_rev:?}"
    );
    allow_client.shutdown().await?;

    // 2. AgentWorkspace::AllAuthorized allows switching between developer and reviewer.
    let mut ws_client = connect_with_transfer(address).await?;
    let ws_binding = attach_ok(
        &mut ws_client,
        SessionTarget::Create(NorthSessionTarget::AgentWorkspace(
            AgentWorkspaceScope::AllAuthorized,
        )),
    )
    .await?;
    let cat_ws: WireCatalogResponse = returned(
        &mut ws_client,
        &ws_binding,
        CATALOG_NAME,
        CATALOG_VERSION,
        WireCatalogRequest {},
    )
    .await?;
    assert_eq!(
        cat_ws.session_policy,
        WireSessionPolicy::WorkspaceAllAuthorized
    );

    let before_dev = raw_requests(dir)?.len();
    let dev_out: Outcome = returned(
        &mut ws_client,
        &ws_binding,
        EXECUTE_NAME,
        EXECUTE_VERSION,
        RunInput {
            action: "run",
            conversation: &conv_id,
            agent: Some("developer"),
            task: Some("ws-all-dev"),
            parts: None,
        },
    )
    .await?;
    assert_eq!(dev_out.termination, "completed");
    assert!(
        raw_requests(dir)?
            .get(before_dev)
            .is_some_and(|line| line.contains("DEVELOPER_SENTINEL"))
    );

    let before_reviewer = raw_requests(dir)?.len();
    let rev_out: Outcome = returned(
        &mut ws_client,
        &ws_binding,
        EXECUTE_NAME,
        EXECUTE_VERSION,
        RunInput {
            action: "run",
            conversation: &conv_id,
            agent: Some("reviewer"),
            task: Some("ws-all-rev"),
            parts: None,
        },
    )
    .await?;
    assert_eq!(rev_out.termination, "completed");
    assert!(
        raw_requests(dir)?
            .get(before_reviewer)
            .is_some_and(|line| line.contains("REVIEWER_SENTINEL"))
    );

    // 3. Upload PNG + PDF via ContentTransfer and submit WireMediaSource::Blob through AgentLoop.
    let png: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R',
    ];
    let pdf: &[u8] = b"%PDF-1.4\n1 0 obj<<>>endobj\n%%EOF\n";
    let png_id = upload_blob(&mut ws_client, &ws_binding, png).await?;
    let pdf_id = upload_blob(&mut ws_client, &ws_binding, pdf).await?;

    let mm_out: Outcome = returned(
        &mut ws_client,
        &ws_binding,
        EXECUTE_NAME,
        EXECUTE_VERSION,
        RunInput {
            action: "run",
            conversation: &conv_id,
            agent: Some(dev.as_str()),
            task: None,
            parts: Some(vec![
                WireInputPart::Text {
                    text: "describe-attachments".to_owned(),
                },
                WireInputPart::Media {
                    kind: WireMediaKind::Image,
                    mime: "image/png".to_owned(),
                    source: WireMediaSource::Blob {
                        id: png_id.blob_id().to_hex(),
                    },
                },
                WireInputPart::Media {
                    kind: WireMediaKind::Document,
                    mime: "application/pdf".to_owned(),
                    source: WireMediaSource::Blob {
                        id: pdf_id.blob_id().to_hex(),
                    },
                },
            ]),
        },
    )
    .await?;
    assert_eq!(mm_out.termination, "completed");
    let _ = rev;
    ws_client.shutdown().await?;
    Ok(())
}
