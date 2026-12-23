//! The installable manifest agrees with the package and service contract.
#![cfg(feature = "jsonl")]

use north_conversations::ConversationsContract;
use north_extension_api::ServiceContract;
use serde::Deserialize;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[derive(Deserialize)]
struct Manifest {
    extension: Identity,
    compatibility: Compatibility,
    provides: std::collections::BTreeMap<String, Provided>,
    requires: std::collections::BTreeMap<String, Provided>,
}

#[derive(Deserialize)]
struct Identity {
    id: String,
    name: String,
    version: semver::Version,
    license: String,
    repository: String,
}

#[derive(Deserialize)]
struct Compatibility {
    extension_api: semver::Version,
}

#[derive(Deserialize)]
struct Provided {
    version: semver::Version,
}

#[derive(Deserialize)]
struct CargoPackage {
    package: CargoIdentity,
}

#[derive(Deserialize)]
struct CargoIdentity {
    name: String,
    license: String,
}

#[derive(Deserialize)]
struct WorkspaceRoot {
    workspace: WorkspaceSection,
}

#[derive(Deserialize)]
struct WorkspaceSection {
    package: WorkspacePackage,
}

#[derive(Deserialize)]
struct WorkspacePackage {
    version: semver::Version,
}

#[test]
fn manifest_matches_package_and_contract() -> Check {
    let root = std::env::current_dir()?;
    let workspace_root = root
        .parent()
        .and_then(std::path::Path::parent)
        .ok_or("workspace root")?;
    let workspace: WorkspaceRoot =
        toml::from_str(&std::fs::read_to_string(workspace_root.join("Cargo.toml"))?)?;
    let cargo: CargoPackage = toml::from_str(&std::fs::read_to_string(root.join("Cargo.toml"))?)?;
    let manifest: Manifest =
        toml::from_str(&std::fs::read_to_string(root.join("extension.toml"))?)?;
    assert_eq!(cargo.package.name, "north-conversations");
    assert_eq!(
        manifest.extension.version,
        workspace.workspace.package.version
    );
    assert_eq!(manifest.extension.license, cargo.package.license);
    assert_eq!(manifest.extension.id, "north.conversations");
    assert_eq!(manifest.extension.name, "Conversations");
    assert_eq!(
        manifest
            .provides
            .get(ConversationsContract::ID)
            .map(|provided| provided.version.to_string()),
        Some(ConversationsContract::VERSION.to_owned())
    );
    for name in [
        "north.conversations.create",
        "north.conversations.list",
        "north.conversations.read",
    ] {
        assert_eq!(
            manifest
                .provides
                .get(name)
                .map(|provided| provided.version.to_string()),
            Some("0.1.0".to_owned())
        );
    }
    assert_eq!(
        manifest
            .requires
            .get("north.operations.contribute")
            .map(|required| required.version.to_string()),
        Some("0.1.0".to_owned())
    );
    assert_eq!(manifest.compatibility.extension_api.to_string(), "0.1.0");
    assert!(
        manifest
            .extension
            .repository
            .starts_with("https://github.com/")
    );
    Ok(())
}
