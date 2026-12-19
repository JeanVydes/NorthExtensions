//! Start the Savant fixture, then signal exactly that child after readiness.
#![cfg(target_os = "linux")]
#![expect(
    clippy::disallowed_methods,
    reason = "Cargo supplies the fixture binary path for the post-Ready process test"
)]

use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use std::{error::Error, net::SocketAddr, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::Command,
    time::timeout,
};

const DEADLINE: Duration = Duration::from_secs(10);

async fn exit_after_ready(signal: Signal) -> Result<(), Box<dyn Error>> {
    let mut child = Command::new(std::env::var("CARGO_BIN_EXE_north-savant-smoke")?)
        .env_clear()
        .env("NORTH_AGENT_LISTEN", "127.0.0.1:0")
        .env("NORTH_AGENT_BEARER", "synthetic-local-ingress-token-0000")
        .env("SUBQ_API_KEY", "synthetic-not-a-provider-credential")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;

    let pid = i32::try_from(child.id().ok_or("host exited before readiness")?)?;
    let identity = pidfd_open(
        Pid::from_raw(pid).ok_or("invalid host PID")?,
        PidfdFlags::empty(),
    )?;
    let stderr = child.stderr.take().ok_or("missing host stderr")?;
    let mut diagnostics = BufReader::new(stderr.take(1024));
    let mut ready = String::new();
    timeout(DEADLINE, diagnostics.read_line(&mut ready)).await??;
    let address: SocketAddr = ready
        .strip_prefix("northd: ready http://")
        .and_then(|line| line.strip_suffix('\n'))
        .ok_or("host did not announce readiness")?
        .parse()?;
    assert!(address.ip().is_loopback() && address.port() != 0);
    pidfd_send_signal(identity, signal)?;
    assert!(timeout(DEADLINE, child.wait()).await??.success());
    Ok(())
}

#[tokio::test]
async fn immediate_sigint_after_readiness_exits_cleanly() -> Result<(), Box<dyn Error>> {
    exit_after_ready(Signal::INT).await
}

#[tokio::test]
async fn immediate_sigterm_after_readiness_exits_cleanly() -> Result<(), Box<dyn Error>> {
    exit_after_ready(Signal::TERM).await
}
