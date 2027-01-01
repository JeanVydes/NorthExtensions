//! Integration tests for `manage_jobs` controls, `config.toml` validation,
//! and `north.shell.jobs` scope authorization.

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Integration tests construct and inspect JSON tool boundary payloads"
)]

mod support;

use norte_core::ToolContext;
use north_extension_api::{ExtensionContext, ExtensionDirectory};
use north_operation_api::{
    ContractVersion, ExtensionName, OperationContractId, ResourceRef, Scope, ScopeCheck,
    StandardScope,
};
use north_shell::{CancelOutcome, DetachOutcome, JobAction, JobId, JobPhase, JobResponse};
use std::str::FromStr;
use std::time::Duration;
use support::{Harness, R, TestAccess, call_tool, empty_ops, init_shell, job_id_of};

async fn call_manage(harness: &Harness, action: JobAction) -> R<JobResponse> {
    let out = call_tool(
        harness,
        "manage_jobs",
        &ToolContext::new(),
        serde_json::to_value(action)?,
    )
    .await?;
    Ok(serde_json::from_value(
        out.structured.ok_or("missing structured output")?,
    )?)
}

#[tokio::test]
async fn manage_jobs_detach_wait_cancel_and_list() -> R {
    let mut harness = init_shell(None).await?;
    let shell = harness
        .provider
        .tools()
        .await?
        .into_iter()
        .find(|t| t.function.spec().is_ok_and(|s| s.name.as_str() == "shell"))
        .ok_or("missing shell")?
        .function;

    let fg = tokio::spawn(async move {
        shell
            .execute(
                &ToolContext::new(),
                &serde_json::json!({ "script": "sleep 30" }),
            )
            .await
    });

    let mut job_id = None;
    for _ in 0..50 {
        if let JobResponse::List { jobs } =
            call_manage(&harness, JobAction::List { limit: Some(1) }).await?
            && let Some(job) = jobs.first()
            && job.phase == JobPhase::RunningAttached
        {
            job_id = Some(job.job_id);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let job_id = job_id.ok_or("attached job never appeared in list")?;

    let detached = call_manage(&harness, JobAction::Detach { job_id }).await?;
    assert!(matches!(
        detached,
        JobResponse::Detach(DetachOutcome::Detached { .. })
    ));
    let fg_output = tokio::time::timeout(Duration::from_secs(3), fg).await???;
    assert!(!fg_output.is_error);

    let second = call_tool(
        &harness,
        "shell",
        &ToolContext::new(),
        serde_json::json!({ "script": "sleep 30", "detach": true }),
    )
    .await?;
    let second_id = JobId::from_str(&job_id_of(&second)?)?;

    assert!(
        call_tool(
            &harness,
            "manage_jobs",
            &ToolContext::new(),
            serde_json::to_value(JobAction::Wait {
                job_id,
                timeout_ms: Some(40),
            })?,
        )
        .await
        .is_err()
    );

    let cancelled = call_manage(&harness, JobAction::Cancel { job_id }).await?;
    assert!(matches!(
        cancelled,
        JobResponse::Cancel(CancelOutcome::Signalled { .. })
    ));
    let waited = call_manage(
        &harness,
        JobAction::Wait {
            job_id,
            timeout_ms: Some(5000),
        },
    )
    .await?;
    assert!(matches!(waited, JobResponse::Job(view) if view.phase == JobPhase::Finished));

    let repeat_cancel = call_manage(&harness, JobAction::Cancel { job_id }).await?;
    assert!(matches!(
        repeat_cancel,
        JobResponse::Cancel(CancelOutcome::AlreadyFinished { .. })
    ));
    let _ = call_manage(&harness, JobAction::Cancel { job_id: second_id }).await?;
    harness.ext.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn config_rejects_invalid_and_disables_background() -> R {
    for bad in [
        "[unknown]\nx = 1\n",
        "[jobs]\nmax_concurrent_processes = 0\n",
        "[jobs]\nmax_concurrent_processes = 999\n",
        "[output]\nmax_model_bytes = 2000000\n",
        "[execution]\ndefault_timeout_ms = 5000\nmax_timeout_ms = 1000\n",
        "[output]\nmax_capture_bytes = 100\nmax_model_bytes = 200\n",
        "[output]\nmax_capture_bytes = 100000\nmax_model_bytes = 65536\n[jobs]\nmax_retained_output_bytes = 1024\n",
    ] {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join("config.toml"), bad)?;
        let mut access = TestAccess::new(empty_ops());
        let mut ext = north_shell::extension();
        let ext_dir = ExtensionDirectory::new(dir.path().to_path_buf())?;
        let mut ctx = ExtensionContext::new(ext_dir, &mut access);
        assert!(ext.initialize(&mut ctx).await.is_err(), "accepted: {bad}");
    }

    let mut harness = init_shell(Some("[jobs]\nbackground_enabled = false\n")).await?;
    let cancel = norte_core::Cancellation::new();
    let detach = norte_core::Cancellation::new();
    let ctx = ToolContext::new()
        .with_cancellation(cancel.clone())
        .with_detach(detach.clone());
    let shell = harness
        .provider
        .tools()
        .await?
        .into_iter()
        .find(|t| t.function.spec().is_ok_and(|s| s.name.as_str() == "shell"))
        .ok_or("missing shell")?
        .function;
    let task = tokio::spawn(async move {
        shell
            .execute(&ctx, &serde_json::json!({ "script": "sleep 30" }))
            .await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    detach.cancel();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !task.is_finished(),
        "background_enabled=false must ignore detach rather than orphan"
    );
    cancel.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(3), task).await?;
    assert!(
        call_tool(
            &harness,
            "shell",
            &ToolContext::new(),
            serde_json::json!({ "script": "echo no", "detach": true }),
        )
        .await
        .is_err()
    );
    harness.ext.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn operation_source_enforces_exact_scope_and_resource() -> R {
    let mut harness = init_shell(None).await?;
    let id = OperationContractId {
        name: ExtensionName::new("north.shell.jobs")?,
        version: ContractVersion::new("0.1.0")?,
    };
    let other_id = OperationContractId {
        name: ExtensionName::new("north.other")?,
        version: ContractVersion::new("0.1.0")?,
    };
    let session = ResourceRef::Session("sess-1".parse()?);

    let allowed = |check: ScopeCheck| harness.operations.iter().any(|src| src.authorize(&check));
    assert_eq!(harness.operations.len(), 4);
    for (name, version) in [
        ("north.jobs.query", "0.1.0"),
        ("north.jobs.control", "0.1.0"),
    ] {
        let cap_id = OperationContractId {
            name: ExtensionName::new(name)?,
            version: ContractVersion::new(version)?,
        };
        assert!(allowed(ScopeCheck {
            scope: Scope::Standard(StandardScope::Discover),
            resource: ResourceRef::Server,
            operation: Some(cap_id.clone()),
        }));
        assert!(allowed(ScopeCheck {
            scope: Scope::Extension(cap_id.name.clone()),
            resource: session.clone(),
            operation: Some(cap_id.clone()),
        }));
        assert!(!allowed(ScopeCheck {
            scope: Scope::Extension(cap_id.name.clone()),
            resource: ResourceRef::Server,
            operation: Some(cap_id.clone()),
        }));
        assert!(!allowed(ScopeCheck {
            scope: Scope::Extension(other_id.name.clone()),
            resource: session.clone(),
            operation: Some(cap_id),
        }));
    }
    assert!(allowed(ScopeCheck {
        scope: Scope::Standard(StandardScope::Discover),
        resource: ResourceRef::Server,
        operation: Some(id.clone()),
    }));
    assert!(allowed(ScopeCheck {
        scope: Scope::Extension(id.name.clone()),
        resource: session.clone(),
        operation: Some(id.clone()),
    }));
    assert!(!allowed(ScopeCheck {
        scope: Scope::Extension(other_id.name.clone()),
        resource: session.clone(),
        operation: Some(id.clone()),
    }));
    assert!(!allowed(ScopeCheck {
        scope: Scope::Extension(id.name.clone()),
        resource: ResourceRef::Server,
        operation: Some(id.clone()),
    }));
    let query_id = OperationContractId {
        name: ExtensionName::new("north.shell.query")?,
        version: ContractVersion::new("0.1.0")?,
    };
    assert!(allowed(ScopeCheck {
        scope: Scope::Standard(StandardScope::Discover),
        resource: ResourceRef::Server,
        operation: Some(query_id.clone()),
    }));
    assert!(allowed(ScopeCheck {
        scope: Scope::Extension(query_id.name.clone()),
        resource: session.clone(),
        operation: Some(query_id.clone()),
    }));
    assert!(!allowed(ScopeCheck {
        scope: Scope::Extension(id.name.clone()),
        resource: session.clone(),
        operation: Some(query_id),
    }));
    assert!(!allowed(ScopeCheck {
        scope: Scope::Extension(other_id.name),
        resource: session,
        operation: Some(OperationContractId {
            name: ExtensionName::new("north.other")?,
            version: ContractVersion::new("0.1.0")?,
        }),
    }));
    harness.ext.shutdown().await?;
    Ok(())
}
