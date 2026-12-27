//! Integration tests for interactive PTY execution through `north-shell`'s
//! existing `shell` and `manage_jobs` tools, config, isolation, and notifications.
#![cfg(all(unix, not(target_arch = "wasm32")))]
#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Integration tests construct and inspect JSON tool boundary payloads"
)]

mod support;

use norte_core::{Cancellation, CorrelationId, ToolContext};
use north_extension_api::{ExtensionContext, ExtensionDirectory};
use north_shell::contract::{PtySize, ShellControlKey, ShellMode, ShellProjection, TerminalView};
use north_shell::{JobAction, JobId, JobPhase, JobResponse, TerminalInput};
use std::str::FromStr;
use std::time::Duration;
use support::{Harness, R, TestAccess, call_tool, empty_ops, init_shell, job_id_of};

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

async fn wait_text(harness: &Harness, ctx: &ToolContext, job_id: JobId, needle: &str) -> R<String> {
    let mut cursor = 0_u64;
    let mut acc = String::new();
    for _ in 0..80 {
        let resp = manage(
            harness,
            ctx,
            JobAction::Read {
                job_id,
                cursor,
                max_bytes: None,
                view: TerminalView::Text,
            },
        )
        .await?;
        if let JobResponse::Projection {
            projection: ShellProjection::Text {
                text, next_cursor, ..
            },
            ..
        } = resp
        {
            acc.push_str(&text);
            cursor = next_cursor;
            if acc.contains(needle) {
                return Ok(acc);
            }
        }
        let _ = manage(
            harness,
            ctx,
            JobAction::WaitOutput {
                job_id,
                cursor,
                timeout_ms: Some(100),
            },
        )
        .await?;
    }
    Err(format!("timed out waiting for `{needle}`; saw `{acc}`").into())
}

async fn assert_wait_output_cancellable(harness: &Harness, ctx: &ToolContext, job_id: JobId) -> R {
    let wait_cancel = Cancellation::new();
    let wait_ctx = ctx.clone().with_cancellation(wait_cancel.clone());
    let provider = harness.provider.clone();
    let task = tokio::spawn(async move {
        let tool = provider
            .tools()
            .await
            .ok()?
            .into_iter()
            .find(|t| {
                t.function
                    .spec()
                    .is_ok_and(|s| s.name.as_str() == "manage_jobs")
            })?
            .function;
        let payload = serde_json::json!({
            "action": "wait_output",
            "job_id": job_id,
            "cursor": 999_999_u64,
            "timeout_ms": 10_000_u64,
        });
        Some(tool.execute(&wait_ctx, &payload).await)
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    wait_cancel.cancel();
    let wait_res = tokio::time::timeout(Duration::from_secs(2), task)
        .await??
        .ok_or("missing tool")?;
    assert!(wait_res.is_err(), "cancelled wait_output must fail");
    Ok(())
}

async fn assert_resize_screen_and_interrupt(
    harness: &Harness,
    ctx: &ToolContext,
    job_id: JobId,
) -> R {
    let _ = manage(
        harness,
        ctx,
        JobAction::Resize {
            job_id,
            size: PtySize {
                rows: 35,
                cols: 110,
            },
        },
    )
    .await?;
    let _ = manage(
        harness,
        ctx,
        JobAction::Write {
            job_id,
            payload: TerminalInput::Bytes {
                bytes: b"stty size\n".to_vec(),
            },
        },
    )
    .await?;
    wait_text(harness, ctx, job_id, "35 110").await?;
    write_text(
        harness,
        ctx,
        job_id,
        "printf '\\033[2J\\033[1;1HSCREEN-STATE'\n",
    )
    .await?;
    wait_text(harness, ctx, job_id, "SCREEN-STATE").await?;
    let screen = manage(
        harness,
        ctx,
        JobAction::Read {
            job_id,
            cursor: 0,
            max_bytes: None,
            view: TerminalView::Screen,
        },
    )
    .await?;
    assert!(matches!(
        screen,
        JobResponse::Projection {
            projection: ShellProjection::Screen { contents, rows: 35, cols: 110, .. },
            ..
        } if contents.contains("SCREEN-STATE")
    ));
    write_text(harness, ctx, job_id, "sleep 30; echo NOPE\n").await?;
    tokio::time::sleep(Duration::from_millis(120)).await;
    let _ = manage(harness, ctx, JobAction::Interrupt { job_id }).await?;
    tokio::time::sleep(Duration::from_millis(120)).await;
    write_text(harness, ctx, job_id, "echo AFTER_INT\n").await?;
    wait_text(harness, ctx, job_id, "AFTER_INT").await?;
    Ok(())
}

#[tokio::test]
async fn pty_disabled_by_default_and_config_validation() -> R {
    for bad in [
        "[pty]\nunknown = true\n",
        "[pty]\ndefault_rows = 100\nmax_rows = 50\n",
        "[pty]\ndefault_cols = 100\nmax_cols = 50\n",
        "[pty]\nmax_write_bytes = 2048\nmax_pending_write_bytes = 1024\n",
        "[output]\nmax_capture_bytes = 1024\nmax_model_bytes = 512\n[pty]\nenabled = true\nmax_read_chunk_bytes = 2048\n",
    ] {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join("config.toml"), bad)?;
        let mut access = TestAccess::new(empty_ops());
        let mut ext = north_shell::extension();
        let ext_dir = ExtensionDirectory::new(dir.path().to_path_buf())?;
        let mut ctx = ExtensionContext::new(ext_dir, &mut access);
        assert!(ext.initialize(&mut ctx).await.is_err(), "accepted: {bad}");
    }
    let mut harness = init_shell(None).await?;
    let res = call_tool(
        &harness,
        "shell",
        &ToolContext::new(),
        serde_json::json!({ "script": "echo no", "mode": "pty" }),
    )
    .await;
    assert!(res.is_err(), "PTY must fail explicitly when disabled");
    harness.ext.shutdown().await?;
    // C8.1-R07: traditional pipe config with max_capture_bytes < 64 KiB stays valid when PTY is off.
    let mut small_pipe = init_shell(Some(
        "[output]\nmax_capture_bytes = 1024\nmax_model_bytes = 512\n",
    ))
    .await?;
    let out = call_tool(
        &small_pipe,
        "shell",
        &ToolContext::new(),
        serde_json::json!({ "script": "echo small-ok" }),
    )
    .await?;
    assert!(!out.is_error);
    small_pipe.ext.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn pty_interactive_lifecycle_resize_interrupt_screen_and_wait_cancel() -> R {
    let mut harness = init_shell(Some(PTY_CFG)).await?;
    let ctx = ToolContext::new().with_correlation(CorrelationId::new());
    let started = call_tool(
        &harness,
        "shell",
        &ctx,
        serde_json::json!({ "script": "exec sh -i", "mode": "pty", "detach": true }),
    )
    .await?;
    let job_id = JobId::from_str(&job_id_of(&started)?)?;
    let status = manage(&harness, &ctx, JobAction::Status { job_id }).await?;
    assert!(matches!(status, JobResponse::Job(v) if v.mode == ShellMode::Pty));

    write_text(&harness, &ctx, job_id, "test -t 0 && echo PTY_LIVE\n").await?;
    wait_text(&harness, &ctx, job_id, "PTY_LIVE").await?;
    assert_wait_output_cancellable(&harness, &ctx, job_id).await?;
    assert_resize_screen_and_interrupt(&harness, &ctx, job_id).await?;

    let _ = manage(
        &harness,
        &ctx,
        JobAction::SendKey {
            job_id,
            key: ShellControlKey::CtrlD,
        },
    )
    .await?;
    let done = manage(
        &harness,
        &ctx,
        JobAction::Wait {
            job_id,
            timeout_ms: Some(5000),
        },
    )
    .await?;
    assert!(matches!(done, JobResponse::Job(v) if v.phase == JobPhase::Finished));
    let retained = manage(
        &harness,
        &ctx,
        JobAction::Read {
            job_id,
            cursor: 0,
            max_bytes: None,
            view: TerminalView::Text,
        },
    )
    .await?;
    assert!(matches!(
        retained,
        JobResponse::Projection {
            projection: ShellProjection::Text { eof: true, .. },
            ..
        }
    ));
    harness.ext.shutdown().await?;
    Ok(())
}
