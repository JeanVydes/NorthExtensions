//! Regression tests for C8-R14 (pending correlation pinning) and C8-R15
//! (expired finished jobs stop pinning correlations).

use super::JobRegistry;
use crate::config::ShellConfig;
use crate::contract::JobId;
use norte_core::{Cancellation, CorrelationId, ToolContext};
use norte_tools::{ShellOutput, ShellRequest, ShellTool};
use std::sync::Arc;
use std::time::Duration;

#[tokio::test]
async fn c8_r15_is_correlation_active_evicts_expired_finished_jobs() {
    let config = ShellConfig {
        retention: Duration::from_millis(40),
        notify_on_completion: false,
        ..ShellConfig::default()
    };
    let tool = ShellTool::new().with_limits(config.limits);
    let registry = Arc::new(JobRegistry::new(tool, config));
    let cid = CorrelationId::new();
    let ctx = ToolContext::new().with_correlation(cid);
    let req = ShellRequest::shell("echo done");
    let _ = registry
        .execute_shell(&ctx, &req)
        .await
        .expect("shell should succeed");
    assert!(
        registry.is_correlation_active(cid),
        "freshly retained job should keep correlation active"
    );
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        !registry.is_correlation_active(cid),
        "expired finished job must stop pinning correlation"
    );
    registry.shutdown().await;
}

#[test]
fn c8_r18_render_detached_view_reports_finished_failure_honestly() {
    let id = JobId::generate();
    let view = crate::contract::JobView {
        job_id: id,
        call_id: None,
        command: "false".to_owned(),
        phase: crate::contract::JobPhase::Finished,
        mode: crate::contract::ShellMode::Pipes,
        pid: Some(123),
        detached: true,
        code: Some(crate::contract::ShellCode::SpawnFailed),
        exit_code: Some(1),
        signal: None,
        duration_ms: 10,
        bytes_read: 5,
        truncated: false,
        reason: Some("boom".to_owned()),
        stdout: String::new(),
        stderr: "err\n".to_owned(),
    };
    let out = super::render::render_detached_view(id, &view).expect("render");
    assert!(out.is_error, "finished failed view must set is_error=true");
    let text = out
        .parts
        .first()
        .and_then(|p| p.as_text())
        .unwrap_or_default();
    assert!(text.contains("finished"), "unexpected text: {text}");
    assert!(
        !text.contains("is running in background"),
        "stale text: {text}"
    );
    let _ = (Cancellation::new(), std::mem::size_of::<ShellOutput>());
}

#[tokio::test]
async fn c8_r01_in_transit_notification_pins_correlation_until_ack() {
    use north_tools::ToolNotificationSource;
    let config = ShellConfig {
        retention: Duration::from_millis(20),
        max_retained_results: 1,
        notify_on_completion: true,
        ..ShellConfig::default()
    };
    let tool = ShellTool::new().with_limits(config.limits);
    let registry = Arc::new(JobRegistry::new(tool, config));
    let source = super::NotificationHandle(Arc::clone(&registry));
    let (mut rx, maybe_ack) = source.subscribe_tracked();
    let ack = maybe_ack.expect("north-shell must return tracked NotificationAck");

    let cid = CorrelationId::new();
    let ctx = ToolContext::new().with_correlation(cid);
    let req = ShellRequest::shell("echo bg-done").with_detach();
    let _ = registry.execute_shell(&ctx, &req).await.expect("start bg");

    // Wait for the job to finish, enqueue into the mpsc buffer, AND expire from JobTable.
    tokio::time::sleep(Duration::from_millis(180)).await;
    assert!(
        source.is_correlation_active(cid),
        "accepted in-transit notification must keep correlation pinned after table eviction"
    );

    let note = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("timeout receiving note")
        .expect("channel closed");
    assert_eq!(note.correlation, cid);
    assert!(
        source.is_correlation_active(cid),
        "correlation must stay pinned until consumer calls acknowledge()"
    );

    ack.acknowledge(note.id, note.correlation);
    assert!(
        !source.is_correlation_active(cid),
        "correlation pin must release immediately after acknowledge()"
    );
    registry.shutdown().await;
}

#[tokio::test]
async fn c8_r01_dropping_notification_ack_releases_in_transit_pin() {
    use north_tools::ToolNotificationSource;
    let config = ShellConfig {
        retention: Duration::from_millis(20),
        max_retained_results: 1,
        notify_on_completion: true,
        ..ShellConfig::default()
    };
    let tool = ShellTool::new().with_limits(config.limits);
    let registry = Arc::new(JobRegistry::new(tool, config));
    let source = super::NotificationHandle(Arc::clone(&registry));
    let (_rx, maybe_ack) = source.subscribe_tracked();
    let ack = maybe_ack.expect("north-shell must return tracked NotificationAck");

    let cid = CorrelationId::new();
    let ctx = ToolContext::new().with_correlation(cid);
    let req = ShellRequest::shell("echo bg-drop").with_detach();
    let _ = registry.execute_shell(&ctx, &req).await.expect("start bg");

    tokio::time::sleep(Duration::from_millis(180)).await;
    assert!(source.is_correlation_active(cid));
    drop(ack);
    assert!(
        !source.is_correlation_active(cid),
        "dropping NotificationAck must release in-transit correlation pin immediately"
    );
    registry.shutdown().await;
}
