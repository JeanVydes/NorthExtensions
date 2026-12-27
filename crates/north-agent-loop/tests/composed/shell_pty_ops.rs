//! Low-level typed RAEP PTY helpers shared by `composed/shell_pty.rs`.

use super::shell_client::{
    JobResponseWire, ProjectionWire, ShellInput, TerminalPayload, call_shell_op, decode_response,
};
use super::support::R;
use north_domain::NorthDomain;
use north_domain::{Attachment, ResourceRef};
use raep_client::Client;
use raep_net::NetworkCarrier;

pub(super) async fn read_until(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    job_id: &str,
    cursor: &mut u64,
    needle: &str,
) -> R<String> {
    let sess = ResourceRef::Session(binding.session.clone());
    let mut acc = String::new();
    for _ in 0..60 {
        let resp = decode_response(
            call_shell_op(
                client,
                binding,
                "north.shell.query",
                sess.clone(),
                ShellInput::Read {
                    job_id,
                    cursor: *cursor,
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
            *cursor = next_cursor;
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
                cursor: *cursor,
                timeout_ms: 100,
            },
        )
        .await?;
    }
    Err(format!("timed out waiting for `{needle}`; saw `{acc}`").into())
}

pub(super) async fn write_pty(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    job_id: &str,
    text: &str,
) -> R {
    let sess = ResourceRef::Session(binding.session.clone());
    let resp = decode_response(
        call_shell_op(
            client,
            binding,
            "north.shell.jobs",
            sess,
            ShellInput::Write {
                job_id,
                payload: TerminalPayload::Text { text },
            },
        )
        .await?,
    )?;
    assert!(matches!(resp, JobResponseWire::Control { .. }));
    Ok(())
}
