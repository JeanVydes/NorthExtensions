//! Regression tests for C.8 retrospective audit remediations in `north-shell`.

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Integration tests construct and inspect JSON tool boundary payloads"
)]

mod support;

use norte_core::{Cancellation, CorrelationId, ToolContext};
use north_shell::{JobAction, JobId, JobPhase, JobResponse};
use std::collections::BTreeSet;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use support::{Harness, R, call_tool, init_shell, job_id_of};

async fn call_manage(harness: &Harness, owner: CorrelationId, action: JobAction) -> R<JobResponse> {
    let out = call_tool(
        harness,
        "manage_jobs",
        &ToolContext::new().with_correlation(owner),
        serde_json::to_value(action)?,
    )
    .await?;
    Ok(serde_json::from_value(
        out.structured.ok_or("missing structured payload")?,
    )?)
}

async fn call_provider(
    provider: &Arc<dyn north_tools::ToolProvider>,
    name: &str,
    ctx: &ToolContext,
    args: serde_json::Value,
) -> R<norte_core::ToolOutput> {
    let tool = provider
        .tools()
        .await?
        .into_iter()
        .find(|t| t.function.spec().is_ok_and(|s| s.name.as_str() == name))
        .ok_or_else(|| format!("missing tool {name}"))?
        .function;
    Ok(tool.execute(ctx, &args).await?)
}

#[tokio::test]
async fn manage_jobs_wait_cancels_without_killing_observed_job() -> R {
    let mut harness = init_shell(None).await?;
    let owner = CorrelationId::new();
    let started = call_tool(
        &harness,
        "shell",
        &ToolContext::new().with_correlation(owner),
        serde_json::json!({ "script": "sleep 30", "detach": true }),
    )
    .await?;
    let job_id = JobId::from_str(&job_id_of(&started)?)?;

    let wait_cancel = Cancellation::new();
    let trigger = wait_cancel.clone();
    let provider = Arc::clone(&harness.provider);
    let waiter = tokio::spawn(async move {
        let ctx = ToolContext::new()
            .with_correlation(owner)
            .with_cancellation(trigger);
        let args = serde_json::to_value(JobAction::Wait {
            job_id,
            timeout_ms: Some(30_000),
        })?;
        call_provider(&provider, "manage_jobs", &ctx, args).await
    });

    tokio::time::sleep(Duration::from_millis(60)).await;
    wait_cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(2), waiter).await??;
    assert!(result.is_err(), "cancelled wait must return an error");

    let status = call_manage(&harness, owner, JobAction::Status { job_id }).await?;
    assert!(matches!(
        status,
        JobResponse::Job(view) if view.phase == JobPhase::RunningDetached
    ));
    let _ = call_manage(&harness, owner, JobAction::Cancel { job_id }).await?;
    harness.ext.shutdown().await?;
    Ok(())
}

async fn launch_with_backoff(harness: &Harness, cid: CorrelationId, script: String) -> R<String> {
    let args = serde_json::json!({ "script": script, "detach": true });
    for _ in 0..200 {
        match call_tool(
            harness,
            "shell",
            &ToolContext::new().with_correlation(cid),
            args.clone(),
        )
        .await
        {
            Ok(out) => return job_id_of(&out),
            Err(err) if err.to_string().contains("maximum concurrent") => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(err) => return Err(err),
        }
    }
    Err("timed out waiting for shell capacity".into())
}

#[tokio::test]
async fn notification_saturation_retries_from_retained_state_and_counts_eviction_loss() -> R {
    let mut harness = init_shell(Some(
        "[jobs]\nmax_concurrent_processes = 16\nmax_retained_results = 200\nretention_seconds = 60\n",
    ))
    .await?;
    let mut rx = harness.notifications.subscribe();
    let correlation = CorrelationId::new();
    let total = 140_usize;
    for i in 0..total {
        let _ = launch_with_backoff(&harness, correlation, format!("echo n-{i}")).await?;
    }
    tokio::time::sleep(Duration::from_millis(400)).await;

    let mut received = BTreeSet::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while received.len() < total && tokio::time::Instant::now() < deadline {
        if let Ok(Some(note)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            received.insert(note.id.to_string());
        }
    }
    assert_eq!(
        received.len(),
        total,
        "dropped={}",
        harness.notifications.dropped_count()
    );
    assert_eq!(harness.notifications.dropped_count(), 0);
    harness.ext.shutdown().await?;

    let mut tiny = init_shell(Some(
        "[jobs]\nmax_concurrent_processes = 16\nmax_retained_results = 1\nmax_retained_output_bytes = 65536\n",
    ))
    .await?;
    let mut slow_rx = tiny.notifications.subscribe();
    let cid = CorrelationId::new();
    for i in 0..135_usize {
        let _ = launch_with_backoff(&tiny, cid, format!("echo ev-{i}")).await?;
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let mut got = 0_u64;
    while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(100), slow_rx.recv()).await {
        got = got.saturating_add(1);
    }
    let dropped = tiny.notifications.dropped_count();
    assert!(
        dropped > 0 && got < 135,
        "expected observable loss: got={got} dropped={dropped}"
    );
    tiny.ext.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn correlation_active_tracking_and_uniform_eviction() -> R {
    let mut harness = init_shell(Some(
        "[jobs]\nmax_retained_results = 1\nmax_retained_output_bytes = 65536\n",
    ))
    .await?;
    let cid_a = CorrelationId::new();
    let cid_b = CorrelationId::new();
    let first = call_tool(
        &harness,
        "shell",
        &ToolContext::new().with_correlation(cid_a),
        serde_json::json!({ "script": "echo first" }),
    )
    .await?;
    let first_id = JobId::from_str(&job_id_of(&first)?)?;
    assert!(harness.notifications.is_correlation_active(cid_a));

    let _second = call_tool(
        &harness,
        "shell",
        &ToolContext::new().with_correlation(cid_b),
        serde_json::json!({ "script": "echo second" }),
    )
    .await?;
    assert!(!harness.notifications.is_correlation_active(cid_a));
    assert!(harness.notifications.is_correlation_active(cid_b));

    for action in [
        JobAction::Wait {
            job_id: first_id,
            timeout_ms: Some(100),
        },
        JobAction::Cancel { job_id: first_id },
        JobAction::Detach { job_id: first_id },
    ] {
        assert!(call_manage(&harness, cid_a, action).await.is_err());
    }
    harness.ext.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn wait_reports_detached_true_when_hot_detached_and_renderer_preserves_metadata() -> R {
    let mut harness = init_shell(None).await?;
    let owner = CorrelationId::new();
    let mut rx = harness.notifications.subscribe();
    let shell_provider = Arc::clone(&harness.provider);
    let fg = tokio::spawn(async move {
        call_provider(
            &shell_provider,
            "shell",
            &ToolContext::new().with_correlation(owner),
            serde_json::json!({ "script": "sleep 0.25; echo raced-ok" }),
        )
        .await
    });

    let mut job_id = None;
    for _ in 0..50 {
        if let JobResponse::List { jobs } =
            call_manage(&harness, owner, JobAction::List { limit: Some(1) }).await?
            && let Some(job) = jobs.first()
            && job.phase == JobPhase::RunningAttached
        {
            job_id = Some(job.job_id);
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let job_id = job_id.ok_or("attached job never appeared")?;

    let provider = Arc::clone(&harness.provider);
    let waiter = tokio::spawn(async move {
        let args = serde_json::to_value(JobAction::Wait {
            job_id,
            timeout_ms: Some(5_000),
        })?;
        call_provider(
            &provider,
            "manage_jobs",
            &ToolContext::new().with_correlation(owner),
            args,
        )
        .await
    });

    tokio::time::sleep(Duration::from_millis(20)).await;
    let _ = call_manage(&harness, owner, JobAction::Detach { job_id }).await?;
    let waited_out = waiter.await??;
    let parsed: JobResponse =
        serde_json::from_value(waited_out.structured.ok_or("missing wait payload")?)?;
    assert!(matches!(
        parsed,
        JobResponse::Job(view) if view.phase == JobPhase::Finished && view.detached
    ));
    let _ = fg.await??;

    let note = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await?
        .ok_or("missing notification")?;
    assert!(note.message.text().contains("duration_ms:"));
    assert!(note.message.text().contains("exit_code:"));
    assert!(note.message.text().contains("raced-ok"));
    harness.ext.shutdown().await?;
    Ok(())
}
