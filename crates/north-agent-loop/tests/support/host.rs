//! Real extension-host composition of the loop and one consumer.

use super::inference::{Response, Scripted};
use super::manifests::{consumer_manifest, declarations, digest, storage, tool_manifest};
use super::operations::Operations;
use super::services::HostServices;
use super::{R, agents, consumer, models, tools};
use north_conversations::ConversationStore;
use north_conversations_jsonl::storage::jsonl::JsonlStore;
use north_extension_api::ExtensionId;
use north_extension_host::{InstanceRoot, Registration, RunningExtensions, initialize_all};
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
    /// Optional test interception of the published Conversations contract.
    pub store: Option<Arc<dyn ConversationStore<Writer = north_conversations::ConversationWriter>>>,
    /// Whether the real Conversations extension is installed.
    pub conversations: bool,
    /// Consumer scenario file.
    pub scenario: String,
    /// Host contracts deliberately not provided.
    pub missing: Vec<&'static str>,
    /// Skip default `[authority]` interactive grant for `example.loop-consumer`.
    pub unprivileged_consumer: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            loop_config: None,
            agents: agents::Registry::new(),
            models: models::Catalog::new(),
            responses: Vec::new(),
            tools: Vec::new(),
            store: None,
            conversations: true,
            scenario: "prompt=hello\n".to_owned(),
            missing: Vec::new(),
            unprivileged_consumer: false,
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
    temp: TempDir,
}

impl Fixture {
    /// Composes and initializes the loop and its consumer.
    ///
    /// # Errors
    /// Returns the host's typed composition or initialization failure.
    pub async fn start(options: Options) -> R<Self> {
        Self::open(options, tempfile::tempdir()?).await
    }

    /// Shut down all extensions and reopen the same on-disk instance.
    pub async fn restart(mut self, options: Options) -> R<Self> {
        if let Some(running) = self.running.take() {
            running.shutdown().await?;
        }
        Self::open(options, self.temp).await
    }

    async fn open(options: Options, temp: TempDir) -> R<Self> {
        let dir = temp.path().to_path_buf();
        let config = dir.join("north.toml");
        std::fs::write(&config, "")?;
        let root = InstanceRoot::for_config(&config)?;
        root.ensure_layout()?;
        let loop_id = ExtensionId::new("north.agent-loop")?;
        let consumer_id = ExtensionId::new("example.loop-consumer")?;
        let loop_dir = root.extension_dir(&loop_id);
        std::fs::create_dir_all(&loop_dir)?;
        let auth = "[authority]\ninteractive_extensions = [\"example.loop-consumer\"]\n";
        let text = match (&options.loop_config, options.unprivileged_consumer) {
            (Some(t), true) => Some(t.clone()),
            (Some(t), false) if t.contains("[authority]") => Some(t.clone()),
            (Some(t), false) => Some(format!("{t}\n{auth}")),
            (None, false) => Some(auth.to_owned()),
            (None, true) => None,
        };
        if let Some(t) = text {
            std::fs::write(loop_dir.join("config.toml"), t)?;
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
        let mut declarations = declarations()?;
        if options.store.is_some() {
            declarations.insert(
                "conversations",
                north_extension_host::HostServiceDeclaration::new::<
                    north_conversations::ConversationsContract,
                >()?,
            );
        }
        let services = HostServices {
            agents: Arc::clone(&agents),
            models: Arc::clone(&models),
            inference: Arc::clone(&inference),
            operations: Arc::clone(&operations),
            missing: options.missing.into_iter().collect(),
            declarations,
            conversations: options.store,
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
                    "tool={}\ngroup={}\nfail={}\ndelay_ms={}\ncancel={}\ngate={}\n",
                    provider.tool,
                    provider.group,
                    u8::from(provider.fail),
                    provider.delay_ms,
                    u8::from(provider.cancel),
                    u8::from(provider.gate),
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
                "../../../north-conversations-jsonl/extension.toml"
            ))?;
            registrations.push(Registration::new(
                conversations_manifest,
                None,
                digest()?,
                north_conversations_jsonl::extension,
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
            temp,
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
        Ok(std::fs::read_to_string(
            self.consumer_dir().join("result.txt"),
        )?)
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

    /// Every committed entry (including provenance and evidence).
    #[allow(dead_code, reason = "shared fixture used by several test targets")]
    pub fn entries(&self) -> R<Vec<north_conversations::MessageEntry>> {
        self.entries_for(self.conversation()?)
    }

    /// Reopens one real JSONL conversation through the public store.
    pub fn entries_for(
        &self,
        id: north_conversations::ConversationId,
    ) -> R<Vec<north_conversations::MessageEntry>> {
        let store = self.read_store()?;
        let wait = north_conversations::Wait::new(std::time::Duration::from_secs(5));
        let Some(snapshot) = store.head(id, &wait)? else {
            return Ok(Vec::new());
        };
        let (mut after, mut entries) = (None, Vec::new());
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
                entries.push(entry);
            }
            if page.next.is_none() {
                return Ok(entries);
            }
        }
    }

    /// Every committed native message of the consumer conversation.
    pub fn history(&self) -> R<Vec<norte_core::Message>> {
        Ok(self.entries()?.into_iter().map(|e| e.message).collect())
    }

    /// A read-only handle over the same JSONL storage.
    pub fn read_store(&self) -> R<JsonlStore> {
        Ok(JsonlStore::open(&self.conversations_dir, storage()?)?)
    }

    /// Retrieves the published contract through the independent consumer.
    pub fn take_service(&self) -> R<Arc<dyn north_agent_loop::AgentLoop>> {
        Ok(super::consumer::take_service(&self.consumer_dir())?)
    }

    /// Shuts every extension down in reverse order.
    pub async fn stop(mut self) -> R {
        if let Some(running) = self.running.take() {
            running.shutdown().await?;
        }
        Ok(())
    }
}
