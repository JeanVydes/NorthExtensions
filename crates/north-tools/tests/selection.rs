//! Selection semantics: includes, excludes, aliases and typed rejections.
#![allow(
    clippy::disallowed_types,
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::expect_used,
    reason = "tool fixtures implement the SDK AnyFunction boundary, whose arguments and schemas are serde_json values, and use valid fixture constants"
)]

#[path = "common/mod.rs"]
mod common;

use common::{StubProvider, contribution, extension_id, group, provider_ref, tool_name};
use norte_core::ToolOutput;
use north_tools::{
    ToolCompositionError, ToolContribution, ToolSelection, ToolSelector, ToolSnapshot,
};
use std::sync::Arc;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn labelled(name: &str, output: &str) -> ToolContribution {
    let (tool, _) = common::StubTool::new(name, ToolOutput::text(output));
    contribution(&[], Arc::new(tool))
}

fn stub(name: &str, groups: &[&str]) -> ToolContribution {
    let (tool, _) = common::StubTool::new(name, ToolOutput::text(format!("{name} output")));
    contribution(groups, Arc::new(tool))
}

async fn snapshot() -> Check<ToolSnapshot> {
    let first = StubProvider::with(vec![
        stub("alpha", &["filesystem"]),
        stub("beta", &["filesystem", "networking"]),
    ]);
    let second = StubProvider::with(vec![stub("gamma", &[])]);
    Ok(
        ToolSnapshot::collect(&[provider_ref("first", first), provider_ref("second", second)])
            .await?,
    )
}

fn id(extension: &str, name: &str) -> north_tools::ToolId {
    north_tools::ToolId {
        extension: extension_id(extension),
        name: tool_name(name),
    }
}

fn selection(include: Vec<ToolSelector>) -> ToolSelection {
    ToolSelection {
        include,
        exclude: Vec::new(),
        aliases: Vec::new(),
    }
}

#[tokio::test]
async fn individual_extension_and_group_selection() -> Check {
    let snapshot = snapshot().await?;
    let single = snapshot.compose(&selection(vec![ToolSelector::Tool(id("first", "alpha"))]))?;
    assert_eq!(single.len(), 1);

    let by_extension = snapshot.compose(&selection(vec![ToolSelector::Extension(
        extension_id("first"),
    )]))?;
    assert_eq!(by_extension.len(), 2);

    let by_group = snapshot.compose(&selection(vec![ToolSelector::Group {
        extension: extension_id("first"),
        group: group("networking"),
    }]))?;
    assert_eq!(by_group.len(), 1);
    assert!(by_group.get(&tool_name("beta")).is_some());

    // A present extension with zero matching tools is valid and contributes none.
    let empty = snapshot.compose(&selection(vec![ToolSelector::Group {
        extension: extension_id("second"),
        group: group("absent"),
    }]));
    assert!(matches!(
        empty,
        Err(ToolCompositionError::UnknownGroup { .. })
    ));
    Ok(())
}

#[tokio::test]
async fn exclusion_removes_a_group_selected_tool() -> Check {
    let snapshot = snapshot().await?;
    let composed = snapshot.compose(&ToolSelection {
        include: vec![ToolSelector::Extension(extension_id("first"))],
        exclude: vec![ToolSelector::Tool(id("first", "beta"))],
        aliases: Vec::new(),
    })?;
    assert_eq!(composed.len(), 1);
    assert!(composed.get(&tool_name("alpha")).is_some());
    Ok(())
}

#[tokio::test]
async fn duplicate_selectors_register_once() -> Check {
    let snapshot = snapshot().await?;
    let composed = snapshot.compose(&selection(vec![
        ToolSelector::Tool(id("first", "alpha")),
        ToolSelector::Extension(extension_id("first")),
        ToolSelector::Group {
            extension: extension_id("first"),
            group: group("filesystem"),
        },
    ]))?;
    assert_eq!(composed.len(), 2);
    Ok(())
}

#[tokio::test]
async fn empty_selection_selects_nothing() -> Check {
    let snapshot = snapshot().await?;
    assert!(snapshot.compose(&ToolSelection::default())?.is_empty());
    Ok(())
}

#[tokio::test]
async fn unknown_references_are_rejected() -> Check {
    let snapshot = snapshot().await?;
    for (selector, expected) in [
        (ToolSelector::Tool(id("first", "missing")), "UnknownTool"),
        (ToolSelector::Tool(id("ghost", "alpha")), "UnknownTool"),
        (
            ToolSelector::Extension(extension_id("ghost")),
            "UnknownExtension",
        ),
        (
            ToolSelector::Group {
                extension: extension_id("ghost"),
                group: group("filesystem"),
            },
            "UnknownExtension",
        ),
        (
            ToolSelector::Group {
                extension: extension_id("first"),
                group: group("ghost"),
            },
            "UnknownGroup",
        ),
    ] {
        let Err(error) = snapshot.compose(&selection(vec![selector])) else {
            return Err(format!("{expected} must be rejected").into());
        };
        let text = format!("{error:?}");
        assert!(text.contains(expected), "{expected}: {text}");
    }
    Ok(())
}

#[tokio::test]
async fn same_exposed_name_collides_without_aliases() -> Check {
    let first = StubProvider::with(vec![stub("search", &[])]);
    let second = StubProvider::with(vec![stub("search", &[])]);
    let snapshot = ToolSnapshot::collect(&[
        provider_ref("filesystem", first),
        provider_ref("web", second),
    ])
    .await?;
    let error = snapshot.compose(&selection(vec![
        ToolSelector::Extension(extension_id("filesystem")),
        ToolSelector::Extension(extension_id("web")),
    ]));
    assert!(matches!(error, Err(ToolCompositionError::NameCollision(_))));
    Ok(())
}

#[tokio::test]
async fn aliases_disambiguate_and_execute_the_correct_executors() -> Check {
    // Both executions are awaited sequentially; this proves the correct
    // executor per exposed name, not concurrent execution.
    let first = StubProvider::with(vec![labelled("search", "filesystem output")]);
    let second = StubProvider::with(vec![labelled("search", "web output")]);
    let snapshot = ToolSnapshot::collect(&[
        provider_ref("filesystem", first),
        provider_ref("web", second),
    ])
    .await?;
    let composed = snapshot.compose(&ToolSelection {
        include: vec![
            ToolSelector::Extension(extension_id("filesystem")),
            ToolSelector::Extension(extension_id("web")),
        ],
        exclude: Vec::new(),
        aliases: vec![
            north_tools::ToolAlias {
                tool: id("filesystem", "search"),
                exposed_name: tool_name("file_search"),
            },
            north_tools::ToolAlias {
                tool: id("web", "search"),
                exposed_name: tool_name("web_search"),
            },
        ],
    })?;
    let context = norte_core::ToolContext::new();
    let file = composed
        .execute(&context, &tool_name("file_search"), serde_json::json!({}))
        .await?;
    let web = composed
        .execute(&context, &tool_name("web_search"), serde_json::json!({}))
        .await?;
    let text_of = |output: &ToolOutput| -> String {
        match output.parts.first() {
            Some(norte_core::Part::Text(part)) => part.text.clone(),
            _ => String::new(),
        }
    };
    assert_eq!(text_of(&file), "filesystem output");
    assert_eq!(text_of(&web), "web output");
    Ok(())
}

#[tokio::test]
async fn invalid_alias_uses_are_rejected() -> Check {
    let snapshot = snapshot().await?;
    let unselected = ToolSelection {
        include: vec![ToolSelector::Tool(id("first", "alpha"))],
        exclude: Vec::new(),
        aliases: vec![north_tools::ToolAlias {
            tool: id("first", "beta"),
            exposed_name: tool_name("renamed"),
        }],
    };
    assert!(matches!(
        snapshot.compose(&unselected),
        Err(ToolCompositionError::AliasForUnselectedTool(_))
    ));

    let duplicate = ToolSelection {
        include: vec![ToolSelector::Tool(id("first", "alpha"))],
        exclude: Vec::new(),
        aliases: vec![
            north_tools::ToolAlias {
                tool: id("first", "alpha"),
                exposed_name: tool_name("one"),
            },
            north_tools::ToolAlias {
                tool: id("first", "alpha"),
                exposed_name: tool_name("two"),
            },
        ],
    };
    assert!(matches!(
        snapshot.compose(&duplicate),
        Err(ToolCompositionError::DuplicateAlias(_))
    ));
    Ok(())
}
