//! Real composed-daemon PTY witnesses: idempotent RAEP write (PTY-18),
//! resize/screen (PTY-05/06), interrupt (PTY-07), reconnect (PTY-10/20),
//! and terminal completion notification (PTY-17).

use super::shell_client::{
    JobResponseWire, ProjectionWire, PtySizeWire, ShellInput, TerminalPayload, call_shell_op,
    call_shell_op_with_id, decode_response,
};
use super::{loop_client, support};
use raep_client::Client;
use raep_net::NetworkCarrier;
use raep_types::{Attachment, InvocationId, ResourceRef};
use std::net::SocketAddr;
use std::time::Duration;
use support::R;

async fn wait_pty_text(
    client: &mut Client<NetworkCarrier>,
    binding: &Attachment,
    job_id: &str,
    needle: &str,
) -> R<String> {
    let sess = ResourceRef::Session(binding.session.clone());
    let mut cursor = 0_u64;
    let mut acc = String::new();
    for _ in 0..40 {
        let resp = decode_response(
            call_shell_op(
                client,
                binding,
                "north.shell.query",
                sess.clone(),
                ShellInput::Read {
                    job_id,
                    cursor,
                    view: "text",
                },
            )
            .await?,
        )?;
        if let JobResponseWire::Projection {
            projection: ProjectionWire::Text { text, next_cursor },
        } = resp
        {
            acc.push_str(&text);
            cursor = next_cursor;
            if acc.contains(needle) {
                return Ok(acc);
            }
        }
        let _ = call_shell_op(
            client,
            binding,
            "north.shell.jobs",
            sess.clone(),
            ShellInput::WaitOutput {
                job_id,
                cursor,
                timeout_ms: 100,
            },
        )
        .await?;
    }
    Err(format!("timed out waiting for `{needle}`; saw `{acc}`").into())
}

pub(super) async fn verify_pty_over_raep_and_reconnect(
    address: SocketAddr,
    conversation: &str,
) -> R {
    let mut client = loop_client::connect(address).await?;
    let binding = loop_client::attach(&mut client).await?;
    let sess = ResourceRef::Session(binding.session.clone());

    // Ensure conversation is idle before starting PTY turn.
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

    let listed = decode_response(
        call_shell_op(
            &mut client,
            &binding,
            "north.shell.query",
            sess.clone(),
            ShellInput::List { limit: Some(8) },
        )
        .await?,
    )?;
    let JobResponseWire::List { jobs } = listed else {
        return Err("expected list".into());
    };
    let job_id = jobs
        .iter()
        .find(|j| j.mode == "pty" && j.phase == "running_detached")
        .ok_or("missing running detached PTY job")?
        .job_id
        .clone();

    verify_idempotent_write_and_screen(&mut client, &binding, &job_id).await?;
    client.shutdown().await?;
    verify_reconnect_and_finish(address, &job_id).await
}

async fn verify_idempotent_write_and_screen(
    client: &mut Client<NetworkCarrier>,
    binding: &Attachment,
    job_id: &str,
) -> R {
    let sess = ResourceRef::Session(binding.session.clone());
    // PTY-18: identical InvocationId repeated twice must execute the write once.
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
    let seen = wait_pty_text(client, binding, job_id, "IDEMP_MARKER:1").await?;
    assert!(
        !seen.contains("IDEMP_MARKER:2"),
        "duplicate write executed twice: {seen}"
    );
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
    let _ = decode_response(
        call_shell_op(
            client,
            binding,
            "north.shell.jobs",
            sess.clone(),
            ShellInput::Write {
                job_id,
                payload: TerminalPayload::Text {
                    text: "printf '\\033[2J\\033[1;1HRAEP-SCREEN'\n",
                },
            },
        )
        .await?,
    )?;
    wait_pty_text(client, binding, job_id, "RAEP-SCREEN").await?;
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
        } if contents.contains("RAEP-SCREEN")
    ));
    Ok(())
}

async fn verify_reconnect_and_finish(address: SocketAddr, job_id: &str) -> R {
    // PTY-10 / PTY-20: brand-new RAEP client & session interacts with same PTY job.
    let mut client2 = loop_client::connect(address).await?;
    let binding2 = loop_client::attach(&mut client2).await?;
    let sess2 = ResourceRef::Session(binding2.session.clone());
    let _ = decode_response(
        call_shell_op(
            &mut client2,
            &binding2,
            "north.shell.jobs",
            sess2.clone(),
            ShellInput::Write {
                job_id,
                payload: TerminalPayload::Text {
                    text: "echo RECONNECT_PTY_OK\n",
                },
            },
        )
        .await?,
    )?;
    wait_pty_text(&mut client2, &binding2, job_id, "RECONNECT_PTY_OK").await?;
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
    client2.shutdown().await?;
    Ok(())
}
