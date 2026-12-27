use north_extension_host::build::BuildProfile;
use north_extension_host::commands::{SyncOptions, SyncOutcome};
use north_extension_host::source::{GitRevision, RepositoryUrl};
use north_extension_host::{HostServiceDeclaration, InstanceRoot, artifact, lockfile};
use std::path::Path;
use std::str::FromStr;

const NORTH_REV: &str = "6196749e60b986a1135af22bf4daaca56662e5eb";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = std::env::args().nth(1).ok_or("missing config path")?;
    let config_path = Path::new(&config);
    let mut options = SyncOptions::new(RepositoryUrl::new("https://github.com/JeanVydes/North")?);
    options.north_revision = Some(GitRevision::from_str(NORTH_REV)?);
    options.profile = BuildProfile::Dev;
    options.reserved_services.insert(HostServiceDeclaration::new::<north_inference_api::ModelCatalogContract>()?);
    options.reserved_services.insert(HostServiceDeclaration::new::<north_inference_api::InferenceContract>()?);
    options.reserved_services.insert(HostServiceDeclaration::new::<north_operation_api::OperationContract>()?);
    options.reserved_services.insert(HostServiceDeclaration::new::<north_agents::AgentsContract>()?);
    options.reserved_services.insert(HostServiceDeclaration::new::<north_operation_api::SessionBindingContract>()?);
    let outcome = north_extension_host::sync(config_path, &options)?;
    assert!(matches!(outcome, SyncOutcome::Built { .. }));
    let instance = InstanceRoot::for_config(config_path)?;
    let lock = lockfile::load(&instance.lockfile())?;
    let digest = lock.artifact().ok_or("missing artifact")?.digest();
    let executable = artifact::path_for(&instance, lock.composition(), digest);
    let cargo_lock = artifact::cargo_lock_path_for(&instance, lock.composition(), digest);
    println!("{}", executable.display());
    println!("{}", cargo_lock.display());
    Ok(())
}
