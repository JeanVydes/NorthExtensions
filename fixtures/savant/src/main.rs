//! Explicit loopback composition for the first hosted agent loop.
mod provider;

use north_agent_host::{Grants, Settings};
use north_agent_loop::Budget;
use north_daemon::RuntimeSettings;
use north_runtime::{Owner, PrincipalId, ScopeId, supervisor::BoundModel};
use north_store_memory::Memory;
use std::{env, error::Error, num::NonZeroUsize, sync::Arc};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let address = env::var("NORTH_AGENT_LISTEN")
        .map_err(|_| "NORTH_AGENT_LISTEN is required")?
        .parse()?;
    let bearer = env::var("NORTH_AGENT_BEARER").map_err(|_| "local bearer missing")?;
    let key = env::var("SUBQ_API_KEY").map_err(|_| "SubQ credential missing")?;
    let owner = Owner::new(
        PrincipalId::new("north-agent-owner")?,
        ScopeId::new("local")?,
    );
    let model = provider::open(key)?;
    let binding = provider::binding_fingerprint();
    let continuity = provider::continuity(&model)?;
    let composed = BoundModel::new(Arc::new(model.clone()), binding);
    let grants = Grants::default();
    let revoke = grants.clone();
    let budget = Budget::new(
        limit("NORTH_AGENT_MAX_INFERENCES", 2)?,
        limit("NORTH_AGENT_MAX_TOOL_CALLS", 1)?,
    )
    .ok_or("agent limits must be 1–16 inferences and 0–32 tool calls")?;
    let instructions = env::var_os("NORTH_AGENT_INSTRUCTIONS")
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
        read_root: env::var_os("NORTH_AGENT_READ_ROOT"),
        calculator: env::var_os("NORTH_AGENT_CALCULATOR"),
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
            let _ = tokio::signal::ctrl_c().await;
            revoke.shutdown();
        },
        move |supervisor| {
            north_agent_host::compose(supervisor, composed, Arc::new(continuity), composition)
        },
    )
    .await
}

fn limit(name: &str, default: u8) -> Result<u8, Box<dyn Error>> {
    match env::var(name) {
        Ok(value) => Ok(value.parse()?),
        Err(env::VarError::NotPresent) => Ok(default),
        Err(error) => Err(error.into()),
    }
}
