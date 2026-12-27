//! Real composed-daemon witnesses W02, W03, W04, W05, W08, W09, and W10.
use super::loop_client::{
    MediaSourceInput, PartInput, attach, await_exec, cancel_exec, connect, connect_with_token,
    observe, reattach, remove_pending, run_multimodal, submit,
};
use super::loop_e2e::entries;
use super::support::R;
use norte_core::Part;
use north_agent_loop::InputId;
use north_conversations::MessageProvenance;
use north_extension_api::ExtensionId;
use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};

async fn wait_file(path: &Path) -> R {
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(10))
        .ok_or("deadline")?;
    while !path.is_file() {
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for {}", path.display()).into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Ok(())
}

/// Exercise streaming, reconciliation, cancellation, multimodal input and steering.
#[allow(
    clippy::too_many_lines,
    reason = "sequential real-daemon acceptance suite sharing one live northd instance"
)]
pub(super) async fn run_primary_witnesses(
    address: SocketAddr,
    conversations: &Path,
    tool_dir: &Path,
    conv_a: &str,
    conv_b: &str,
    conv_rec: &str,
) -> R {
    // W10: invalid bearer token rejected at daemon transport boundary.
    assert!(
        connect_with_token(address, "wrong-bearer-token")
            .await
            .is_err()
    );

    // W02 + C7-R14 + C7-R10 + C7-R05: submit, disconnect client 1 while active,
    // reconnect client 2, observe + await, reconcile same InputId with fresh
    // InvocationId, reject conflicting InputId.
    let w02_input = InputId::generate().to_string();
    let mut c1 = connect(address).await?;
    let b1 = attach(&mut c1).await?;
    let rec = submit(
        &mut c1,
        &b1,
        conv_b,
        "w02-stream",
        Some("submit"),
        Some("wake-if-idle"),
        Some(&w02_input),
    )
    .await?;
    assert_eq!(rec.disposition, "started");
    let w02_exec = rec.execution.ok_or("w02 execution")?;
    c1.shutdown().await?;

    let mut c2 = connect(address).await?;
    let b2 = reattach(&mut c2, &b1.session).await?;
    let w02_done = await_exec(&mut c2, &b2, &w02_exec).await?;
    assert_eq!(w02_done.termination, "completed");
    let w02_page = observe(&mut c2, &b2, &w02_exec).await?;
    assert!(
        w02_page
            .events
            .iter()
            .any(|e| e.event == "provisional-text-delta" && e.index == Some(1))
    );
    let dup = submit(
        &mut c2,
        &b2,
        conv_b,
        "w02-stream",
        Some("submit"),
        Some("wake-if-idle"),
        Some(&w02_input),
    )
    .await?;
    assert_eq!(dup.disposition, "duplicate-committed");
    assert!(
        submit(
            &mut c2,
            &b2,
            conv_b,
            "w02-conflict",
            Some("submit"),
            Some("wake-if-idle"),
            Some(&w02_input),
        )
        .await
        .is_err(),
        "conflicting InputId must be rejected"
    );

    let id = InputId::generate().to_string();
    let repeat = "w03-slow-stream";
    let w03 = submit(&mut c2, &b2, conv_b, repeat, None, None, Some(&id)).await?;
    let w03_exec = w03.execution.ok_or("w03 execution")?;
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(10))
        .ok_or("deadline")?;
    loop {
        let page = observe(&mut c2, &b2, &w03_exec).await?;
        if page
            .events
            .iter()
            .any(|e| e.event == "provisional-text-delta")
        {
            break;
        }
        if Instant::now() >= deadline {
            return Err("w03 never started streaming".into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let active = submit(&mut c2, &b2, conv_b, repeat, None, None, Some(&id)).await?;
    assert_eq!(active.disposition, "duplicate-active");
    assert_eq!(active.execution.as_ref(), Some(&w03_exec));
    assert_eq!(
        cancel_exec(&mut c2, &b2, &w03_exec).await?.status,
        "signalled"
    );
    assert!(await_exec(&mut c2, &b2, &w03_exec).await.is_err());
    let w03_after = cancel_exec(&mut c2, &b2, &w03_exec).await?;
    assert_eq!(w03_after.status, "already-terminal");
    assert_eq!(w03_after.termination.as_deref(), Some("cancelled"));
    let w03_obs = observe(&mut c2, &b2, &w03_exec).await?;
    assert_eq!(w03_obs.phase, "terminal");
    assert_eq!(w03_obs.total.input_tokens, Some(9));
    assert!(w03_obs.events.iter().any(|e| e.event == "usage-updated"
        && e.total.as_ref().is_some_and(|t| t.output_tokens == Some(2))));
    let partial = entries(conversations, conv_b)?
        .pop()
        .ok_or("missing interrupted message")?;
    assert_eq!(partial.message.text(), "holding");
    assert_eq!(partial.provenance, MessageProvenance::Model);

    // W04 + C7-R01 + C7-R02: cancel during active tool preserves completed real
    // output and immediately settles unstarted second call as error without running it.
    let w04 = submit(&mut c2, &b2, conv_b, "w04-cancel-tool", None, None, None).await?;
    let w04_exec = w04.execution.ok_or("w04 execution")?;
    wait_file(&tool_dir.join("w04_started.txt")).await?;
    assert_eq!(
        cancel_exec(&mut c2, &b2, &w04_exec).await?.status,
        "signalled"
    );
    let w04_done = await_exec(&mut c2, &b2, &w04_exec).await?;
    assert_eq!(w04_done.termination, "cancelled");
    assert_eq!(w04_done.tool_calls, 1);
    assert!(!tool_dir.join("w04_never_run.txt").exists());
    let page = observe(&mut c2, &b2, &w04_exec).await?;
    page.check_tool_batch()?;
    let b_entries = entries(conversations, conv_b)?;
    let tool_ext = MessageProvenance::Extension(ExtensionId::new("example.tool-provider-a")?);
    let loop_ext = MessageProvenance::Extension(ExtensionId::new("north.agent-loop")?);
    assert!(b_entries.iter().any(|e| {
        e.provenance == tool_ext
            && e.message.parts.iter().any(|p| {
                matches!(
                    p,
                    Part::ToolResult(r)
                        if !r.is_error
                            && r.parts
                                .iter()
                                .any(|c| matches!(c, Part::Text(t) if t.text == "completed-real-output"))
                )
            })
    }));
    assert!(b_entries.iter().any(|e| {
        e.provenance == loop_ext
            && e.message
                .parts
                .iter()
                .any(|p| matches!(p, Part::ToolResult(r) if r.is_error))
    }));

    // W05 + C7-R08: typed `parts` RAEP input + invalid base64 rejection, steer
    // during tool, remove-pending, and interrupt (inline PNG tested on conv_rec).
    let text_parts = [PartInput::Text {
        text: "w05-parts-text",
    }];
    assert_eq!(
        run_multimodal(&mut c2, &b2, conv_b, &text_parts)
            .await?
            .termination,
        "completed"
    );
    assert!(
        run_multimodal(
            &mut c2,
            &b2,
            conv_b,
            &[PartInput::Media {
                kind: "image",
                mime: "image/png",
                source: MediaSourceInput::Inline {
                    data_base64: "!!!bad",
                },
            }],
        )
        .await
        .is_err()
    );

    let w05 = submit(&mut c2, &b2, conv_b, "w05-steer-tool", None, None, None).await?;
    let w05_exec = w05.execution.ok_or("w05 exec")?;
    wait_file(&tool_dir.join("w05_started.txt")).await?;
    let steered = submit(
        &mut c2,
        &b2,
        conv_b,
        "w05-steered",
        Some("steer"),
        Some("wake-if-idle"),
        None,
    )
    .await?;
    assert_eq!(steered.disposition, "steered");
    let removable = submit(
        &mut c2,
        &b2,
        conv_b,
        "w05-remove-me",
        Some("enqueue"),
        Some("none"),
        None,
    )
    .await?;
    assert_eq!(
        remove_pending(&mut c2, &b2, conv_b, &removable.input_id)
            .await?
            .status,
        "removed"
    );
    let w05_done = await_exec(&mut c2, &b2, &w05_exec).await?;
    assert_eq!(w05_done.termination, "completed");

    let w05_int_target = submit(&mut c2, &b2, conv_b, "w03-slow-stream", None, None, None).await?;
    let w05_target_exec = w05_int_target.execution.ok_or("target")?;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let interrupted = submit(
        &mut c2,
        &b2,
        conv_b,
        "w05-replacement",
        Some("interrupt"),
        Some("wake-if-idle"),
        None,
    )
    .await?;
    assert_eq!(interrupted.disposition, "interrupting");
    assert_eq!(
        interrupted.cancelling.as_deref(),
        Some(w05_target_exec.as_str())
    );
    let replacement_exec = interrupted.execution.ok_or("replacement")?;
    assert!(await_exec(&mut c2, &b2, &w05_target_exec).await.is_err());
    assert_eq!(
        await_exec(&mut c2, &b2, &replacement_exec)
            .await?
            .termination,
        "completed"
    );

    super::witness_suite_ext::run_retries_and_recovery(
        &mut c2,
        &b2,
        conversations,
        tool_dir,
        conv_a,
        conv_rec,
    )
    .await?;
    c2.shutdown().await?;
    Ok(())
}
