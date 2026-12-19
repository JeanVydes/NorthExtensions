//! Explicit loopback composition for the first hosted agent loop.
mod provider;

use north_agent_host::{Grants, Settings};
use north_agent_loop::Budget;
use north_daemon::RuntimeSettings;
use north_runtime::{Owner, PrincipalId, ScopeId, supervisor::BoundModel};
use north_store_memory::Memory;
use std::{env, error::Error, ffi::OsString, num::NonZeroUsize, sync::Arc};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let address = operator_text("NORTH_AGENT_LISTEN")
        .map_err(|_| "NORTH_AGENT_LISTEN is required")?
        .parse()?;
    let bearer = operator_text("NORTH_AGENT_BEARER").map_err(|_| "local bearer missing")?;
    let key = operator_text("SUBQ_API_KEY").map_err(|_| "SubQ credential missing")?;
    let owner = Owner::new(
        PrincipalId::new("north-agent-owner")?,
        ScopeId::new("local")?,
    );
    let model = provider::open(key)?;
    let binding = provider::binding_fingerprint();
    let composed = BoundModel::new(Arc::new(model.clone()), binding);
    let grants = Grants::default();
    let revoke = grants.clone();
    let budget = Budget::new(
        limit("NORTH_AGENT_MAX_INFERENCES", 2)?,
        limit("NORTH_AGENT_MAX_TOOL_CALLS", 1)?,
        None,
    )
    .ok_or("agent limits must be 1–16 inferences and 0–32 tool calls")?;
    let instructions = operator_value("NORTH_AGENT_INSTRUCTIONS")
        .map(|value| {
            value
                .into_string()
                .ok()
                .and_then(north_agent_loop::Instructions::new)
                .ok_or("NORTH_AGENT_INSTRUCTIONS requires nonblank UTF-8 text up to 4096 bytes")
        })
        .transpose()?;
    let composition = Settings {
        instructions,
        owner: owner.clone(),
        grants,
        budget,
        read_root: operator_value("NORTH_AGENT_READ_ROOT"),
        calculator: operator_value("NORTH_AGENT_CALCULATOR"),
    };
    let configuration = RuntimeSettings {
        listen: address,
        bearer,
        owner: owner.clone(),
        parallelism: NonZeroUsize::MIN,
        recovery_bound: NonZeroUsize::new(16).ok_or("invalid recovery bound")?,
    };
    north_daemon::run(
        configuration,
        Memory::new(),
        model,
        binding,
        async move {
            let mut terminate =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
            let mut interrupt =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()).ok();
            tokio::select! {
                _ = async {
                    if let Some(signal) = terminate.as_mut() {
                        let _ = signal.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {}
                _ = async {
                    if let Some(signal) = interrupt.as_mut() {
                        let _ = signal.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {}
            }
            revoke.shutdown();
        },
        move |supervisor| north_agent_host::compose(supervisor, composed, composition),
    )
    .await
}

fn limit(name: &'static str, default: u8) -> Result<u8, Box<dyn Error>> {
    match operator_text(name) {
        Ok(value) => Ok(value.parse()?),
        Err(env::VarError::NotPresent) => Ok(default),
        Err(error) => Err(error.into()),
    }
}

fn operator_text(name: &'static str) -> Result<String, env::VarError> {
    operator_value(name)
        .ok_or(env::VarError::NotPresent)?
        .into_string()
        .map_err(env::VarError::NotUnicode)
}

#[expect(
    clippy::disallowed_methods,
    reason = "The isolated integration executable reads explicit operator settings at startup"
)]
fn operator_value(name: &'static str) -> Option<OsString> {
    env::var_os(name)
}
