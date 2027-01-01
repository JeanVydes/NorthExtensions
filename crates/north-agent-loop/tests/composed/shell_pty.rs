//! Real composed-daemon PTY witnesses: idempotent RAEP write (PTY-18),
//! resize/screen (PTY-05/06), Ctrl+C interrupt (PTY-07), reconnect (PTY-10/20),
//! and terminal completion notification in Conversations (PTY-17).

use super::shell_client::{
    JobResponseWire, ProjectionWire, PtySizeWire, ShellInput, TerminalPayload, call_shell_op,
    call_shell_op_with_id, decode_response,
};
use super::shell_pty_ops::{read_until, write_pty};
use super::shell_wait::wait_for_shell_note;
use super::{loop_client, support};
use north_domain::NorthDomain;
use north_domain::{Attachment, InvocationId, ResourceRef};
use north_extension_host::InstanceRoot;
use raep_client::Client;
use raep_net::NetworkCarrier;
use std::net::SocketAddr;
use std::time::Duration;
use support::R;

pub(super) async fn verify_pty_over_raep_and_reconnect(
    address: SocketAddr,
    instance: &InstanceRoot,
    conversation: &str,
) -> R {
    let mut client = loop_client::connect(address).await?;
    let binding = loop_client::attach(&mut client).await?;
    let sess = ResourceRef::Session(binding.session.clone());
    for _ in 0..80 {
        if loop_client::active(&mut client, &binding, conversation)
            .await?
            .execution
            .is_none()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let started = loop_client::invoke(&mut client, &binding, conversation, "shell-pty")
        .await
        .map_err(|e| format!("shell-pty invoke failed: {e}"))?;
    assert_eq!(started.termination, "completed");

    let JobResponseWire::List { jobs } = decode_response(
        call_shell_op(
            &mut client,
            &binding,
            "north.shell.query",
            sess,
            ShellInput::List { limit: Some(8) },
        )
        .await?,
    )?
    else {
        return Err("expected list".into());
    };
    let job_id = jobs
        .iter()
        .find(|j| j.mode == "pty" && j.phase == "running_detached")
        .ok_or("missing running detached PTY job")?
        .job_id
        .clone();

    let cursor = verify_idempotency_resize_and_screen(&mut client, &binding, &job_id).await?;
    let session = binding.session.clone();
    client.shutdown().await?;
    verify_reconnect_interrupt_and_notify(
        address,
        instance,
        conversation,
        &session,
        &job_id,
        cursor,
    )
    .await
}

async fn verify_idempotency_resize_and_screen(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    job_id: &str,
) -> R<u64> {
    let sess = ResourceRef::Session(binding.session.clone());
    let mut cursor = 0_u64;
    // PTY-18: send identical InvocationId twice, then a sentinel AFTER a delay
    // so a delayed duplicate write cannot slip past an early read break.
    let write_id = InvocationId::generate();
    for _ in 0..2 {
        let resp = decode_response(
            call_shell_op_with_id(
                client,
                binding,
                write_id.clone(),
                "north.shell.jobs",
                sess.clone(),
                ShellInput::Write {
                    job_id,
                    payload: TerminalPayload::Text {
                        text: "echo IDEMP_MARKER:$((IDEMP_N=IDEMP_N+1))\n",
                    },
                },
            )
            .await?,
        )?;
        assert!(matches!(resp, JobResponseWire::Control { .. }));
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
    write_pty(client, binding, job_id, "echo IDEMP_SENTINEL\n").await?;
    let seen = read_until(client, binding, job_id, &mut cursor, "IDEMP_SENTINEL").await?;
    assert!(
        seen.contains("IDEMP_MARKER:1"),
        "missing first write: {seen}"
    );
    assert!(
        !seen.contains("IDEMP_MARKER:2"),
        "duplicate write executed twice: {seen}"
    );

    // PTY-05 / PTY-06: resize and match dynamically formatted screen text
    // (cannot match the literal echoed command string).
    let _ = decode_response(
        call_shell_op(
            client,
            binding,
            "north.shell.jobs",
            sess.clone(),
            ShellInput::Resize {
                job_id,
                size: PtySizeWire { rows: 32, cols: 96 },
            },
        )
        .await?,
    )?;
    write_pty(client, binding, job_id, "stty size\n").await?;
    read_until(client, binding, job_id, &mut cursor, "32 96").await?;
    write_pty(
        client,
        binding,
        job_id,
        "printf '\\033[2J\\033[1;1HSCREEN_%s_OK\\n' RENDERED\n",
    )
    .await?;
    read_until(client, binding, job_id, &mut cursor, "SCREEN_RENDERED_OK").await?;
    let screen = decode_response(
        call_shell_op(
            client,
            binding,
            "north.shell.query",
            sess,
            ShellInput::Read {
                job_id,
                cursor: 0,
                view: "screen",
            },
        )
        .await?,
    )?;
    assert!(matches!(
        screen,
        JobResponseWire::Projection {
            projection: ProjectionWire::Screen { contents, rows: 32, cols: 96 }
        } if contents.contains("SCREEN_RENDERED_OK")
    ));
    Ok(cursor)
}

async fn verify_reconnect_interrupt_and_notify(
    address: SocketAddr,
    instance: &InstanceRoot,
    conversation: &str,
    session: &north_domain::SessionId,
    job_id: &str,
    mut cursor: u64,
) -> R {
    // Foreign session must NOT be able to read or control this PTY job.
    let mut foreign = loop_client::connect(address).await?;
    let foreign_binding = loop_client::attach(&mut foreign).await?;
    let foreign_sess = ResourceRef::Session(foreign_binding.session.clone());
    let denied = call_shell_op(
        &mut foreign,
        &foreign_binding,
        "north.shell.jobs",
        foreign_sess,
        ShellInput::Interrupt { job_id },
    )
    .await?;
    assert!(!matches!(
        denied,
        north_domain::Response::Invoked(north_domain::InvocationOutcome::Returned(_))
    ));
    foreign.shutdown().await?;

    // PTY-10 / PTY-20: new RAEP client reattaching to the SAME session interacts with the PTY job.
    let mut client2 = loop_client::connect(address).await?;
    let binding2 = loop_client::reattach(&mut client2, session).await?;
    let sess2 = ResourceRef::Session(binding2.session.clone());
    // PTY-07: Ctrl+C stops foreground sleep without killing the shell.
    // Split the sentinel word via printf so PTY echo never matches it.
    write_pty(
        &mut client2,
        &binding2,
        job_id,
        "sleep 30; printf 'SHOULD_%s\\n' NOT_RUN\n",
    )
    .await?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let _ = decode_response(
        call_shell_op(
            &mut client2,
            &binding2,
            "north.shell.jobs",
            sess2.clone(),
            ShellInput::Interrupt { job_id },
        )
        .await?,
    )?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    write_pty(&mut client2, &binding2, job_id, "echo AFTER_CTRL_C\n").await?;
    let after = read_until(&mut client2, &binding2, job_id, &mut cursor, "AFTER_CTRL_C").await?;
    assert!(
        !after.contains("SHOULD_NOT_RUN"),
        "Ctrl+C did not interrupt sleep: {after}"
    );
    let _ = decode_response(
        call_shell_op(
            &mut client2,
            &binding2,
            "north.shell.jobs",
            sess2.clone(),
            ShellInput::SendKey {
                job_id,
                key: "ctrl_d",
            },
        )
        .await?,
    )?;
    let done = decode_response(
        call_shell_op(
            &mut client2,
            &binding2,
            "north.shell.jobs",
            sess2,
            ShellInput::Wait {
                job_id,
                timeout_ms: 5000,
            },
        )
        .await?,
    )?;
    assert!(matches!(done, JobResponseWire::Job(j) if j.phase == "finished"));
    // PTY-17: completion notification reaches Conversations with authentic provenance.
    let notified = wait_for_shell_note(instance, conversation, job_id).await?;
    assert!(
        notified,
        "PTY completion notification missing from Conversations"
    );
    client2.shutdown().await?;
    Ok(())
}
