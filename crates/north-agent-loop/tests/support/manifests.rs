//! Installation manifests and storage settings of the functional fixture.

use super::R;
use north_agents::AgentsContract;
use north_conversations_jsonl::{StorageBackend, StorageConfig};
use north_extension_api::{
    ApiCompatibility, Cardinality, ExtensionId, ExtensionIdentity, ExtensionManifest,
    ExtensionName, ProvidedService, RequiredService, ServiceId,
};
use north_extension_host::{HostServiceDeclaration, ManifestDigest};
use north_inference_api::{InferenceContract, ModelCatalogContract};
use north_operation_api::{OperationContract, SessionBindingContract};
use std::num::{NonZeroU64, NonZeroUsize};

pub(super) fn storage() -> R<StorageConfig> {
    Ok(StorageConfig {
        backend: StorageBackend::Jsonl,
        max_record_bytes: NonZeroUsize::new(8 * 1024 * 1024).ok_or("record bound")?,
        max_transaction_bytes: NonZeroUsize::new(16 * 1024 * 1024).ok_or("transaction bound")?,
        max_segment_records: NonZeroU64::new(1024).ok_or("segment bound")?,
    })
}

pub(super) fn digest() -> R<ManifestDigest> {
    Ok(ManifestDigest::parse_hex("ab".repeat(32))?)
}

pub(super) fn consumer_manifest() -> R<ExtensionManifest> {
    let identity = ExtensionIdentity::new(
        ExtensionId::new("example.loop-consumer")?,
        ExtensionName::new("Loop Consumer")?,
        semver::Version::parse("0.1.0")?,
        None,
        None,
        None,
    );
    let provides = std::collections::BTreeMap::new();
    let mut requires = std::collections::BTreeMap::new();
    requires.insert(
        ServiceId::new("north.agent-loop.execute")?,
        RequiredService::new(
            semver::VersionReq::parse("=0.2.0")?,
            Cardinality::ExactlyOne,
        ),
    );
    requires.insert(
        ServiceId::new("north.agent-loop.external-input")?,
        RequiredService::new(semver::VersionReq::parse("=0.1.0")?, Cardinality::ZeroOrOne),
    );
    requires.insert(
        ServiceId::new("north.conversations.store")?,
        RequiredService::new(
            semver::VersionReq::parse("=0.2.0")?,
            Cardinality::ExactlyOne,
        ),
    );
    Ok(ExtensionManifest::new(
        identity,
        ApiCompatibility::new(semver::Version::parse("0.1.0")?),
        provides,
        requires,
    ))
}

pub(super) fn declarations() -> R<std::collections::BTreeMap<&'static str, HostServiceDeclaration>>
{
    let mut map = std::collections::BTreeMap::new();
    map.insert("agents", HostServiceDeclaration::new::<AgentsContract>()?);
    map.insert(
        "models",
        HostServiceDeclaration::new::<ModelCatalogContract>()?,
    );
    map.insert(
        "inference",
        HostServiceDeclaration::new::<InferenceContract>()?,
    );
    map.insert(
        "operations",
        HostServiceDeclaration::new::<OperationContract>()?,
    );
    map.insert(
        "session_binding",
        HostServiceDeclaration::new::<SessionBindingContract>()?,
    );
    Ok(map)
}

pub(super) fn tool_manifest(extension: &str) -> R<ExtensionManifest> {
    let identity = ExtensionIdentity::new(
        ExtensionId::new(extension)?,
        ExtensionName::new(extension)?,
        semver::Version::parse("0.1.0")?,
        None,
        None,
        None,
    );
    let mut provides = std::collections::BTreeMap::new();
    provides.insert(
        ServiceId::new("north.tools.provider")?,
        ProvidedService::new(semver::Version::parse("1.0.0")?),
    );
    Ok(ExtensionManifest::new(
        identity,
        ApiCompatibility::new(semver::Version::parse("0.1.0")?),
        provides,
        std::collections::BTreeMap::new(),
    ))
}
