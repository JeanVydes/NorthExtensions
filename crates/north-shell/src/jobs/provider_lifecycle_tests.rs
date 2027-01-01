//! Lifecycle, race, hot-detach, truncation, PTY, and shutdown tests for `JobsProvider`.

use super::{R, make_registry, make_scope, parse_job_id, tool_ctx};
use crate::config::ShellConfig;
use norte_tools::{ShellMode, ShellRequest};
use north_operation_api::jobs::{
    JobCancelOutcome, JobDetachOutcome, JobLifecycle, JobOutcome, JobStatus, JobsError,
    JobsProvider, OutputStream,
};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "exercises exit/signal outcomes, detached wait timeout/cancel, cancel race, and shutdown cleanup in one linear flow"
)]
async fn detach_wait_cancel_outcomes_and_shutdown_cleanup() -> R {
    let reg = make_registry(ShellConfig::default());
    let provider: &dyn JobsProvider = reg.as_ref();
    let scope = make_scope("alice", None, "ctrl")?;

    let fail = reg
        .execute_shell(&tool_ctx(&scope, None), &ShellRequest::shell("exit 7"))
        .await?;
    let fail_s = provider
        .inspect(&scope, parse_job_id(&fail.output)?)
        .await?;
    assert_eq!(fail_s.status, JobStatus::Finished);
    assert!(matches!(
        fail_s.outcome,
        Some(JobOutcome::Failed { code: Some(7), .. })
    ));

    let sig = reg
        .execute_shell(
            &tool_ctx(&scope, None),
            &ShellRequest::shell("kill -TERM $$"),
        )
        .await?;
    let sig_s = provider.inspect(&scope, parse_job_id(&sig.output)?).await?;
    assert!(matches!(
        sig_s.outcome,
        Some(JobOutcome::Failed {
            signal: Some(15),
            ..
        })
    ));

    let bg = reg
        .execute_shell(
            &tool_ctx(&scope, None),
            &ShellRequest::shell("sleep 30").with_detach(),
        )
        .await?;
    let bg_id = parse_job_id(&bg.output)?;
    assert_eq!(
        provider.inspect(&scope, bg_id).await?.lifecycle,
        JobLifecycle::Detached
    );
    assert!(matches!(
        provider.detach(&scope, bg_id).await?,
        JobDetachOutcome::AlreadyDetached { .. }
    ));
    assert_eq!(
        provider
            .wait(
                &scope,
                bg_id,
                Some(Duration::from_millis(40)),
                CancellationToken::new(),
            )
            .await,
        Err(JobsError::TimedOut)
    );
    let wait_tok = CancellationToken::new();
    let trigger = wait_tok.clone();
    let reg_wait = Arc::clone(&reg);
    let scope_wait = scope.clone();
    let waiter = tokio::spawn(async move {
        JobsProvider::wait(
            reg_wait.as_ref(),
            &scope_wait,
            bg_id,
            Some(Duration::from_secs(10)),
            trigger,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    wait_tok.cancel();
    assert_eq!(waiter.await?, Err(JobsError::Cancelled));
    assert_eq!(
        provider.inspect(&scope, bg_id).await?.status,
        JobStatus::Running
    );

    assert_eq!(
        provider.cancel(&scope, bg_id).await?,
        JobCancelOutcome::Signalled { job_id: bg_id }
    );
    let done = provider
        .wait(
            &scope,
            bg_id,
            Some(Duration::from_secs(5)),
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(done.lifecycle, JobLifecycle::Detached);
    assert_eq!(done.status, JobStatus::Finished);
    assert_eq!(done.outcome, Some(JobOutcome::Cancelled));
    assert_eq!(
        provider.cancel(&scope, bg_id).await?,
        JobCancelOutcome::AlreadyFinished { job_id: bg_id }
    );
    assert!(matches!(
        provider.detach(&scope, bg_id).await?,
        JobDetachOutcome::AlreadyFinished { .. }
    ));

    let shut = reg
        .execute_shell(
            &tool_ctx(&scope, None),
            &ShellRequest::shell("sleep 30").with_detach(),
        )
        .await?;
    let shut_id = parse_job_id(&shut.output)?;
    tokio::time::timeout(Duration::from_secs(5), reg.shutdown()).await?;
    let shut_s = provider.inspect(&scope, shut_id).await?;
    assert_eq!(shut_s.status, JobStatus::Finished);
    assert_eq!(shut_s.outcome, Some(JobOutcome::HostShutdown));
    Ok(())
}

#[tokio::test]
async fn hot_detach_transitions_foreground_to_detached_and_concurrent_sessions() -> R {
    let reg = make_registry(ShellConfig::default());
    let provider: &dyn JobsProvider = reg.as_ref();
    let s1 = make_scope("alice", None, "c1")?;
    let s2 = make_scope("bob", None, "c2")?;

    let reg_fg = Arc::clone(&reg);
    let ctx_fg = tool_ctx(&s1, None);
    let fg = tokio::spawn(async move {
        reg_fg
            .execute_shell(&ctx_fg, &ShellRequest::shell("sleep 30"))
            .await
    });
    let mut fg_id = None;
    for _ in 0..50 {
        if let Some(j) = provider.list(&s1, Some(4), true).await?.first() {
            fg_id = Some(j.id);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let fg_id = fg_id.ok_or("foreground job did not start")?;
    assert_eq!(
        provider.inspect(&s1, fg_id).await?.lifecycle,
        JobLifecycle::Foreground
    );
    let detached = provider.detach(&s1, fg_id).await?;
    assert!(matches!(
        detached,
        JobDetachOutcome::Detached { job } if job.lifecycle == JobLifecycle::Detached
    ));
    let _ = tokio::time::timeout(Duration::from_secs(3), fg).await??;

    let s2_res = reg
        .execute_shell(&tool_ctx(&s2, None), &ShellRequest::shell("echo bob-ok"))
        .await?;
    let s2_id = parse_job_id(&s2_res.output)?;
    assert_eq!(provider.list(&s1, Some(10), false).await?.len(), 1);
    assert_eq!(provider.list(&s2, Some(10), false).await?.len(), 1);
    assert_eq!(provider.cancel(&s2, fg_id).await, Err(JobsError::NotFound));
    assert_eq!(provider.inspect(&s1, s2_id).await, Err(JobsError::NotFound));

    let _ = provider.cancel(&s1, fg_id).await?;
    let done = provider
        .wait(
            &s1,
            fg_id,
            Some(Duration::from_secs(5)),
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(done.lifecycle, JobLifecycle::Detached);
    assert_eq!(done.status, JobStatus::Finished);
    assert_eq!(done.outcome, Some(JobOutcome::Cancelled));
    reg.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn pty_read_output_and_pipe_truncation_report_gap() -> R {
    let mut cfg = ShellConfig::default();
    cfg.limits.pty.enabled = true;
    cfg.limits.max_output_bytes = 256;
    cfg.limits.max_model_bytes = 256;
    let reg = make_registry(cfg);
    let provider: &dyn JobsProvider = reg.as_ref();
    let scope = make_scope("alice", None, "gap")?;

    let trunc = reg
        .execute_shell(
            &tool_ctx(&scope, None),
            &ShellRequest::shell("yes AAAAAAAAAA | head -n 80"),
        )
        .await?;
    let trunc_id = parse_job_id(&trunc.output)?;
    let chunk = provider
        .read_output(&scope, trunc_id, Some(OutputStream::Primary), 0, Some(64))
        .await?;
    assert!(chunk.gap, "truncated pipe output must report gap=true");

    let mut req = ShellRequest::shell("echo PTY_LINE_1; echo PTY_LINE_2");
    req.mode = ShellMode::Pty;
    let pty = reg.execute_shell(&tool_ctx(&scope, None), &req).await?;
    let pty_id = parse_job_id(&pty.output)?;
    assert_eq!(
        provider
            .read_output(&scope, pty_id, Some(OutputStream::Secondary), 0, Some(64))
            .await,
        Err(JobsError::Unsupported)
    );
    let pty_out = provider
        .read_output(&scope, pty_id, Some(OutputStream::Combined), 0, Some(1024))
        .await?;
    assert!(pty_out.data.contains("PTY_LINE_1") && pty_out.data.contains("PTY_LINE_2"));
    assert!(pty_out.eof);
    reg.shutdown().await;
    Ok(())
}
