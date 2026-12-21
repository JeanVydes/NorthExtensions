//! Model selection, defaulting and effective capability validation.

#[path = "support/mod.rs"]
mod support;

use norte_core::{ModelId, ProviderId, ReasoningEffort, ReasoningRequest, ToolChoice};
use north_agents::{AgentDefinition, AgentResolutionError};
use north_inference_api::{ModelSelection, SelectionError};
use north_selection::BindingAlias;
use std::sync::Arc;
use support::{
    Catalog, binding, binding_with_capabilities, definition, extension_id, provider, provider_ref,
    reasoning_capabilities, snapshot, tool_capabilities, tool_name,
};

fn resolved(
    agent: AgentDefinition,
    catalog: &Catalog,
    tools: &north_tools::ToolSnapshot,
) -> Result<north_agents::ResolvedAgent, AgentResolutionError> {
    Arc::new(agent).resolve(catalog, tools)
}

#[tokio::test]
async fn explicit_selection_never_falls_back() {
    let primary = binding("primary", "acme", "model-a");
    let secondary = binding("secondary", "acme", "model-b");
    let catalog = Catalog::new(
        vec![primary.clone(), secondary.clone()],
        Some(secondary.clone()),
    );
    let tools = snapshot(&[]).await;

    let mut chosen = definition("build");
    chosen.model = Some(ModelSelection::Binding(
        BindingAlias::new("primary").expect("alias"),
    ));
    assert_eq!(
        resolved(chosen, &catalog, &tools)
            .expect("authorized")
            .binding()
            .alias,
        primary.alias
    );

    let mut absent = definition("review");
    absent.model = Some(ModelSelection::Binding(
        BindingAlias::new("absent").expect("alias"),
    ));
    assert!(matches!(
        resolved(absent, &catalog, &tools),
        Err(AgentResolutionError::ModelSelection(
            SelectionError::BindingUnavailable(_)
        ))
    ));

    let defaulted = resolved(definition("explore"), &catalog, &tools).expect("default");
    assert_eq!(defaulted.binding().alias, secondary.alias);
}

#[tokio::test]
async fn native_identity_halves_are_preserved_independently() {
    let descriptor = binding("custom", "acme/edge", "family/model-a");
    let catalog = Catalog::new(vec![descriptor.clone()], None);
    let mut agent = definition("build");
    agent.model = Some(ModelSelection::Model {
        provider: ProviderId::new("acme/edge").expect("provider"),
        model: ModelId::new("family/model-a").expect("model"),
    });
    let resolved = resolved(agent, &catalog, &snapshot(&[]).await).expect("custom model");
    assert_eq!(resolved.binding().model.provider.as_str(), "acme/edge");
    assert_eq!(resolved.binding().model.model.as_str(), "family/model-a");
    assert_eq!(resolved.binding().model, descriptor.model);
}

#[tokio::test]
async fn ambiguous_native_identity_is_rejected() {
    let catalog = Catalog::new(
        vec![
            binding("one", "acme", "shared"),
            binding("two", "acme", "shared"),
        ],
        None,
    );
    let mut agent = definition("build");
    agent.model = Some(ModelSelection::Model {
        provider: ProviderId::new("acme").expect("provider"),
        model: ModelId::new("shared").expect("model"),
    });
    assert!(matches!(
        resolved(agent, &catalog, &snapshot(&[]).await),
        Err(AgentResolutionError::ModelSelection(
            SelectionError::AmbiguousModel { .. }
        ))
    ));
}

#[tokio::test]
async fn absent_model_requires_an_authorized_default() {
    let catalog = Catalog::new(vec![binding("other", "acme", "model")], None);
    assert!(matches!(
        resolved(definition("build"), &catalog, &snapshot(&[]).await),
        Err(AgentResolutionError::MissingDefaultBinding)
    ));
}

#[tokio::test]
async fn generation_is_validated_and_never_invented() {
    let descriptor = binding("primary", "acme", "model");
    let catalog = Catalog::new(vec![descriptor.clone()], Some(descriptor));
    let mut invalid = definition("build");
    invalid.generation.temperature = Some(f32::NAN);
    assert!(matches!(
        resolved(invalid, &catalog, &snapshot(&[]).await),
        Err(AgentResolutionError::InvalidGeneration(_))
    ));

    let resolved = resolved(definition("plain"), &catalog, &snapshot(&[]).await).expect("plain");
    assert_eq!(
        resolved.definition().generation,
        norte_core::GenerationParams::default()
    );
    assert_eq!(resolved.definition().reasoning, ReasoningRequest::default());
}

#[tokio::test]
async fn output_bounds_follow_the_sdk_descriptor() {
    let capabilities = norte_core::GenerationCapabilities::builder()
        .input(norte_core::Modality::Text)
        .output(norte_core::Modality::Text)
        .generation(
            norte_core::GenerationSupport::builder()
                .supported(norte_core::SupportedParam::MaxOutputTokens)
                .build(),
        )
        .max_output(1_000)
        .min_output(100)
        .build()
        .expect("capabilities");
    let descriptor = binding_with_capabilities("primary", "acme", "model", capabilities);
    let catalog = Catalog::new(vec![descriptor.clone()], Some(descriptor));
    let tools = snapshot(&[]).await;

    for requested in [50_u64, 2_000] {
        let mut agent = definition("build");
        agent.generation.max_output_tokens = Some(requested);
        let result = resolved(agent, &catalog, &tools);
        assert!(
            matches!(
                &result,
                Err(AgentResolutionError::IncompatibleCapabilities(_))
            ),
            "{requested}: {:?}",
            result.err().map(|error| format!("{error:?}"))
        );
    }

    let mut allowed = definition("build");
    allowed.generation.max_output_tokens = Some(500);
    assert!(resolved(allowed, &catalog, &tools).is_ok());
}

#[tokio::test]
async fn reasoning_is_checked_and_preserved_exactly() {
    let plain = binding("primary", "acme", "model");
    let catalog = Catalog::new(vec![plain.clone()], Some(plain));
    let mut incompatible = definition("build");
    incompatible.reasoning = ReasoningRequest::Effort(ReasoningEffort::High);
    assert!(matches!(
        resolved(incompatible, &catalog, &snapshot(&[]).await),
        Err(AgentResolutionError::IncompatibleCapabilities(_))
    ));

    let capable = binding_with_capabilities(
        "primary",
        "acme",
        "model",
        reasoning_capabilities([ReasoningEffort::High], true),
    );
    let catalog = Catalog::new(vec![capable.clone()], Some(capable));
    for requested in [
        ReasoningRequest::Effort(ReasoningEffort::High),
        ReasoningRequest::Budget(8_192),
    ] {
        let mut agent = definition("build");
        agent.reasoning = requested;
        let result = resolved(agent, &catalog, &snapshot(&[]).await).expect("compatible");
        assert_eq!(result.definition().reasoning, requested);
    }
}

#[tokio::test]
async fn tool_choice_is_checked_against_the_composed_tools() {
    let provider = provider("example.tools", &["search"], &[]);
    let tools = snapshot(&[provider_ref(&provider)]).await;
    let descriptor = binding_with_capabilities("primary", "acme", "model", tool_capabilities());
    let catalog = Catalog::new(vec![descriptor.clone()], Some(descriptor));

    let mut effective = definition("build");
    effective.tools.include = vec![north_tools::ToolSelector::Extension(extension_id(
        "example.tools",
    ))];
    effective.generation.tool_choice = Some(ToolChoice::Tool(tool_name("search")));
    assert!(resolved(effective, &catalog, &tools).is_ok());

    let mut missing = definition("build");
    missing.tools.include = vec![north_tools::ToolSelector::Extension(extension_id(
        "example.tools",
    ))];
    missing.generation.tool_choice = Some(ToolChoice::Tool(tool_name("absent")));
    assert!(matches!(
        resolved(missing, &catalog, &tools),
        Err(AgentResolutionError::IncompatibleCapabilities(_))
    ));
}
