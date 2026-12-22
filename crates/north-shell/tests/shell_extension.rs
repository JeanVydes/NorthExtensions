//! Integration tests covering the real `north-shell` extension via the
//! public `ToolProvider` and `ToolNotificationSource` contracts.

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Integration tests construct and inspect JSON tool boundary payloads"
)]

mod support;

use norte_core::{Cancellation, CorrelationId, ToolContext};
use north_shell::{JobAction, JobId, JobPhase, JobResponse};
use std::str::FromStr;
use std::time::Duration;
use support::{R, call_tool, init_shell, job_id_of};

#[tokio::test]
async fn foreground_always_has_job_id_and_emits_no_notification() -> R {
    let mut harness = init_shell(None).await?;
    let mut rx = harness.notifications.subscribe();
    let owner = CorrelationId::new();
    let other = CorrelationId::new();
    let ctx = ToolContext::new().with_correlation(owner);
    let output = call_tool(
        &harness,
        "shell",
        &ctx,
        serde_json::json!({ "script": "echo out; echo err >&2" }),
    )
    .await?;
    assert!(!output.is_error);
    let id = JobId::from_str(&job_id_of(&output)?)?;
    // A different correlation must not see another conversation's job.
    assert!(
        call_tool(
            &harness,
            "manage_jobs",
            &ToolContext::new().with_correlation(other),
            serde_json::to_value(JobAction::Status { job_id: id })?,
        )
        .await
        .is_err()
    );
    let status = call_tool(
        &harness,
        "manage_jobs",
        &ToolContext::new().with_correlation(owner),
        serde_json::to_value(JobAction::Status { job_id: id })?,
    )
    .await?;
    let parsed: JobResponse =
        serde_json::from_value(status.structured.ok_or("missing structured status")?)?;
    assert!(matches!(
        parsed,
        JobResponse::Job(view) if view.phase == JobPhase::Finished
            && view.stdout.contains("out")
            && view.stderr.contains("err")
            && !view.detached
    ));
    assert!(rx.try_recv().is_err());
    harness.ext.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn detached_job_notifies_once_with_correlation_and_survives_turn_cancel() -> R {
    let mut harness = init_shell(None).await?;
    let mut rx = harness.notifications.subscribe();
    let correlation = CorrelationId::new();
    let turn_cancel = Cancellation::new();
    let ctx = ToolContext::new()
        .with_correlation(correlation)
        .with_cancellation(turn_cancel.clone());
    let output = call_tool(
        &harness,
        "shell",
        &ctx,
        serde_json::json!({ "script": "sleep 0.2; echo bg-done", "detach": true }),
    )
    .await?;
    let job_id = job_id_of(&output)?;
    turn_cancel.cancel();

    let note = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await?
        .ok_or("notification channel closed")?;
    assert_eq!(note.correlation, correlation);
    assert_eq!(note.id.to_string(), job_id);
    assert!(note.message.text().contains("bg-done"));
    assert!(rx.try_recv().is_err());
    harness.ext.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn foreground_job_hot_detaches_and_survives_turn_cancel() -> R {
    let mut harness = init_shell(None).await?;
    let mut rx = harness.notifications.subscribe();
    let correlation = CorrelationId::new();
    let turn_cancel = Cancellation::new();
    let detach = Cancellation::new();
    let ctx = ToolContext::new()
        .with_correlation(correlation)
        .with_cancellation(turn_cancel.clone())
        .with_detach(detach.clone());

    let tools = harness.provider.tools().await?;
    let shell_fn = tools
        .into_iter()
        .find(|t| t.function.spec().is_ok_and(|s| s.name.as_str() == "shell"))
        .ok_or("missing shell")?
        .function;
    let task = tokio::spawn(async move {
        shell_fn
            .execute(
                &ctx,
                &serde_json::json!({ "script": "sleep 0.25; echo hot-detached-ok" }),
            )
            .await
    });

    tokio::time::sleep(Duration::from_millis(60)).await;
    detach.cancel();
    let fg_output = task.await??;
    let job_id = job_id_of(&fg_output)?;
    assert!(!fg_output.is_error);
    turn_cancel.cancel();

    let note = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await?
        .ok_or("missing completion notification")?;
    assert_eq!(note.correlation, correlation);
    assert_eq!(note.id.to_string(), job_id);
    assert!(note.message.text().contains("hot-detached-ok"));
    harness.ext.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn capacity_limit_and_shutdown_drain_active_jobs() -> R {
    let mut harness = init_shell(Some("[jobs]\nmax_concurrent_processes = 1\n")).await?;
    let out = call_tool(
        &harness,
        "shell",
        &ToolContext::new(),
        serde_json::json!({ "script": "sleep 30", "detach": true }),
    )
    .await?;
    let _job_id = job_id_of(&out)?;
    let second = call_tool(
        &harness,
        "shell",
        &ToolContext::new(),
        serde_json::json!({ "script": "echo blocked", "detach": true }),
    )
    .await;
    assert!(second.is_err());

    tokio::time::timeout(Duration::from_secs(5), harness.ext.shutdown()).await??;
    Ok(())
}
