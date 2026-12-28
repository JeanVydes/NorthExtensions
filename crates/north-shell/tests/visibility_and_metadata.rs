//! Verifies `north-shell` emits `UserVisible` notifications and exposes `call_id` + `command`.
#![allow(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "integration test inspects structured ToolOutput payloads from shell tools"
)]

mod support;

use norte_core::{CallId, CorrelationId, ToolContext};
use north_tools::notifications::NotificationVisibility;
use std::time::Duration;

#[tokio::test]
async fn shell_emits_user_visible_completion_and_records_call_id_and_command()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut harness = support::init_shell(None).await?;
    let (mut rx, maybe_ack) = harness.notifications.subscribe_tracked();
    let cid = CorrelationId::new();
    let call_id = CallId::new();
    let ctx = ToolContext::new().with_correlation(cid).with_call(call_id);
    let output = support::call_tool(
        &harness,
        "shell",
        &ctx,
        serde_json::from_str(r#"{"script":"echo hello-shell-meta","detach":true}"#)?,
    )
    .await?;
    let text = support::job_id_of(&output)?;

    let note = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await?
        .ok_or("missing completion notification")?;
    assert_eq!(note.visibility, NotificationVisibility::UserVisible);
    assert_eq!(note.correlation, cid);
    if let Some(ack) = maybe_ack {
        ack.acknowledge(note.id, note.correlation);
    }

    let status_out = support::call_tool(
        &harness,
        "manage_jobs",
        &ctx,
        serde_json::from_str(&format!(r#"{{"action":"status","job_id":"{text}"}}"#))?,
    )
    .await?;
    let view = status_out.structured.ok_or("missing status structured")?;
    assert_eq!(
        view.get("call_id").and_then(|v| v.as_str()),
        Some(call_id.to_string().as_str())
    );
    assert_eq!(
        view.get("command").and_then(|v| v.as_str()),
        Some("echo hello-shell-meta")
    );

    let list_out = support::call_tool(
        &harness,
        "manage_jobs",
        &ctx,
        serde_json::from_str(r#"{"action":"list","limit":10}"#)?,
    )
    .await?;
    let list_json = list_out.structured.ok_or("missing list structured")?;
    let jobs = list_json
        .get("jobs")
        .and_then(|v| v.as_array())
        .ok_or("missing jobs array")?;
    let summary = jobs
        .iter()
        .find(|item| item.get("job_id").and_then(|v| v.as_str()) == Some(text.as_str()))
        .ok_or("missing summary")?;
    assert_eq!(
        summary.get("call_id").and_then(|v| v.as_str()),
        Some(call_id.to_string().as_str())
    );
    assert_eq!(
        summary.get("command").and_then(|v| v.as_str()),
        Some("echo hello-shell-meta")
    );

    harness.ext.shutdown().await?;
    Ok(())
}
