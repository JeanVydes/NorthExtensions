//! Regression tests for C8-R14 (pending correlation pinning) and C8-R15
//! (expired finished jobs stop pinning correlations).

use super::JobRegistry;
use crate::config::ShellConfig;
use crate::types::JobId;
use norte_core::{Cancellation, CorrelationId, ToolContext};
use norte_tools::{ShellCode, ShellOutput, ShellRequest, ShellTool};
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
    let view = crate::types::JobView {
        job_id: id,
        phase: crate::types::JobPhase::Finished,
        mode: norte_tools::ShellMode::Pipes,
        pid: Some(123),
        detached: true,
        code: Some(ShellCode::SpawnFailed),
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
