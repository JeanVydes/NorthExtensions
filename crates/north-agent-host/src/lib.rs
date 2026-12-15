//! Explicit registration of the agent operation for a trusted external host.
#[cfg(target_os = "linux")]
mod confined_fs;
mod identity;
mod operation;
mod tools;
mod wire_types;

use norte_core::ContinuityAdapter;
use north_agent_loop::{Budget, Instructions};
use north_runtime::{
    Owner, Store,
    supervisor::{BoundModel, Supervisor},
};
use raep_ports::ScopeCheck;
use raep_server::OperationRegistry;
use std::{error::Error, ffi::OsString, sync::Arc};
use tokio_util::sync::CancellationToken;

/// Independent grants for the operation, inference and local tools.
#[derive(Clone, Default)]
pub struct Grants {
    invoke: CancellationToken,
    inference: CancellationToken,
    calculator: CancellationToken,
    #[cfg(target_os = "linux")]
    read: CancellationToken,
}

impl Grants {
    /// Revoke discovery and invocation without revoking admitted capabilities.
    pub fn revoke_invocation(&self) {
        self.invoke.cancel();
    }

    /// Revoke new inference admissions and result disclosure.
    pub fn revoke_inference(&self) {
        self.inference.cancel();
    }

    /// Revoke use of the calculator.
    pub fn revoke_calculator(&self) {
        self.calculator.cancel();
    }

    /// Revoke use of the confined read tool.
    #[cfg(target_os = "linux")]
    pub fn revoke_read(&self) {
        self.read.cancel();
    }

    /// Revoke future use of all grants during host shutdown.
    pub fn shutdown(self) {
        self.revoke_invocation();
        self.revoke_inference();
        self.revoke_calculator();
        #[cfg(target_os = "linux")]
        self.revoke_read();
    }
}

/// Trusted host input for the optional agent operation.
pub struct Settings {
    /// Canonical execution owner selected by the enclosing host.
    pub owner: Owner,
    /// Revocable grants for this composition.
    pub grants: Grants,
    /// Maximum inference and tool counts.
    pub budget: Budget,
    /// Operator-supplied instructions.
    pub instructions: Option<Instructions>,
    /// Optional confined directory for the native read tool.
    pub read_root: Option<OsString>,
    /// Operator tool switch: absent, zero or one.
    pub calculator: Option<OsString>,
}

struct Composition {
    binding: BoundModel,
    continuity: Arc<dyn ContinuityAdapter>,
    owner: Owner,
    grants: Grants,
    budget: Budget,
    instructions: Option<Instructions>,
    tools: tools::Tools,
}

/// Register the agent operation with a model already resolved by the host.
///
/// The authorized binding and native continuity adapter must describe the
/// same deployment. This adapter neither selects a
/// deployment nor resolves authentication. Native SDK identity and
/// continuity are retained only for constructing requests to that binding.
///
/// # Errors
/// Returns invalid tool settings or a failed RAEP registration.
pub fn compose<S: Store + Send + Sync + 'static>(
    runtime: &Supervisor<S>,
    binding: BoundModel,
    continuity: Arc<dyn ContinuityAdapter>,
    settings: Settings,
) -> Result<
    (
        OperationRegistry,
        impl Fn(&ScopeCheck) -> bool + Send + Sync + 'static + use<S>,
    ),
    Box<dyn Error>,
> {
    let tools =
        tools::Tools::from_operator(settings.read_root, settings.calculator, &settings.grants)?;
    operation::compose(
        runtime,
        Composition {
            binding,
            continuity,
            owner: settings.owner,
            grants: settings.grants,
            budget: settings.budget,
            instructions: settings.instructions,
            tools,
        },
    )
}

#[test]
fn revocation_reaches_delivered_grants_without_cross_cancelling() {
    let host = Grants::default();
    let delivered = host.clone();

    host.revoke_calculator();
    assert!(delivered.calculator.is_cancelled());
    assert!(!delivered.invoke.is_cancelled());
    assert!(!delivered.inference.is_cancelled());
    #[cfg(target_os = "linux")]
    assert!(!delivered.read.is_cancelled());

    host.revoke_invocation();
    assert!(delivered.invoke.is_cancelled());
    assert!(!delivered.inference.is_cancelled());
    #[cfg(target_os = "linux")]
    assert!(!delivered.read.is_cancelled());

    host.revoke_inference();
    assert!(delivered.inference.is_cancelled());
    #[cfg(target_os = "linux")]
    {
        assert!(!delivered.read.is_cancelled());
        host.revoke_read();
        assert!(delivered.read.is_cancelled());
    }
}
