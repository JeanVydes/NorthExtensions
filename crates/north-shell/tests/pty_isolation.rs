//! Authority isolation, pipe rejection, hot-detach, and single-notification
//! tests for `north-shell` PTY jobs.
#![cfg(all(unix, not(target_arch = "wasm32")))]
#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Integration tests construct and inspect JSON tool boundary payloads"
)]

mod support;

use norte_core::{CorrelationId, ToolContext};
use north_shell::contract::{ShellMode, TerminalView};
use north_shell::{DetachOutcome, JobAction, JobId, JobPhase, JobResponse, TerminalInput};
use std::str::FromStr;
use std::time::Duration;
use support::{Harness, R, call_tool, init_shell, job_id_of};

const PTY_CFG: &str = "[pty]\nenabled = true\ndefault_rows = 24\ndefault_cols = 80\nmax_write_bytes = 256\nmax_pending_write_bytes = 1024\nmax_read_chunk_bytes = 4096\n";

async fn manage(harness: &Harness, ctx: &ToolContext, action: JobAction) -> R<JobResponse> {
    let out = call_tool(harness, "manage_jobs", ctx, serde_json::to_value(action)?).await?;
    Ok(serde_json::from_value(
        out.structured.ok_or("missing structured")?,
    )?)
}

async fn write_text(harness: &Harness, ctx: &ToolContext, job_id: JobId, text: &str) -> R {
    let _ = manage(
        harness,
        ctx,
        JobAction::Write {
            job_id,
            payload: TerminalInput::Text {
                text: text.to_owned(),
            },
        },
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn pty_authority_pipe_isolation_and_single_notification() -> R {
    let mut harness = init_shell(Some(PTY_CFG)).await?;
    let mut rx = harness.notifications.subscribe();
    let owner = ToolContext::new().with_correlation(CorrelationId::new());
    let intruder = ToolContext::new().with_correlation(CorrelationId::new());

    let pipe_out = call_tool(
        &harness,
        "shell",
        &owner,
        serde_json::json!({ "script": "echo pipe-ok" }),
    )
    .await?;
    let pipe_id = JobId::from_str(&job_id_of(&pipe_out)?)?;
    assert!(write_text(&harness, &owner, pipe_id, "nope").await.is_err());
    let pipe_read = JobAction::Read {
        job_id: pipe_id,
        cursor: 0,
        max_bytes: None,
        view: TerminalView::Text,
    };
    assert!(manage(&harness, &owner, pipe_read).await.is_err());

    let started = call_tool(
        &harness,
        "shell",
        &owner,
        serde_json::json!({
            "script": "for i in 1 2 3 4 5; do echo LINE_$i; done",
            "mode": "pty",
            "detach": true
        }),
    )
    .await?;
    let job_id = JobId::from_str(&job_id_of(&started)?)?;
    let read_action = JobAction::Read {
        job_id,
        cursor: 0,
        max_bytes: None,
        view: TerminalView::Text,
    };
    assert!(manage(&harness, &intruder, read_action).await.is_err());
    assert!(
        manage(&harness, &intruder, JobAction::Interrupt { job_id })
            .await
            .is_err()
    );
    assert!(
        write_text(&harness, &intruder, job_id, "bad")
            .await
            .is_err()
    );

    let wait = JobAction::Wait {
        job_id,
        timeout_ms: Some(5000),
    };
    let _ = manage(&harness, &owner, wait).await?;
    let note = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await?
        .ok_or("missing completion notification")?;
    assert_eq!(note.id, job_id.as_uuid());
    assert!(
        tokio::time::timeout(Duration::from_millis(150), rx.recv())
            .await
            .is_err(),
        "must emit only one terminal notification"
    );
    harness.ext.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn pty_hot_detach_preserves_identity_and_state() -> R {
    let mut harness = init_shell(Some(PTY_CFG)).await?;
    let owner = ToolContext::new().with_correlation(CorrelationId::new());
    let shell = harness
        .provider
        .tools()
        .await?
        .into_iter()
        .find(|t| t.function.spec().is_ok_and(|s| s.name.as_str() == "shell"))
        .ok_or("missing shell")?
        .function;
    let owner_clone = owner.clone();
    let fg = tokio::spawn(async move {
        shell
            .execute(
                &owner_clone,
                &serde_json::json!({ "script": "exec sh -i", "mode": "pty" }),
            )
            .await
    });
    let mut job_id = None;
    for _ in 0..50 {
        if let JobResponse::List { jobs } =
            manage(&harness, &owner, JobAction::List { limit: Some(4) }).await?
            && let Some(job) = jobs
                .iter()
                .find(|j| j.mode == ShellMode::Pty && j.phase == JobPhase::RunningAttached)
        {
            job_id = Some(job.job_id);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let job_id = job_id.ok_or("attached PTY job did not appear")?;
    let detached = manage(&harness, &owner, JobAction::Detach { job_id }).await?;
    assert!(matches!(
        detached,
        JobResponse::Detach(DetachOutcome::Detached { .. })
    ));
    let fg_out = tokio::time::timeout(Duration::from_secs(3), fg).await???;
    assert!(!fg_out.is_error);
    write_text(&harness, &owner, job_id, "echo STILL_DETACHED\n").await?;
    let _ = manage(&harness, &owner, JobAction::Cancel { job_id }).await?;
    let done = manage(
        &harness,
        &owner,
        JobAction::Wait {
            job_id,
            timeout_ms: Some(5000),
        },
    )
    .await?;
    assert!(matches!(done, JobResponse::Job(v) if v.phase == JobPhase::Finished && v.detached));
    harness.ext.shutdown().await?;
    Ok(())
}
