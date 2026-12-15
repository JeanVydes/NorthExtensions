//! Explicit loopback composition for the first hosted agent loop.
mod identity;
mod operation;
mod provider;
mod wire_types;

use north_daemon::RuntimeSettings;
use north_runtime::{Owner, PrincipalId, ScopeId};
use north_store_memory::Memory;
use std::{env, error::Error, num::NonZeroUsize};
use tokio_util::sync::CancellationToken;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let address = env::var("NORTH_AGENT_LISTEN")
        .map_err(|_| "NORTH_AGENT_LISTEN is required")?
        .parse()?;
    let bearer = env::var("NORTH_AGENT_BEARER").map_err(|_| "local bearer missing")?;
    let key = env::var("NORTH_PROVIDER_SUBQ_KEY").map_err(|_| "SubQ credential missing")?;
    let owner = Owner::new(
        PrincipalId::new("north-agent-owner")?,
        ScopeId::new("local")?,
    );
    let model = provider::open(key)?;
    let composed = model.clone();
    let binding = provider::binding_fingerprint();
    let grant = CancellationToken::new();
    let revoke = grant.clone();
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
            revoke.cancel();
        },
        move |supervisor| operation::compose(supervisor, composed, owner, grant, binding),
    )
    .await
}
