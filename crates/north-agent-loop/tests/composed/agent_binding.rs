//! End-to-end session agent-binding checks across Client -> RAEP -> daemon ->
//! Memory -> `SessionBinding` -> Agent Loop -> Inference.
use super::production::{
    Outcome, connect, connect_with_token, invoke, invoke_with, returned, returned_with,
};
use super::shell_client;
use super::support::R;
use north_agents::AgentId;
use north_domain::{
    AttachAccess, AttachRequest, Attachment, ErrorCode, InvocationId, NorthDomain,
    NorthSessionTarget, Request, Response, SessionId, SessionTarget, StandardErrorCode,
};
use raep_client::Client;
use raep_net::NetworkCarrier;
use serde::Serialize;
use std::net::SocketAddr;
use std::path::Path;

#[derive(Serialize)]
struct AgentRunInput<'a> {
    action: &'static str,
    conversation: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent: Option<&'a str>,
    task: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_id: Option<&'a str>,
}

#[derive(Serialize)]
struct CreateConv<'a> {
    name: &'a str,
}

#[derive(serde::Deserialize)]
struct CreatedConv {
    conversation: String,
}

#[derive(serde::Deserialize)]
struct ReplayOutcome {
    execution: String,
    termination: String,
}

async fn attach_raw(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    target: SessionTarget,
) -> R<Response> {
    shell_client::exchange(
        client,
        Request::Attach(AttachRequest {
            target,
            access: AttachAccess::AcquireController,
            invocation: InvocationId::generate(),
            after: None,
        }),
    )
    .await
}

async fn attach_ok(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    target: SessionTarget,
) -> R<Attachment> {
    match attach_raw(client, target).await? {
        Response::Attached(binding) => Ok(binding),
        other => Err(format!("expected attached session, got {other:?}").into()),
    }
}

fn raw_requests(dir: &Path) -> R<Vec<String>> {
    Ok(std::fs::read_to_string(dir.join("requests.jsonl"))?
        .lines()
        .map(ToOwned::to_owned)
        .collect())
}

fn is_forbidden(response: &Response) -> bool {
    matches!(
        response,
        Response::Rejected(error)
            if error.code == ErrorCode::Standard(StandardErrorCode::Forbidden)
    )
}

#[allow(
    clippy::too_many_lines,
    reason = "sequential 10-case agent-binding verification sharing one composed daemon"
)]
pub(super) async fn verify(address: SocketAddr, dir: &Path) -> R {
    // Unauthorized: invalid bearer token rejected at transport boundary.
    assert!(
        connect_with_token(address, "invalid-agent-binding-token")
            .await
            .is_err()
    );

    let mut dev_client = connect(address).await?;
    let dev_id = AgentId::new("developer")?;
    let rev_id = AgentId::new("reviewer")?;
    let missing_id = AgentId::new("does-not-exist")?;

    // Nonexistent agent cannot be attached as a session binding.
    let bad_attach = attach_raw(
        &mut dev_client,
        SessionTarget::Create(NorthSessionTarget::Agent(missing_id)),
    )
    .await?;
    assert!(
        matches!(bad_attach, Response::Rejected(_)),
        "expected nonexistent agent attach rejection, got {bad_attach:?}"
    );

    let dev_binding = attach_ok(
        &mut dev_client,
        SessionTarget::Create(NorthSessionTarget::Agent(dev_id)),
    )
    .await?;
    let conv: CreatedConv = returned(
        &mut dev_client,
        &dev_binding,
        "north.conversations.create",
        "0.1.0",
        CreateConv {
            name: "agent-binding",
        },
    )
    .await?;
    let conv_id = conv.conversation;

    // 1. Correct explicit agent executes with developer instructions.
    let before = raw_requests(dir)?.len();
    let replay_inv = InvocationId::generate();
    let replay_input = north_agent_loop::InputId::generate().to_string();
    let correct: ReplayOutcome = returned_with(
        &mut dev_client,
        &dev_binding,
        "north.agent-loop.execute",
        "0.2.0",
        replay_inv.clone(),
        AgentRunInput {
            action: "run",
            conversation: &conv_id,
            agent: Some("developer"),
            task: "binding-correct",
            input_id: Some(&replay_input),
        },
    )
    .await?;
    assert_eq!(correct.termination, "completed");
    let after_correct = raw_requests(dir)?;
    assert_eq!(after_correct.len(), before.saturating_add(1));
    assert!(
        after_correct
            .last()
            .is_some_and(|line| line.contains("DEVELOPER_SENTINEL"))
    );

    // 2. Replayed InvocationId returns the exact original outcome without executing twice.
    let replayed: ReplayOutcome = returned_with(
        &mut dev_client,
        &dev_binding,
        "north.agent-loop.execute",
        "0.2.0",
        replay_inv.clone(),
        AgentRunInput {
            action: "run",
            conversation: &conv_id,
            agent: Some("developer"),
            task: "binding-correct",
            input_id: Some(&replay_input),
        },
    )
    .await?;
    assert_eq!(raw_requests(dir)?.len(), before.saturating_add(1));
    assert_eq!(replayed.execution, correct.execution);
    assert_eq!(replayed.termination, "completed");

    // 3. Conflicting invocation reusing InvocationId with different payload is rejected.
    let conflict = invoke_with(
        &mut dev_client,
        &dev_binding,
        "north.agent-loop.execute",
        "0.2.0",
        replay_inv,
        AgentRunInput {
            action: "run",
            conversation: &conv_id,
            agent: Some("reviewer"),
            task: "binding-conflict",
            input_id: Some(&replay_input),
        },
    )
    .await?;
    assert!(
        matches!(conflict, Response::Rejected(_)),
        "expected conflict rejection, got {conflict:?}"
    );
    assert_eq!(raw_requests(dir)?.len(), before.saturating_add(1));

    // 3b. Conflicting InputId with fresh InvocationId is rejected without executing.
    let input_conflict = invoke(
        &mut dev_client,
        &dev_binding,
        "north.agent-loop.execute",
        "0.2.0",
        AgentRunInput {
            action: "run",
            conversation: &conv_id,
            agent: Some("developer"),
            task: "binding-other-task",
            input_id: Some(&replay_input),
        },
    )
    .await?;
    assert!(
        !matches!(
            input_conflict,
            Response::Invoked(north_domain::InvocationOutcome::Returned(_))
        ),
        "conflicting InputId must be rejected: {input_conflict:?}"
    );
    assert_eq!(raw_requests(dir)?.len(), before.saturating_add(1));

    // 4. Mismatched explicit agent rejected (fail closed).
    let mismatch = invoke(
        &mut dev_client,
        &dev_binding,
        "north.agent-loop.execute",
        "0.2.0",
        AgentRunInput {
            action: "run",
            conversation: &conv_id,
            agent: Some("reviewer"),
            task: "binding-mismatch",
            input_id: None,
        },
    )
    .await?;
    assert!(
        is_forbidden(&mismatch),
        "expected Forbidden mismatch, got {mismatch:?}"
    );

    // 5. Nonexistent explicit agent rejected (fail closed).
    let nonexistent = invoke(
        &mut dev_client,
        &dev_binding,
        "north.agent-loop.execute",
        "0.2.0",
        AgentRunInput {
            action: "run",
            conversation: &conv_id,
            agent: Some("does-not-exist"),
            task: "binding-nonexistent",
            input_id: None,
        },
    )
    .await?;
    assert!(
        is_forbidden(&nonexistent),
        "expected Forbidden nonexistent, got {nonexistent:?}"
    );

    // 6. Omitted agent pins to session-bound developer.
    let before_omit = raw_requests(dir)?.len();
    let omitted: Outcome = returned(
        &mut dev_client,
        &dev_binding,
        "north.agent-loop.execute",
        "0.2.0",
        AgentRunInput {
            action: "run",
            conversation: &conv_id,
            agent: None,
            task: "binding-omitted",
            input_id: None,
        },
    )
    .await?;
    assert_eq!(omitted.termination, "completed");
    let after_omit = raw_requests(dir)?;
    assert_eq!(after_omit.len(), before_omit.saturating_add(1));
    assert!(
        after_omit
            .last()
            .is_some_and(|line| line.contains("DEVELOPER_SENTINEL"))
    );
    dev_client.shutdown().await?;

    // 7. Missing binding (Service session) rejects agent-loop execution.
    let mut svc_client = connect(address).await?;
    let svc_binding = attach_ok(
        &mut svc_client,
        SessionTarget::Create(NorthSessionTarget::Service),
    )
    .await?;
    let missing_binding = invoke(
        &mut svc_client,
        &svc_binding,
        "north.agent-loop.execute",
        "0.2.0",
        AgentRunInput {
            action: "run",
            conversation: &conv_id,
            agent: Some("developer"),
            task: "binding-missing",
            input_id: None,
        },
    )
    .await?;
    assert!(
        is_forbidden(&missing_binding),
        "expected Forbidden on Service session, got {missing_binding:?}"
    );
    svc_client.shutdown().await?;

    // 8. Different default: reviewer session with omitted agent runs reviewer, NOT developer.
    let mut rev_client = connect(address).await?;
    let rev_binding = attach_ok(
        &mut rev_client,
        SessionTarget::Create(NorthSessionTarget::Agent(rev_id)),
    )
    .await?;
    let rev_session: SessionId = rev_binding.session.clone();
    let before_rev = raw_requests(dir)?.len();
    let rev_out: Outcome = returned(
        &mut rev_client,
        &rev_binding,
        "north.agent-loop.execute",
        "0.2.0",
        AgentRunInput {
            action: "run",
            conversation: &conv_id,
            agent: None,
            task: "binding-reviewer-default",
            input_id: None,
        },
    )
    .await?;
    assert_eq!(rev_out.termination, "completed");
    let after_rev = raw_requests(dir)?;
    assert_eq!(after_rev.len(), before_rev.saturating_add(1));
    let last_rev = after_rev.last().ok_or("missing reviewer request")?;
    assert!(last_rev.contains("REVIEWER_SENTINEL"));
    assert!(!last_rev.contains("DEVELOPER_SENTINEL"));
    rev_client.shutdown().await?;

    // 9. Preserved after reconnect: fresh client reattaches to reviewer session;
    // developer remains rejected and omitted still executes reviewer.
    let mut recon_client = connect(address).await?;
    let recon_binding = attach_ok(&mut recon_client, SessionTarget::Existing(rev_session)).await?;
    let recon_mismatch = invoke(
        &mut recon_client,
        &recon_binding,
        "north.agent-loop.execute",
        "0.2.0",
        AgentRunInput {
            action: "run",
            conversation: &conv_id,
            agent: Some("developer"),
            task: "binding-recon-mismatch",
            input_id: None,
        },
    )
    .await?;
    assert!(
        is_forbidden(&recon_mismatch),
        "expected Forbidden after reconnect, got {recon_mismatch:?}"
    );
    let before_recon = raw_requests(dir)?.len();
    let recon_out: Outcome = returned(
        &mut recon_client,
        &recon_binding,
        "north.agent-loop.execute",
        "0.2.0",
        AgentRunInput {
            action: "run",
            conversation: &conv_id,
            agent: None,
            task: "binding-recon-ok",
            input_id: None,
        },
    )
    .await?;
    assert_eq!(recon_out.termination, "completed");
    let after_recon = raw_requests(dir)?;
    assert_eq!(after_recon.len(), before_recon.saturating_add(1));
    let last_recon = after_recon.last().ok_or("missing reconnect request")?;
    assert!(last_recon.contains("REVIEWER_SENTINEL"));
    assert!(!last_recon.contains("DEVELOPER_SENTINEL"));
    recon_client.shutdown().await?;
    Ok(())
}
