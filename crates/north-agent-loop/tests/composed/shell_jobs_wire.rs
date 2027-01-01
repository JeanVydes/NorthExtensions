//! Strongly typed wire helpers for canonical `north.jobs.query@0.1.0` and
//! `north.jobs.control@0.1.0` in composed daemon witnesses.

use super::shell_client::exchange;
use super::support::R;
use north_domain::jobs::{
    JOBS_CONTROL_CONTRACT, JOBS_CONTROL_VERSION, JOBS_QUERY_CONTRACT, JOBS_QUERY_VERSION,
    JobControlRequest, JobControlResponse, JobQueryRequest, JobQueryResponse,
};
use north_domain::{
    Attachment, ContractVersion, ExtensionName, InvocationId, InvocationOutcome, InvokeRequest,
    OperationContractId, Request, ResourceRef, Response,
};
use raep_client::Client;
use raep_net::NetworkCarrier;
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
struct JobsInvocation<'a, I> {
    attachment: &'a north_domain::AttachmentId,
    #[serde(rename = "invocation")]
    id: InvocationId,
    contract: OperationContractId,
    resource: &'a ResourceRef,
    input: I,
}

async fn call_typed_raw<I: Serialize>(
    client: &mut Client<north_domain::NorthDomain, NetworkCarrier<north_domain::NorthDomain>>,
    binding: &Attachment,
    op_name: &str,
    version: &str,
    resource: &ResourceRef,
    input: I,
) -> R<Response> {
    let invocation = JobsInvocation {
        attachment: &binding.attachment,
        id: InvocationId::generate(),
        contract: OperationContractId {
            name: ExtensionName::new(op_name)?,
            version: ContractVersion::new(version)?,
        },
        resource,
        input,
    };
    let request: InvokeRequest = serde_json::from_slice(&serde_json::to_vec(&invocation)?)?;
    exchange(client, Request::Invoke(request)).await
}

pub(super) async fn call_jobs_query_raw(
    client: &mut Client<north_domain::NorthDomain, NetworkCarrier<north_domain::NorthDomain>>,
    binding: &Attachment,
    resource: &ResourceRef,
    input: JobQueryRequest,
) -> R<Response> {
    call_typed_raw(
        client,
        binding,
        JOBS_QUERY_CONTRACT,
        JOBS_QUERY_VERSION,
        resource,
        input,
    )
    .await
}

pub(super) async fn call_jobs_query(
    client: &mut Client<north_domain::NorthDomain, NetworkCarrier<north_domain::NorthDomain>>,
    binding: &Attachment,
    resource: &ResourceRef,
    input: JobQueryRequest,
) -> R<JobQueryResponse> {
    match call_jobs_query_raw(client, binding, resource, input).await? {
        Response::Invoked(InvocationOutcome::Returned(value)) => {
            Ok(JobQueryResponse::deserialize(value)?)
        }
        other => Err(format!("expected returned north.jobs.query, got {other:?}").into()),
    }
}

pub(super) async fn call_jobs_control_raw(
    client: &mut Client<north_domain::NorthDomain, NetworkCarrier<north_domain::NorthDomain>>,
    binding: &Attachment,
    resource: &ResourceRef,
    input: JobControlRequest,
) -> R<Response> {
    call_typed_raw(
        client,
        binding,
        JOBS_CONTROL_CONTRACT,
        JOBS_CONTROL_VERSION,
        resource,
        input,
    )
    .await
}

pub(super) async fn call_jobs_control(
    client: &mut Client<north_domain::NorthDomain, NetworkCarrier<north_domain::NorthDomain>>,
    binding: &Attachment,
    resource: &ResourceRef,
    input: JobControlRequest,
) -> R<JobControlResponse> {
    match call_jobs_control_raw(client, binding, resource, input).await? {
        Response::Invoked(InvocationOutcome::Returned(value)) => {
            Ok(JobControlResponse::deserialize(value)?)
        }
        other => Err(format!("expected returned north.jobs.control, got {other:?}").into()),
    }
}
