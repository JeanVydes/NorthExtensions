//! Real extension-host composition of the loop and one consumer.

use super::inference::{Response, Scripted};
use super::operations::Operations;
use super::{R, agents, consumer, models, tools};
use north_agents::AgentsContract;
use north_conversations::{
    ConversationStore, StorageBackend, StorageConfig,
    storage::jsonl::JsonlStore,
};
use north_extension_api::{
    ApiCompatibility, Cardinality, ExtensionId, ExtensionIdentity, ExtensionManifest,
    ExtensionName, ProvidedService, RequiredService, ServiceId,
};
use north_extension_host::{
    HostError, HostServiceDeclaration, HostServiceSet, HostServiceSource, InstanceRoot,
    ManifestDigest, Registration, RunningExtensions, initialize_all,
};
use north_inference_api::{InferenceContract, ModelCatalogContract};
use north_operation_api::OperationContract;
use std::collections::BTreeSet;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use tempfile::TempDir;

/// Inputs of one composed fixture.
pub struct Options {
    /// Optional loop `config.toml`.
    pub loop_config: Option<String>,
    /// Agent registry fixture.
    pub agents: agents::Registry,
    /// Model catalog fixture.
    pub models: models::Catalog,
    /// Scripted inference responses.
    pub responses: Vec<Response>,
    /// Tool provider extensions installed next to the loop.
    pub tools: Vec<tools::ProviderConfig>,
    /// Whether the real Conversations extension is installed.
    pub conversations: bool,
    /// Consumer scenario file.
    pub scenario: String,
    /// Host contracts deliberately not provided.
    pub missing: Vec<&'static str>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            loop_config: None,
            agents: agents::Registry::new(),
            models: models::Catalog::new(),
            responses: Vec::new(),
            tools: Vec::new(),
            conversations: true,
            scenario: "prompt=hello\n".to_owned(),
            missing: Vec::new(),
        }
    }
}

/// A running extension composition and the values injected into it.
pub struct Fixture {
    /// Instance root of the temporary installation.
    pub root: InstanceRoot,
    /// Inference double that received every loop inference.
    pub inference: Arc<Scripted>,
    /// Operation capability that received the loop's contributed source.
    #[allow(
        dead_code,
        reason = "read by the operation scenario; the field is shared by every test target"
    )]
    pub operations: Arc<Operations>,
    conversations_dir: PathBuf,
    consumer: ExtensionId,
    running: Option<RunningExtensions>,
    _temp: TempDir,
}

impl Fixture {
    /// Composes and initializes the loop and its consumer.
    ///
    /// # Errors
    /// Returns the host's typed composition or initialization failure.
    pub async fn start(options: Options) -> R<Self> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().to_path_buf();
        let config = dir.join("north.toml");
        std::fs::write(&config, "")?;
        let root = InstanceRoot::for_config(&config)?;
        root.ensure_layout()?;
        let loop_id = ExtensionId::new("north.agent-loop")?;
        let consumer_id = ExtensionId::new("example.loop-consumer")?;
        let loop_dir = root.extension_dir(&loop_id);
        std::fs::create_dir_all(&loop_dir)?;
        if let Some(text) = &options.loop_config {
            std::fs::write(loop_dir.join("config.toml"), text)?;
        }
        let consumer_dir = root.extension_dir(&consumer_id);
        std::fs::create_dir_all(&consumer_dir)?;
        std::fs::write(consumer_dir.join("scenario.txt"), &options.scenario)?;

        let conversations_dir = root.extension_dir(&ExtensionId::new("north.conversations")?);
        std::fs::create_dir_all(&conversations_dir)?;
        let agents = Arc::new(options.agents);
        let models = Arc::new(options.models);
        let inference = Arc::new(Scripted::new(options.responses));
        let operations = Arc::new(Operations::new());
        let services = HostServices {
            agents: Arc::clone(&agents),
            models: Arc::clone(&models),
            inference: Arc::clone(&inference),
            operations: Arc::clone(&operations),
            missing: options.missing.into_iter().collect(),
            declarations: declarations()?,
        };
        let loop_manifest =
            north_extension_host::manifest::parse(include_bytes!("../../extension.toml"))?;
        let mut registrations = vec![
            Registration::new(loop_manifest, None, digest()?, north_agent_loop::extension),
            Registration::new(consumer_manifest()?, None, digest()?, consumer::consumer),
        ];
        for provider in &options.tools {
            let id = ExtensionId::new(provider.extension.clone())?;
            let directory = root.extension_dir(&id);
            std::fs::create_dir_all(&directory)?;
            std::fs::write(
                directory.join("provider.txt"),
                format!(
                    "tool={}\ngroup={}\nfail={}\n",
                    provider.tool,
                    provider.group,
                    u8::from(provider.fail),
                ),
            )?;
            registrations.push(Registration::new(
                tool_manifest(&provider.extension)?,
                None,
                digest()?,
                tools::extension,
            ));
        }
        if options.conversations {
            let conversations_manifest = north_extension_host::manifest::parse(include_bytes!(
                "../../../north-conversations/extension.toml"
            ))?;
            registrations.push(Registration::new(
                conversations_manifest,
                None,
                digest()?,
                north_conversations::extension,
            ));
        }
        let running = initialize_all(registrations, &root, &services).await?;
        Ok(Self {
            root,
            inference,
            operations,
            consumer: consumer_id,
            running: Some(running),
            conversations_dir,
            _temp: temp,
        })
    }

    /// Directory assigned to the consumer extension.
    #[must_use]
    pub fn consumer_dir(&self) -> PathBuf {
        self.root.extension_dir(&self.consumer)
    }

    /// The consumer's result summary.
    ///
    /// # Errors
    /// Returns a diagnostic when the summary is absent or unreadable.
    pub fn result(&self) -> R<String> {
        Ok(std::fs::read_to_string(self.consumer_dir().join("result.txt"))?)
    }

    /// Directory assigned to the loop extension.
    ///
    /// # Errors
    /// Returns a diagnostic when the identity is invalid.
    #[allow(dead_code, reason = "shared fixture used by several test targets")]
    pub fn loop_dir(&self) -> R<PathBuf> {
        Ok(self
            .root
            .extension_dir(&ExtensionId::new("north.agent-loop")?))
    }

    /// Path of the real conversation storage.
    #[must_use]
    #[allow(dead_code, reason = "shared fixture used by several test targets")]
    pub fn conversation_root(&self) -> &Path {
        &self.conversations_dir
    }

    /// The conversation created by the consumer, parsed from its summary.
    ///
    /// # Errors
    /// Returns a diagnostic when the summary is absent or malformed.
    pub fn conversation(&self) -> R<north_conversations::ConversationId> {
        let result = self.result()?;
        let line = result
            .lines()
            .find(|line| line.starts_with("conversation="))
            .ok_or("missing conversation identity")?;
        Ok(north_conversations::ConversationId::from_str(
            line.trim_start_matches("conversation="),
        )?)
    }

    /// Every committed native message of the consumer conversation.
    ///
    /// # Errors
    /// Returns a storage or pagination failure.
    pub fn history(&self) -> R<Vec<norte_core::Message>> {
        let store = self.read_store()?;
        let wait = north_conversations::Wait::new(std::time::Duration::from_secs(5));
        let Some(snapshot) = store.head(self.conversation()?, &wait)? else {
            return Ok(Vec::new());
        };
        let mut after = None;
        let mut messages = Vec::new();
        loop {
            let page = store.read(
                north_conversations::ReadRequest {
                    snapshot: snapshot.clone(),
                    after,
                    limit: north_conversations::PageLimit::new(64)?,
                },
                &wait,
            )?;
            for entry in page.entries {
                after = Some(entry.sequence);
                messages.push(entry.message);
            }
            if page.next.is_none() {
                return Ok(messages);
            }
        }
    }

    /// A read-only handle over the same JSONL storage.
    ///
    /// # Errors
    /// Returns a storage failure when the directory is unusable.
    pub fn read_store(&self) -> R<JsonlStore> {
        Ok(JsonlStore::open(&self.conversations_dir, storage()?)?)
    }

    /// Shuts every extension down in reverse order.
    ///
    /// # Errors
    /// Returns the host's shutdown failure.
    pub async fn stop(mut self) -> R {
        if let Some(running) = self.running.take() {
            running.shutdown().await?;
        }
        Ok(())
    }
}

fn storage() -> R<StorageConfig> {
    Ok(StorageConfig {
        backend: StorageBackend::Jsonl,
        max_record_bytes: NonZeroUsize::new(8 * 1024 * 1024).ok_or("record bound")?,
        max_transaction_bytes: NonZeroUsize::new(16 * 1024 * 1024).ok_or("transaction bound")?,
        max_segment_records: NonZeroU64::new(1024).ok_or("segment bound")?,
    })
}

fn digest() -> R<ManifestDigest> {
    Ok(ManifestDigest::parse_hex("ab".repeat(32))?)
}

fn consumer_manifest() -> R<ExtensionManifest> {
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
            semver::VersionReq::parse("=0.1.0")?,
            Cardinality::ExactlyOne,
        ),
    );
    requires.insert(
        ServiceId::new("north.conversations.store")?,
        RequiredService::new(
            semver::VersionReq::parse("=0.1.0")?,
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

struct HostServices {
    agents: Arc<agents::Registry>,
    models: Arc<models::Catalog>,
    inference: Arc<Scripted>,
    operations: Arc<Operations>,
    missing: BTreeSet<&'static str>,
    declarations: std::collections::BTreeMap<&'static str, HostServiceDeclaration>,
}

impl HostServices {
    fn declared(&self, name: &str) -> bool {
        !self.missing.contains(name)
    }
}

impl HostServiceSource for HostServices {
    fn provided(&self) -> BTreeSet<HostServiceDeclaration> {
        self.declarations
            .iter()
            .filter(|(name, _)| self.declared(name))
            .map(|(_, declaration)| declaration.clone())
            .collect()
    }

    fn services_for(&self, _extension: &ExtensionId) -> Result<HostServiceSet, HostError> {
        let mut set = HostServiceSet::new();
        if self.declared("agents") {
            set.provide::<AgentsContract>(Arc::clone(&self.agents) as Arc<dyn north_agents::AgentRegistry>)?;
        }
        if self.declared("models") {
            set.provide::<ModelCatalogContract>(Arc::clone(&self.models) as Arc<dyn north_inference_api::ModelCatalog>)?;
        }
        if self.declared("inference") {
            set.provide::<InferenceContract>(Arc::clone(&self.inference) as Arc<dyn north_inference_api::InferenceService>)?;
        }
        if self.declared("operations") {
            set.provide::<OperationContract>(Arc::clone(&self.operations) as Arc<dyn north_operation_api::OperationContributor>)?;
        }
        Ok(set)
    }
}

fn declarations() -> R<std::collections::BTreeMap<&'static str, HostServiceDeclaration>> {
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
    Ok(map)
}

fn tool_manifest(extension: &str) -> R<ExtensionManifest> {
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
