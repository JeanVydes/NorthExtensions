//! Effective configuration from real TOML through resolution into the native
//! `ModelRequest`.

#![allow(clippy::expect_used, reason = "test fixtures use valid constants")]
#![cfg(feature = "native")]

#[path = "support/host.rs"]
mod host;
#[path = "support/mod.rs"]
mod support;

use norte_core::{
    Feature, GenerationCapabilities, GenerationSupport, Modality, ModelRequest, Reasoning,
    ReasoningEffort, ReasoningRequest, StructuredOutputMode, ToolChoice, ToolKind,
};
use north_agents::AgentDefinition;
use std::error::Error;
use std::path::Path;
use support::{Catalog, binding_with_capabilities, provider, provider_ref, snapshot, tool_name};

type R<T = ()> = Result<T, Box<dyn Error>>;

fn write(root: &Path, relative: &str, content: &str) -> R {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, content)?;
    Ok(())
}

fn capabilities_for(definition: &AgentDefinition) -> GenerationCapabilities {
    let mut reasoning = Reasoning::builder().supported(true);
    match definition.reasoning {
        ReasoningRequest::Disabled => reasoning = reasoning.can_disable(true),
        ReasoningRequest::Effort(effort) => reasoning = reasoning.effort(effort),
        ReasoningRequest::Budget(budget) => {
            reasoning = reasoning.supports_budget(true).max_budget(budget);
        }
        // Automatic and any future SDK variant ask for nothing extra here.
        _ => {}
    }
    let mut capabilities = GenerationCapabilities::builder()
        .input(Modality::Text)
        .output(Modality::Text)
        .generation(
            GenerationSupport::builder()
                .supported_parameters(definition.generation.requested_params())
                .build(),
        )
        .reasoning(reasoning.build().expect("reasoning"))
        .tool_kind(ToolKind::Function)
        .feature(Feature::ForcedToolChoice)
        .structured_output(StructuredOutputMode::JsonSchema)
        .max_output(4_096);
    if definition.generation.logprobs.is_some() {
        capabilities = capabilities.feature(Feature::Logprobs);
    }
    capabilities.build().expect("capabilities")
}

async fn published(root: &Path) -> R<std::sync::Arc<dyn north_agents::AgentRegistry>> {
    host::registry(root)
        .await
        .map_err(std::io::Error::other)
        .map_err(Into::into)
}

#[tokio::test]
async fn configured_definition_reaches_the_native_model_request() -> R {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(
        root,
        "agents/build.toml",
        r#"id = "build"
name = "Build"
[instructions]
text = "Effective instructions."
[model]
provider = "acme/edge"
model = "family/model-a"
[generation]
temperature = 0.2
top_k = 40
max_output_tokens = 512
[generation.tool_choice]
mode = "tool"
tool = "lookup"
[generation.output_schema]
type = "object"
[reasoning]
mode = "effort"
value = "high"
[[tools.include]]
extension = "example.provider"
[[tools.aliases]]
extension = "example.provider"
tool = "search"
name = "lookup"
"#,
    )?;
    let registry = published(root).await?;
    let definition = registry.get(&"build".parse()?).ok_or("definition")?;
    let tool_provider = provider("example.provider", &["search"], &[]);
    let tools = snapshot(&[provider_ref(&tool_provider)]).await;
    let descriptor = binding_with_capabilities(
        "primary",
        "acme/edge",
        "family/model-a",
        capabilities_for(&definition),
    );
    let catalog = Catalog::new(vec![descriptor.clone()], Some(descriptor));
    let agent = definition.resolve(&catalog, &tools)?;

    let mut request = ModelRequest::new(agent.binding().model.clone(), Vec::new());
    request.reasoning = agent.definition().reasoning;
    request.params = agent.definition().generation.clone();
    request.tools = agent.tools().registry().specs();

    assert_eq!(agent.binding().alias.as_str(), "primary");
    assert_eq!(request.model.provider.as_str(), "acme/edge");
    assert_eq!(request.model.model.as_str(), "family/model-a");
    assert_eq!(
        agent.definition().instructions.as_str(),
        "Effective instructions."
    );
    assert_eq!(request.params.temperature, Some(0.2));
    assert_eq!(request.params.top_k, Some(40));
    assert_eq!(request.params.max_output_tokens, Some(512));
    assert_eq!(
        request
            .params
            .output_schema
            .as_ref()
            .and_then(|schema| schema.get("type"))
            .and_then(|value| value.as_str()),
        Some("object")
    );
    assert_eq!(
        request.reasoning,
        ReasoningRequest::Effort(ReasoningEffort::High)
    );
    let spec = request.tools.first().ok_or("tool spec")?;
    assert_eq!(spec.name, tool_name("lookup"));
    assert_eq!(
        request.params.tool_choice,
        Some(ToolChoice::Tool(tool_name("lookup")))
    );
    let identity = agent
        .tools()
        .identity(&tool_name("lookup"))
        .ok_or("identity")?;
    assert_eq!(identity.extension.as_str(), "example.provider");
    assert_eq!(identity.name.as_str(), "search");
    Ok(())
}

#[path = "effective_request/generation_cases.rs"]
mod generation_cases;
