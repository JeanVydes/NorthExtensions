//! Explicit loopback composition for the first hosted agent loop.
mod identity;
mod operation;
mod provider;
#[cfg(target_os = "linux")]
mod read_fs;
mod tools;
mod wire_types;

use north_agent_loop::Budget;
use north_daemon::RuntimeSettings;
use north_runtime::{Owner, PrincipalId, ScopeId};
use north_store_memory::Memory;
use std::{env, error::Error, future::Future, io, num::NonZeroUsize};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Default)]
struct Grants {
    invoke: CancellationToken,
    inference: CancellationToken,
    calculator: CancellationToken,
    #[cfg(target_os = "linux")]
    read: CancellationToken,
}

impl Grants {
    fn shutdown(self) {
        self.invoke.cancel();
        self.inference.cancel();
        self.calculator.cancel();
        #[cfg(target_os = "linux")]
        self.read.cancel();
    }
}

struct Composition {
    model: norte::openai::OpenAiResponses,
    owner: Owner,
    grants: Grants,
    binding: [u8; 32],
    budget: Budget,
    instructions: Option<north_agent_loop::Instructions>,
    tools: tools::Tools,
}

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
    let grants = Grants::default();
    let revoke = grants.clone();
    let budget = Budget::new(
        limit("NORTH_AGENT_MAX_INFERENCES", 2)?,
        limit("NORTH_AGENT_MAX_TOOL_CALLS", 1)?,
        Some(std::num::NonZeroU64::try_from(
            provider::HOST_PROFILE_OUTPUT_TOKENS,
        )?),
    )
    .ok_or("agent limits must be 1–16 inferences and 0–32 tool calls")?;
    let tools = tools::Tools::from_operator(
        env::var_os("NORTH_AGENT_READ_ROOT"),
        env::var_os("NORTH_AGENT_CALCULATOR"),
        &grants,
    )?;
    let instructions = env::var_os("NORTH_AGENT_INSTRUCTIONS")
        .map(|value| {
            value
                .into_string()
                .ok()
                .and_then(north_agent_loop::Instructions::new)
                .ok_or("NORTH_AGENT_INSTRUCTIONS requires nonblank UTF-8 text up to 4096 bytes")
        })
        .transpose()?;
    let composition = Composition {
        instructions,
        model: composed,
        owner: owner.clone(),
        grants,
        binding,
        budget,
        tools,
    };
    let configuration = RuntimeSettings {
        listen: address,
        bearer,
        owner: owner.clone(),
        parallelism: NonZeroUsize::MIN,
        recovery_bound: NonZeroUsize::new(16).ok_or("invalid recovery bound")?,
    };
    let shutdown = shutdown_signal()?;
    north_daemon::run(
        configuration,
        Memory::new(),
        model,
        binding,
        async move {
            shutdown.await;
            revoke.shutdown();
        },
        move |supervisor| operation::compose(supervisor, composition),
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

// Register synchronously before starting any owned daemon work. The
// returned future waits on receivers that are already subscribed.
fn shutdown_signal() -> io::Result<impl Future<Output = ()> + Send> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => (),
            _ = interrupt.recv() => (),
        }
    })
}
