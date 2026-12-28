//! Real composed-daemon witnesses W06 (external input + authority), W07
//! (single-permit round-robin fairness), W11 (active SIGTERM shutdown), and
//! W12 (bounded pending queue & byte-bounded observation gap).
use super::daemon;
use super::loop_client::{
    MediaSourceInput, PartInput, active, attach, await_exec, cancel_exec, connect, invoke, observe,
    run_multimodal, submit, wait_streaming,
};
use super::loop_e2e::entries;
use super::support::{R, write};
use norte_core::{MediaKind, MediaSource, Part, Role};
use north_agent_loop::InputId;
use north_conversations::MessageProvenance;
use north_domain::NorthDomain;
use north_extension_api::ExtensionId;
use north_extension_host::InstanceRoot;
use raep_client::Client;
use raep_net::NetworkCarrier;
use raep_types::Attachment;
use std::path::Path;
use std::time::{Duration, Instant};

/// W08 (transient HTTP 503 retry + usage + permanent quota no-retry) and W09
/// (pre-seeded orphaned tool-call recovery without re-executing the tool).
pub(super) async fn run_retries_and_recovery(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    conversations: &Path,
    tool_dir: &Path,
    conv_a: &str,
    conv_rec: &str,
) -> R {
    let w08_ok = invoke(client, binding, conv_a, "w08-retry-then-ok").await?;
    assert_eq!(w08_ok.termination, "completed");
    assert_eq!(w08_ok.input_tokens, Some(11));
    assert!(w08_ok.attempts.len() >= 2);
    assert!(w08_ok.attempts.iter().any(|a| a.status == "failed"));
    assert!(
        invoke(client, binding, conv_a, "w08-quota-fail")
            .await
            .is_err()
    );

    let w09 = invoke(client, binding, conv_rec, "w09-after-crash").await?;
    assert_eq!(w09.termination, "completed");
    assert!(!tool_dir.join("w04_never_run.txt").exists());
    let loop_ext = MessageProvenance::Extension {
        extension: ExtensionId::new("north.agent-loop")?,
        visibility: north_conversations::ExtensionVisibility::Internal,
    };
    let rec_entries = entries(conversations, conv_rec)?;
    assert!(rec_entries.iter().any(|e| {
        e.provenance == loop_ext
            && e.message
                .parts
                .iter()
                .any(|p| matches!(p, Part::ToolResult(r) if r.is_error))
    }));

    // C7-R08: multimodal RAEP input (text + inline base64 PNG) decodes and
    // persists native Part::Media verbatim with MessageProvenance::User.
    let mm_parts = [
        PartInput::Text { text: "w05-mm" },
        PartInput::Media {
            kind: "image",
            mime: "image/png",
            source: MediaSourceInput::Inline {
                data_base64: "iVBORw==",
            },
        },
    ];
    let _ = run_multimodal(client, binding, conv_rec, &mm_parts).await;
    let rec_entries = entries(conversations, conv_rec)?;
    assert!(rec_entries.iter().any(|e| {
        e.provenance == MessageProvenance::User
            && e.message.role == Role::User
            && e.message.parts.iter().any(|p| matches!(
                p,
                Part::Media(m) if m.kind == MediaKind::Image
                    && matches!(&m.source, MediaSource::Inline(bytes) if bytes == &[0x89, 0x50, 0x4e, 0x47])
            ))
    }));
    Ok(())
}

/// Runs W06, W07, W11, and W12 against a real restarted `northd` configured
/// with strict single-permit fairness, bounded queue, byte-bounded observation,
/// and scoped per-conversation external input authority.
#[allow(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "sequential real-daemon verification of W06, W07, W11, and W12"
)]
pub(super) async fn run_secondary_witnesses(
    executable: &Path,
    config_path: &Path,
    instance: &InstanceRoot,
    conversations: &Path,
    consumer_dir: &Path,
    conv_a: &str,
    conv_b: &str,
    conv_ext: &str,
) -> R {
    let loop_dir = instance.extension_dir(&ExtensionId::new("north.agent-loop")?);
    write(
        &loop_dir.join("config.toml"),
        &format!(
            "[execution]\nmax_concurrent_runs = 1\n[queue]\nmax_pending_per_conversation = 2\nmax_total_pending = 8\n[observation]\nmax_retained_executions = 8\nmax_events_per_execution = 64\nmax_bytes = 512\n[retry]\nmax_retries = 2\nbase_delay_ms = 50\nmax_delay_ms = 200\n[authority]\n[[authority.external_inputs]]\nextension = \"example.loop-consumer\"\nconversations = [\"{conv_ext}\"]\n"
        ),
    )?;
    write(&consumer_dir.join("run_ext_check.txt"), "1")?;

    let mut proc = daemon::spawn(executable, config_path)?;
    let address = proc.ready_address()?;

    // W06 + W10 (C7-R11): unauthorized AgentLoopContract stays denied;
    // ExternalInput denied on conv_a, allowed on conv_ext with authentic provenance!
    assert_eq!(
        std::fs::read_to_string(consumer_dir.join("marker.txt"))?,
        "loop=unauthorized\n"
    );
    assert_eq!(
        std::fs::read_to_string(consumer_dir.join("ext_result.txt"))?,
        "denied=true\ngranted=true\n"
    );
    let mut client = connect(address).await?;
    let binding = attach(&mut client).await?;
    let consumer_prov = MessageProvenance::Extension {
        extension: ExtensionId::new("example.loop-consumer")?,
        visibility: north_conversations::ExtensionVisibility::Internal,
    };
    let ext_deadline = Instant::now()
        .checked_add(Duration::from_secs(10))
        .ok_or("deadline")?;
    loop {
        let ext_entries = entries(conversations, conv_ext)?;
        let has_user = ext_entries
            .iter()
            .any(|e| e.provenance == consumer_prov && e.message.role == Role::User);
        let has_assistant = ext_entries
            .iter()
            .any(|e| e.provenance == MessageProvenance::Model && e.message.role == Role::Assistant);
        if has_user && has_assistant {
            break;
        }
        if Instant::now() >= ext_deadline {
            return Err("w06 external execution did not settle".into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // W12: enqueue so permit handoff from conv_ext never races Capacity; byte ring sets gap=true.
    let w12_input = InputId::generate().to_string();
    let w12_deadline = Instant::now()
        .checked_add(Duration::from_secs(10))
        .ok_or("deadline")?;
    let (burst_exec, committed) = loop {
        let rec = submit(
            &mut client,
            &binding,
            conv_a,
            "w12-burst",
            Some("enqueue"),
            Some("wake-if-idle"),
            Some(&w12_input),
        )
        .await?;
        if let Some(exec) = rec.execution {
            break (exec, rec.disposition == "duplicate-committed");
        }
        if Instant::now() >= w12_deadline {
            return Err("w12 queued burst did not start".into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    if !committed {
        assert_eq!(
            await_exec(&mut client, &binding, &burst_exec)
                .await?
                .termination,
            "completed"
        );
    }
    let burst_page = observe(&mut client, &binding, &burst_exec).await?;
    assert_eq!(burst_page.phase, "terminal");
    assert!(
        burst_page.gap,
        "w12 byte budget must trigger observation gap"
    );

    // W07 + W12: single permit held by conv_a; enqueue 2 on conv_a (3rd rejected
    // by max_pending_per_conversation=2) + enqueue 1 on conv_b; after conv_a
    // cancels, conv_b MUST run BEFORE conv_a's queued work (starvation-free!).
    let hold_a = submit(
        &mut client,
        &binding,
        conv_a,
        "w03-slow-stream",
        None,
        None,
        None,
    )
    .await?;
    let hold_a_exec = hold_a.execution.ok_or("hold_a")?;
    wait_streaming(&mut client, &binding, &hold_a_exec).await?;
    assert_eq!(
        submit(
            &mut client,
            &binding,
            conv_a,
            "w07-a2",
            Some("enqueue"),
            Some("wake-if-idle"),
            None,
        )
        .await?
        .disposition,
        "queued"
    );
    assert_eq!(
        submit(
            &mut client,
            &binding,
            conv_a,
            "w07-a3",
            Some("enqueue"),
            Some("wake-if-idle"),
            None,
        )
        .await?
        .disposition,
        "queued"
    );
    assert!(
        submit(
            &mut client,
            &binding,
            conv_a,
            "w12-overflow",
            Some("enqueue"),
            Some("wake-if-idle"),
            None,
        )
        .await
        .is_err(),
        "w12 pending queue bound must reject overflow"
    );
    assert_eq!(
        submit(
            &mut client,
            &binding,
            conv_b,
            "w03-slow-stream",
            Some("enqueue"),
            Some("wake-if-idle"),
            None,
        )
        .await?
        .disposition,
        "queued"
    );
    assert_eq!(
        cancel_exec(&mut client, &binding, &hold_a_exec)
            .await?
            .status,
        "signalled"
    );
    assert!(
        await_exec(&mut client, &binding, &hold_a_exec)
            .await
            .is_err()
    );

    // W07: conv_b MUST acquire the freed permit next (not conv_a's w07-a2)!
    let rr_deadline = Instant::now()
        .checked_add(Duration::from_secs(10))
        .ok_or("deadline")?;
    let b_exec = loop {
        if let Some(exec) = active(&mut client, &binding, conv_b).await?.execution {
            break exec;
        }
        if Instant::now() >= rr_deadline {
            return Err("w07 conv_b did not receive round-robin turn".into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert!(
        active(&mut client, &binding, conv_a)
            .await?
            .execution
            .is_none()
    );

    // W11: orderly SIGTERM while conv_b is actively streaming -> daemon settles
    // cleanly, exits with success, and leaves valid reopenable JSONL history.
    let _ = observe(&mut client, &binding, &b_exec).await?;
    client.shutdown().await?;
    assert!(
        proc.terminate()?.success(),
        "w11 daemon must exit cleanly on SIGTERM during active execution"
    );
    assert!(entries(conversations, conv_b)?.len() >= 2);
    std::fs::remove_file(consumer_dir.join("run_ext_check.txt"))?;
    std::fs::remove_file(loop_dir.join("config.toml"))?;
    Ok(())
}
