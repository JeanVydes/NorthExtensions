//! Product shell operation through the composed daemon and RAEP transport.
use super::loop_client::{attach, connect, exchange};
use super::loop_client_dto::Invocation;
use super::support::R;
use raep_client::Client;
use raep_net::NetworkCarrier;
use raep_types::{
    Attachment, ContractVersion, ExtensionName, InvocationId, InvocationOutcome, InvokeRequest,
    OperationContractId, Request, ResourceRef, Response,
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

#[derive(Serialize)]
struct List {
    action: &'static str,
    limit: usize,
}

#[derive(Serialize)]
struct CancelMissing {
    action: &'static str,
    job_id: uuid::Uuid,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ShellResult {
    List { jobs: Vec<serde::de::IgnoredAny> },
}

async fn cancel_retained(
    client: &mut Client<NetworkCarrier>,
    binding: &Attachment,
    invocation: InvocationId,
    job_id: uuid::Uuid,
) -> R<raep_types::ErrorCode> {
    let wire = Invocation {
        attachment: &binding.attachment,
        id: invocation,
        contract: OperationContractId {
            name: ExtensionName::new("north.shell.jobs")?,
            version: ContractVersion::new("0.1.0")?,
        },
        resource: ResourceRef::Session(binding.session.clone()),
        input: CancelMissing {
            action: "cancel",
            job_id,
        },
    };
    let request: InvokeRequest = serde_json::from_slice(&serde_json::to_vec(&wire)?)?;
    match exchange(client, Request::Invoke(request)).await? {
        Response::Rejected(error) => Ok(error.code),
        other => Err(format!("expected retained shell rejection, got: {other:?}").into()),
    }
}

async fn list(
    client: &mut Client<NetworkCarrier>,
    binding: &Attachment,
    invocation: InvocationId,
) -> R<usize> {
    let wire = Invocation {
        attachment: &binding.attachment,
        id: invocation,
        contract: OperationContractId {
            name: ExtensionName::new("north.shell.query")?,
            version: ContractVersion::new("0.1.0")?,
        },
        resource: ResourceRef::Session(binding.session.clone()),
        input: List {
            action: "list",
            limit: 1,
        },
    };
    let request: InvokeRequest = serde_json::from_slice(&serde_json::to_vec(&wire)?)?;
    match exchange(client, Request::Invoke(request)).await? {
        Response::Invoked(InvocationOutcome::Returned(value)) => {
            let ShellResult::List { jobs } = ShellResult::deserialize(value)?;
            Ok(jobs.len())
        }
        other => Err(format!("shell operation rejected: {other:?}").into()),
    }
}

pub(super) async fn exercise(address: SocketAddr) -> R {
    let query_id = InvocationId::generate();
    let job_op_id = InvocationId::generate();
    let missing_job = uuid::Uuid::now_v7();
    let mut first = connect(address).await?;
    let binding = attach(&mut first).await?;
    assert_eq!(list(&mut first, &binding, query_id.clone()).await?, 0);
    let first_code = cancel_retained(&mut first, &binding, job_op_id.clone(), missing_job).await?;
    assert_eq!(
        first_code,
        raep_types::ErrorCode::Standard(raep_types::StandardErrorCode::NotFound)
    );
    first.shutdown().await?;
    let mut second = connect(address).await?;
    let other = super::loop_client::reattach(&mut second, &binding.session).await?;
    assert_eq!(list(&mut second, &other, query_id).await?, 0);
    let replay_code = cancel_retained(&mut second, &other, job_op_id, missing_job).await?;
    assert_eq!(replay_code, first_code);
    second.shutdown().await?;
    Ok(())
}
