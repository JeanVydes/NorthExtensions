//! Real composed-daemon witness tests for `north-shell` (discovery, W09, W01, W11, W02, W04).

use super::shell_client::{
    JobResponseWire, ShellInput, call_shell_op, decode_response, exchange, install_shell_daemon,
};
use super::shell_wait::{wait_for_shell_note, wait_for_startup_turn};
use super::{daemon, loop_client, loop_setup, support};
use north_domain::NorthDomain;
use north_domain::{
    Attachment, DiscoverRequest, InvocationOutcome, Request, ResourceRef, Response, SideEffect,
};
use north_extension_api::ExtensionId;
use north_extension_host::{InstanceRoot, artifact, lockfile};
use raep_client::Client;
use raep_net::NetworkCarrier;
use std::path::Path;
use std::time::Duration;
use support::R;

pub(super) async fn run_witnesses(
    dir: &Path,
    repo: &Path,
    rev: &str,
    instance: &InstanceRoot,
    config_path: &Path,
) -> R {
    let witness = loop_setup::Witness::start(dir)?;
    install_shell_daemon(repo, rev, instance, config_path, &witness)?;
    let lock = lockfile::load(&instance.lockfile())?;
    let digest = lock.artifact().ok_or("artifact")?.digest();
    let executable = artifact::path_for(instance, lock.composition(), digest);
    let mut process = daemon::spawn(&executable, config_path)?;
    let address = process.ready_address()?;
    let consumer = instance.extension_dir(&ExtensionId::new("example.loop-consumer")?);
    let conversation = std::fs::read_to_string(consumer.join("conversation.txt"))?;
    wait_for_startup_turn(instance).await?;

    let res = async {
        let mut client = loop_client::connect(address).await?;
        let binding = verify_discovery_and_attach(&mut client).await?;
        verify_foreground_and_queries(&mut client, &binding, address, &conversation).await?;
        let bg = loop_client::invoke(&mut client, &binding, &conversation, "shell-bg-wake")
            .await
            .map_err(|e| format!("W02 bg failed: {e}"))?;
        assert_eq!(bg.termination, "completed");
        client.shutdown().await?;

        let mut client2 = loop_client::connect(address).await?;
        let binding2 = loop_client::attach(&mut client2).await?;
        verify_reconnect_and_wake(&mut client2, &binding2, instance, &conversation).await?;
        verify_hot_detach_and_cancel(&mut client2, &binding2, instance, &conversation).await?;
        client2.shutdown().await?;
        super::shell_pty::verify_pty_over_raep_and_reconnect(address, instance, &conversation).await
    }
    .await;
    if let Err(err) = res {
        let logs = process.drain_stderr();
        let transcript = std::fs::read_to_string(dir.join("requests.jsonl")).unwrap_or_default();
        return Err(format!(
            "{err}\n--- daemon stderr ---\n{logs}\n--- requests.jsonl ---\n{transcript}"
        )
        .into());
    }
    assert!(process.terminate()?.success());
    Ok(())
}

async fn verify_discovery_and_attach(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
) -> R<Attachment> {
    let Response::Discovery(catalog) =
        exchange(client, Request::Discover(DiscoverRequest {})).await?
    else {
        return Err("missing discovery".into());
    };
    assert!(catalog.operations.iter().any(|op| {
        op.id.name.as_str() == "north.shell.query" && op.side_effect == SideEffect::ReadOnly
    }));
    assert!(catalog.operations.iter().any(|op| {
        op.id.name.as_str() == "north.shell.jobs" && op.side_effect == SideEffect::Mutating
    }));
    loop_client::attach(client).await
}

async fn verify_foreground_and_queries(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    address: std::net::SocketAddr,
    conversation: &str,
) -> R {
    // W09: Server-scoped invocation on a session attachment is denied.
    let denied = call_shell_op(
        client,
        binding,
        "north.shell.query",
        ResourceRef::Server,
        ShellInput::List { limit: None },
    )
    .await?;
    assert!(!matches!(
        denied,
        Response::Invoked(InvocationOutcome::Returned(_))
    ));

    // W01: Foreground shell call settles with job_id and output.
    let fg = loop_client::invoke(client, binding, conversation, "shell-fg")
        .await
        .map_err(|e| format!("W01 fg failed: {e}"))?;
    assert_eq!(fg.termination, "completed");
    assert_eq!((fg.inferences, fg.tool_calls), (2, 1));

    // W11: 160 read-only queries across two sessions never exhaust Memory's MAX_EXECUTIONS (128).
    // Each session stays under RAEP 90440d05's receipts_per_session = 128 cap.
    let sess = ResourceRef::Session(binding.session.clone());
    for i in 0..80_usize {
        let resp = decode_response(
            call_shell_op(
                client,
                binding,
                "north.shell.query",
                sess.clone(),
                ShellInput::List { limit: Some(8) },
            )
            .await?,
        )
        .map_err(|e| format!("W11 sess1 iter {i} failed: {e}"))?;
        assert!(matches!(resp, JobResponseWire::List { jobs } if !jobs.is_empty()));
    }
    let mut extra_client = loop_client::connect(address).await?;
    let extra_binding = loop_client::attach(&mut extra_client).await?;
    let extra_sess = ResourceRef::Session(extra_binding.session.clone());
    for i in 0..80_usize {
        let resp = decode_response(
            call_shell_op(
                &mut extra_client,
                &extra_binding,
                "north.shell.query",
                extra_sess.clone(),
                ShellInput::List { limit: Some(8) },
            )
            .await?,
        )
        .map_err(|e| format!("W11 sess2 iter {i} failed: {e}"))?;
        assert!(matches!(resp, JobResponseWire::List { jobs } if !jobs.is_empty()));
    }
    extra_client.shutdown().await?;
    Ok(())
}

async fn verify_reconnect_and_wake(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    instance: &InstanceRoot,
    conversation: &str,
) -> R {
    let sess = ResourceRef::Session(binding.session.clone());
    let listed = decode_response(
        call_shell_op(
            client,
            binding,
            "north.shell.query",
            sess.clone(),
            ShellInput::List { limit: Some(4) },
        )
        .await?,
    )?;
    let JobResponseWire::List { jobs } = listed else {
        return Err("expected list".into());
    };
    let bg_id = jobs
        .iter()
        .find(|j| j.detached)
        .ok_or("missing detached job after reconnect")?
        .job_id
        .clone();

    let woke = wait_for_shell_note(instance, conversation, "bg-wake-ok").await?;
    assert!(
        woke,
        "background shell completion did not wake idle conversation"
    );

    let status = decode_response(
        call_shell_op(
            client,
            binding,
            "north.shell.query",
            sess,
            ShellInput::Status { job_id: &bg_id },
        )
        .await?,
    )?;
    assert!(matches!(
        status,
        JobResponseWire::Job(job) if job.phase == "finished" && job.detached
    ));
    Ok(())
}

async fn verify_hot_detach_and_cancel(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    instance: &InstanceRoot,
    conversation: &str,
) -> R {
    for _ in 0..80 {
        if loop_client::active(client, binding, conversation)
            .await?
            .execution
            .is_none()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let _ = loop_client::submit(
        client,
        binding,
        conversation,
        "shell-long-fg",
        None,
        None,
        None,
    )
    .await
    .map_err(|e| format!("W04 submit failed: {e}"))?;
    let sess = ResourceRef::Session(binding.session.clone());
    let mut long_id = None;
    for _ in 0..60 {
        let listed = decode_response(
            call_shell_op(
                client,
                binding,
                "north.shell.query",
                sess.clone(),
                ShellInput::List { limit: Some(4) },
            )
            .await?,
        )?;
        if let JobResponseWire::List { jobs } = listed
            && let Some(job) = jobs.iter().find(|j| j.phase == "running_attached")
        {
            long_id = Some(job.job_id.clone());
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let long_id = long_id.ok_or("long attached job did not appear")?;
    let detached = decode_response(
        call_shell_op(
            client,
            binding,
            "north.shell.jobs",
            sess.clone(),
            ShellInput::Detach { job_id: &long_id },
        )
        .await?,
    )?;
    assert!(matches!(detached, JobResponseWire::Detach { outcome } if outcome == "detached"));
    let cancelled = decode_response(
        call_shell_op(
            client,
            binding,
            "north.shell.jobs",
            sess.clone(),
            ShellInput::Cancel { job_id: &long_id },
        )
        .await?,
    )?;
    assert!(matches!(cancelled, JobResponseWire::Cancel { outcome } if outcome == "signalled"));
    // W05: verify physical termination (phase == "finished"), not just signalled.
    let mut terminated = false;
    for _ in 0..80 {
        let status = decode_response(
            call_shell_op(
                client,
                binding,
                "north.shell.query",
                sess.clone(),
                ShellInput::Status { job_id: &long_id },
            )
            .await?,
        )?;
        if matches!(status, JobResponseWire::Job(job) if job.phase == "finished") {
            terminated = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        terminated,
        "cancelled shell job did not reach finished state"
    );
    // Wait for the hot-detached job's completion notification to commit before
    // the next test invokes a fresh turn, eliminating the notification/invoke race.
    let notified = wait_for_shell_note(instance, conversation, &long_id).await?;
    assert!(
        notified,
        "hot-detached cancelled job did not deliver completion notification"
    );
    Ok(())
}
