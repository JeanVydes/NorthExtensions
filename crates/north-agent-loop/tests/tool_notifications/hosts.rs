//! Host registration and bootstrap helpers for tool-notification tests.

use super::fixture::{ALLOWED, DENIED, Notifier, PingProvider};
use super::support::{R, agents, inference, models};
use north_agents::AgentsContract;
use north_extension_api::{
    ApiCompatibility, Cardinality, Extension, ExtensionContext, ExtensionError, ExtensionId,
    ExtensionIdentity, ExtensionManifest, ExtensionName, ProvidedService, RequiredService,
    ServiceId,
};
use north_extension_host::{
    HostServiceDeclaration, InstanceRoot, ManifestDigest, Registration, RunningExtensions,
    initialize_all,
};
use north_inference_api::{InferenceContract, ModelCatalogContract};
use north_operation_api::{OperationContract, SessionBindingContract};
use north_tools::{ToolNotificationContract, ToolProviderContract, ToolSelector};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

struct NotifierExt {
    notifier: Arc<Notifier>,
    with_tool: bool,
}

#[async_trait::async_trait]
impl Extension for NotifierExt {
    async fn initialize(&mut self, ctx: &mut ExtensionContext<'_>) -> Result<(), ExtensionError> {
        if self.with_tool {
            ctx.publish::<ToolProviderContract>(Arc::new(PingProvider(self.notifier.clone())))?;
        }
        ctx.publish::<ToolNotificationContract>(self.notifier.clone())?;
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<(), ExtensionError> {
        Ok(())
    }
}

fn allowed_ext() -> Box<dyn Extension> {
    Box::new(NotifierExt {
        notifier: ALLOWED.get_or_init(Notifier::new).clone(),
        with_tool: true,
    })
}

fn denied_ext() -> Box<dyn Extension> {
    Box::new(NotifierExt {
        notifier: DENIED.get_or_init(Notifier::new).clone(),
        with_tool: false,
    })
}

fn manifest(
    id: &str,
    provides: &[(&str, &str)],
    requires: &[(&str, &str)],
) -> R<ExtensionManifest> {
    let identity = ExtensionIdentity::new(
        ExtensionId::new(id)?,
        ExtensionName::new(id)?,
        semver::Version::parse("0.1.0")?,
        None,
        None,
        None,
    );
    let prov = provides
        .iter()
        .map(|(s, v)| {
            Ok((
                ServiceId::new(*s)?,
                ProvidedService::new(semver::Version::parse(v)?),
            ))
        })
        .collect::<R<_>>()?;
    let req = requires
        .iter()
        .map(|(s, v)| {
            Ok((
                ServiceId::new(*s)?,
                RequiredService::new(semver::VersionReq::parse(v)?, Cardinality::ZeroOrOne),
            ))
        })
        .collect::<R<_>>()?;
    Ok(ExtensionManifest::new(
        identity,
        ApiCompatibility::new(semver::Version::parse("0.1.0")?),
        prov,
        req,
    ))
}

fn build_registrations() -> R<Vec<Registration>> {
    let digest = ManifestDigest::parse_hex("ab".repeat(32))?;
    Ok(vec![
        Registration::new(
            north_extension_host::manifest::parse(include_bytes!(
                "../../../north-conversations-jsonl/extension.toml"
            ))?,
            None,
            digest.clone(),
            north_conversations_jsonl::extension,
        ),
        Registration::new(
            north_extension_host::manifest::parse(include_bytes!("../../extension.toml"))?,
            None,
            digest.clone(),
            north_agent_loop::extension,
        ),
        Registration::new(
            manifest(
                "example.loop-consumer",
                &[],
                &[
                    ("north.agent-loop.execute", "=0.2.0"),
                    ("north.agent-loop.external-input", "=0.1.0"),
                    ("north.conversations.store", "=0.2.0"),
                ],
            )?,
            None,
            digest.clone(),
            super::support::consumer::consumer,
        ),
        Registration::new(
            manifest(
                "example.allowed-notifier",
                &[
                    ("north.tools.notifications", "0.1.0"),
                    ("north.tools.provider", "1.0.0"),
                ],
                &[],
            )?,
            None,
            digest.clone(),
            allowed_ext,
        ),
        Registration::new(
            manifest(
                "example.denied-notifier",
                &[("north.tools.notifications", "0.1.0")],
                &[],
            )?,
            None,
            digest,
            denied_ext,
        ),
    ])
}

pub async fn boot_host(temp: &tempfile::TempDir) -> R<(RunningExtensions, PathBuf, PathBuf)> {
    let config = temp.path().join("north.toml");
    std::fs::write(&config, "")?;
    let root = InstanceRoot::for_config(&config)?;
    root.ensure_layout()?;
    let loop_dir = root.extension_dir(&ExtensionId::new("north.agent-loop")?);
    let consumer_dir = root.extension_dir(&ExtensionId::new("example.loop-consumer")?);
    let conv_dir = root.extension_dir(&ExtensionId::new("north.conversations")?);
    for dir in [&loop_dir, &consumer_dir, &conv_dir] {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(
        loop_dir.join("config.toml"),
        "[authority]\ninteractive_extensions = [\"example.loop-consumer\"]\n\
         [[authority.external_inputs]]\nextension = \"example.allowed-notifier\"\n\
         all_conversations = true\n",
    )?;
    std::fs::write(consumer_dir.join("scenario.txt"), "manual=true\n")?;
    let mut reg = agents::Registry::new();
    let mut def = agents::definition("primary")?;
    def.tools
        .include
        .push(ToolSelector::Extension(ExtensionId::new(
            "example.allowed-notifier",
        )?));
    reg.add(def);
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    let mut responses = vec![
        inference::Response::Calls(vec![inference::Call {
            name: "ping".to_owned(),
            arguments: serde_json::json!({}),
        }]),
        inference::Response::Text("turn-done".to_owned()),
    ];
    for i in 0..5 {
        responses.push(inference::Response::Text(format!("ack-{i}")));
    }
    let declarations = BTreeMap::from([
        ("agents", HostServiceDeclaration::new::<AgentsContract>()?),
        (
            "models",
            HostServiceDeclaration::new::<ModelCatalogContract>()?,
        ),
        (
            "inference",
            HostServiceDeclaration::new::<InferenceContract>()?,
        ),
        (
            "operations",
            HostServiceDeclaration::new::<OperationContract>()?,
        ),
        (
            "session_binding",
            HostServiceDeclaration::new::<SessionBindingContract>()?,
        ),
    ]);
    let host_services = super::support::services::HostServices {
        agents: Arc::new(reg.with_default("primary")?),
        models: Arc::new(catalog.with_default("primary")?),
        inference: Arc::new(inference::Scripted::new(responses)),
        operations: Arc::new(super::support::operations::Operations::new()),
        missing: BTreeSet::new(),
        declarations,
        conversations: None,
    };
    let running = initialize_all(build_registrations()?, &root, &host_services).await?;
    Ok((running, consumer_dir, conv_dir))
}
