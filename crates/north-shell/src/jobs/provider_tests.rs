//! Unit scenario tests for `JobRegistry`'s `JobsProvider` ownership isolation,
//! multi-stream output slicing, and legacy `north.shell.*` scope enforcement.

#[path = "provider_lifecycle_tests.rs"]
mod lifecycle;

use super::super::JobRegistry;
use crate::action::JobAction;
use crate::config::ShellConfig;
use crate::contract::{JobId as ShellJobId, ShellError};
use norte_core::{CallId, Cancellation, ToolContext};
use norte_tools::{ShellRequest, ShellTool};
use north_operation_api::jobs::{
    JobId, JobLifecycle, JobOutcome, JobScope, JobStatus, JobsError, JobsProvider, OutputStream,
};
use north_tools::context_scope::ToolSessionScope;
use raep_types::{Principal, SessionId, SubjectId, TenantId};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub(super) type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub(super) fn make_scope(subject: &str, tenant: Option<&str>, session: &str) -> R<JobScope> {
    Ok(JobScope::new(
        Principal {
            subject: SubjectId::new(subject)?,
            tenant: tenant.map(TenantId::new).transpose()?,
        },
        SessionId::new(session)?,
    ))
}

pub(super) fn to_tool_scope(scope: &JobScope) -> ToolSessionScope {
    ToolSessionScope {
        subject: scope.principal.subject.as_str().to_owned(),
        tenant: scope
            .principal
            .tenant
            .as_ref()
            .map(|t| t.as_str().to_owned()),
        session: scope.session.as_str().to_owned(),
    }
}

pub(super) fn tool_ctx(scope: &JobScope, call_id: Option<CallId>) -> ToolContext {
    let mut ctx = to_tool_scope(scope).attach(ToolContext::new());
    if let Some(cid) = call_id {
        ctx = ctx.with_call(cid);
    }
    ctx
}

pub(super) fn make_registry(config: ShellConfig) -> Arc<JobRegistry> {
    Arc::new(JobRegistry::new(
        ShellTool::new().with_limits(config.limits),
        config,
    ))
}

pub(super) fn parse_job_id(output: &norte_core::ToolOutput) -> R<JobId> {
    let raw = output
        .structured
        .as_ref()
        .and_then(|v| v.get("job_id"))
        .and_then(|v| v.as_str())
        .ok_or("missing job_id")?;
    Ok(JobId::from_str(raw)?)
}

#[tokio::test]
async fn strict_principal_tenant_session_and_unscoped_isolation() -> R {
    let reg = make_registry(ShellConfig::default());
    let provider: &dyn JobsProvider = reg.as_ref();
    let alice_s1 = make_scope("alice", None, "s1")?;
    let alice_s2 = make_scope("alice", None, "s2")?;
    let bob_s1 = make_scope("bob", None, "s1")?;
    let alice_t1_s1 = make_scope("alice", Some("t1"), "s1")?;
    let call_id = CallId::new();

    let res = reg
        .execute_shell(
            &tool_ctx(&alice_s1, Some(call_id)),
            &ShellRequest::shell("echo hello-owner"),
        )
        .await?;
    let owner_job = parse_job_id(&res.output)?;
    let unscoped_res = reg
        .execute_shell(&ToolContext::new(), &ShellRequest::shell("echo unscoped"))
        .await?;
    let unscoped_job = parse_job_id(&unscoped_res.output)?;

    assert_eq!(provider.list(&alice_s1, Some(10), false).await?.len(), 1);
    let summary = provider.inspect(&alice_s1, owner_job).await?;
    assert_eq!(summary.lifecycle, JobLifecycle::Foreground);
    assert_eq!(summary.status, JobStatus::Finished);
    assert_eq!(summary.outcome, Some(JobOutcome::Succeeded));
    assert_eq!(summary.call_id, Some(call_id));

    assert_eq!(
        provider.inspect(&alice_s1, unscoped_job).await,
        Err(JobsError::NotFound)
    );
    let unscoped_handle = reg
        .handle_action(
            None,
            None,
            &Cancellation::new(),
            JobAction::Status {
                job_id: ShellJobId::from_uuid(owner_job.as_uuid()),
            },
        )
        .await;
    assert!(matches!(unscoped_handle, Err(ShellError::NotFound)));

    let unknown = JobId::generate();
    for foreign in [&alice_s2, &bob_s1, &alice_t1_s1] {
        assert_eq!(
            provider.list(foreign, Some(10), false).await?,
            Vec::<north_operation_api::jobs::JobSummary>::new()
        );
        assert_eq!(
            provider.inspect(foreign, owner_job).await,
            Err(JobsError::NotFound)
        );
        assert_eq!(
            provider.inspect(foreign, unknown).await,
            Err(JobsError::NotFound)
        );
        assert_eq!(
            provider
                .read_output(foreign, owner_job, None, 0, Some(64))
                .await,
            Err(JobsError::NotFound)
        );
        assert_eq!(
            provider
                .wait(
                    foreign,
                    owner_job,
                    Some(Duration::from_millis(50)),
                    CancellationToken::new(),
                )
                .await,
            Err(JobsError::NotFound)
        );
        assert_eq!(
            provider.cancel(foreign, owner_job).await,
            Err(JobsError::NotFound)
        );
        assert_eq!(
            provider.detach(foreign, owner_job).await,
            Err(JobsError::NotFound)
        );
        let foreign_key = to_tool_scope(foreign);
        let legacy = reg
            .handle_action(
                Some(&foreign_key),
                None,
                &Cancellation::new(),
                JobAction::Status {
                    job_id: ShellJobId::from_uuid(owner_job.as_uuid()),
                },
            )
            .await;
        assert!(matches!(legacy, Err(ShellError::NotFound)));
    }
    reg.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn incremental_output_streams_utf8_and_gap_detection() -> R {
    let reg = make_registry(ShellConfig::default());
    let provider: &dyn JobsProvider = reg.as_ref();
    let scope = make_scope("alice", None, "streams")?;
    let res = reg
        .execute_shell(
            &tool_ctx(&scope, None),
            &ShellRequest::shell("printf 'héllo-stdout\\n'; printf 'err-line\\n' >&2"),
        )
        .await?;
    let id = parse_job_id(&res.output)?;

    let mut cursor = 0_u64;
    let mut acc = String::new();
    let mut saw_eof = false;
    for _ in 0..32 {
        let chunk = provider
            .read_output(&scope, id, Some(OutputStream::Primary), cursor, Some(3))
            .await?;
        assert!(!chunk.gap);
        acc.push_str(&chunk.data);
        cursor = chunk.next_cursor;
        if chunk.eof {
            saw_eof = true;
            break;
        }
    }
    assert!(saw_eof);
    assert_eq!(acc, "héllo-stdout\n");

    let err_chunk = provider
        .read_output(&scope, id, Some(OutputStream::Secondary), 0, Some(64))
        .await?;
    assert_eq!(err_chunk.data, "err-line\n");
    assert!(err_chunk.eof);

    let combined = provider
        .read_output(&scope, id, Some(OutputStream::Combined), 0, Some(128))
        .await?;
    assert!(combined.data.contains("héllo-stdout") && combined.data.contains("err-line"));

    let beyond = provider
        .read_output(&scope, id, Some(OutputStream::Primary), 9999, Some(16))
        .await?;
    assert!(beyond.gap && beyond.eof && beyond.data.is_empty());
    reg.shutdown().await;
    Ok(())
}
