//! Tool selection composed through `north-tools` for two consumer agents.

#[path = "support/mod.rs"]
mod support;

use north_agents::{AgentResolutionError, AgentDefinition};
use north_tools::{
    ToolAlias, ToolCompositionError, ToolId, ToolSelection, ToolSelector, ToolSnapshot,
};
use norte_core::ToolName;
use support::{
    Catalog, binding_with_capabilities, definition, extension_id, provider, provider_ref,
    snapshot, tool_capabilities, tool_name,
};
use std::sync::Arc;

fn catalog() -> Catalog {
    let descriptor = binding_with_capabilities("primary", "acme", "model", tool_capabilities());
    Catalog::new(vec![descriptor.clone()], Some(descriptor))
}

fn resolved(
    agent: AgentDefinition,
    tools: &ToolSnapshot,
) -> Result<north_agents::ResolvedAgent, AgentResolutionError> {
    Arc::new(agent).resolve(&catalog(), tools)
}

fn with_tools(selection: ToolSelection) -> AgentDefinition {
    let mut agent = definition("build");
    agent.tools = selection;
    agent
}

#[tokio::test]
async fn each_agent_receives_its_own_tool_set() {
    let a = provider("example.provider-a", &["search", "read"], &["filesystem"]);
    let b = provider("example.provider-b", &["search", "web"], &["network"]);
    let tools = snapshot(&[provider_ref(&a), provider_ref(&b)]).await;

    let from_a = resolved(
        with_tools(ToolSelection {
            include: vec![ToolSelector::Extension(extension_id("example.provider-a"))],
            ..ToolSelection::default()
        }),
        &tools,
    )
    .expect("provider a");
    let from_b = resolved(
        with_tools(ToolSelection {
            include: vec![ToolSelector::Extension(extension_id("example.provider-b"))],
            ..ToolSelection::default()
        }),
        &tools,
    )
    .expect("provider b");

    let names_a: Vec<ToolName> = from_a
        .tools()
        .registry()
        .specs()
        .into_iter()
        .map(|spec| spec.name)
        .collect();
    let names_b: Vec<ToolName> = from_b
        .tools()
        .registry()
        .specs()
        .into_iter()
        .map(|spec| spec.name)
        .collect();
    assert_eq!(names_a, vec![tool_name("read"), tool_name("search")]);
    assert_eq!(names_b, vec![tool_name("search"), tool_name("web")]);
    assert_eq!(a.executions(), 0, "resolution runs no executor");
    assert_eq!(b.executions(), 0, "resolution runs no executor");
}

#[tokio::test]
async fn group_exact_exclusion_and_alias_follow_north_tools() {
    let a = provider("example.provider-a", &["search", "read"], &["filesystem"]);
    let tools = snapshot(&[provider_ref(&a)]).await;

    let grouped = resolved(
        with_tools(ToolSelection {
            include: vec![ToolSelector::Group {
                extension: extension_id("example.provider-a"),
                group: north_tools::ToolGroupId::new("filesystem").expect("group"),
            }],
            ..ToolSelection::default()
        }),
        &tools,
    )
    .expect("group");
    assert_eq!(grouped.tools().registry().len(), 2);

    let exact_and_excluded = resolved(
        with_tools(ToolSelection {
            include: vec![
                ToolSelector::Extension(extension_id("example.provider-a")),
                ToolSelector::Tool(ToolId {
                    extension: extension_id("example.provider-a"),
                    name: tool_name("search"),
                }),
            ],
            exclude: vec![ToolSelector::Tool(ToolId {
                extension: extension_id("example.provider-a"),
                name: tool_name("read"),
            })],
            aliases: vec![ToolAlias {
                tool: ToolId {
                    extension: extension_id("example.provider-a"),
                    name: tool_name("search"),
                },
                exposed_name: tool_name("lookup"),
            }],
        }),
        &tools,
    )
    .expect("exact");
    assert_eq!(exact_and_excluded.tools().registry().len(), 1);
    let identity = exact_and_excluded
        .tools()
        .identity(&tool_name("lookup"))
        .expect("alias identity");
    assert_eq!(identity.extension, extension_id("example.provider-a"));
    assert_eq!(identity.name, tool_name("search"));
}

#[tokio::test]
async fn empty_selection_means_no_tools() {
    let a = provider("example.provider-a", &["search"], &[]);
    let tools = snapshot(&[provider_ref(&a)]).await;
    let resolved = resolved(with_tools(ToolSelection::default()), &tools).expect("empty");
    assert_eq!(resolved.tools().registry().len(), 0);
}

#[tokio::test]
async fn collisions_unknowns_and_unsupported_models_are_typed_failures() {
    let a = provider("example.provider-a", &["search"], &[]);
    let b = provider("example.provider-b", &["search"], &[]);
    let tools = snapshot(&[provider_ref(&a), provider_ref(&b)]).await;

    let colliding = with_tools(ToolSelection {
        include: vec![
            ToolSelector::Extension(extension_id("example.provider-a")),
            ToolSelector::Extension(extension_id("example.provider-b")),
        ],
        ..ToolSelection::default()
    });
    assert!(matches!(
        resolved(colliding, &tools),
        Err(AgentResolutionError::ToolComposition(
            ToolCompositionError::NameCollision(_)
        ))
    ));

    let unknown_tool = with_tools(ToolSelection {
        include: vec![ToolSelector::Tool(ToolId {
            extension: extension_id("example.provider-a"),
            name: tool_name("absent"),
        })],
        ..ToolSelection::default()
    });
    assert!(matches!(
        resolved(unknown_tool, &tools),
        Err(AgentResolutionError::ToolComposition(
            ToolCompositionError::UnknownTool(_)
        ))
    ));

    let unknown_extension = with_tools(ToolSelection {
        include: vec![ToolSelector::Extension(extension_id("example.absent"))],
        ..ToolSelection::default()
    });
    assert!(matches!(
        resolved(unknown_extension, &tools),
        Err(AgentResolutionError::ToolComposition(
            ToolCompositionError::UnknownExtension(_)
        ))
    ));

    let plain = binding_with_capabilities(
        "primary",
        "acme",
        "model",
        support::text_capabilities(),
    );
    let plain_catalog = Catalog::new(vec![plain.clone()], Some(plain));
    let mut selecting = definition("build");
    selecting.tools.include = vec![ToolSelector::Extension(extension_id("example.provider-a"))];
    assert!(matches!(
        Arc::new(selecting).resolve(&plain_catalog, &tools),
        Err(AgentResolutionError::IncompatibleCapabilities(_))
    ));
}

#[tokio::test]
async fn snapshots_are_immutable_after_new_contributions() {
    let a = provider("example.provider-a", &["search"], &[]);
    let first = snapshot(&[provider_ref(&a)]).await;
    let before = first.list();
    let b = provider("example.provider-b", &["web"], &[]);
    let second = snapshot(&[provider_ref(&a), provider_ref(&b)]).await;
    assert_eq!(first.list().len(), before.len());
    assert_eq!(second.list().len(), before.len() + 1);
}
