//! Every SDK generation field survives the TOML boundary unchanged.

#![allow(clippy::expect_used, reason = "test fixtures use valid constants")]

use super::{R, capabilities_for, published, write};
use crate::support::{Catalog, binding_with_capabilities, snapshot};
use norte_core::{GenerationParams, ReasoningEffort, ReasoningRequest};
use std::collections::BTreeMap;

#[tokio::test]
#[allow(clippy::too_many_lines, reason = "one table of independent SDK fields")]
async fn every_generation_field_survives_the_boundary() -> R {
    let cases = vec![
        (
            "temperature = 0.2",
            GenerationParams {
                temperature: Some(0.2),
                ..GenerationParams::default()
            },
        ),
        (
            "top_p = 0.95",
            GenerationParams {
                top_p: Some(0.95),
                ..GenerationParams::default()
            },
        ),
        (
            "top_k = 40",
            GenerationParams {
                top_k: Some(40),
                ..GenerationParams::default()
            },
        ),
        (
            "min_p = 0.05",
            GenerationParams {
                min_p: Some(0.05),
                ..GenerationParams::default()
            },
        ),
        (
            "top_a = 0.1",
            GenerationParams {
                top_a: Some(0.1),
                ..GenerationParams::default()
            },
        ),
        (
            "frequency_penalty = 0.5",
            GenerationParams {
                frequency_penalty: Some(0.5),
                ..GenerationParams::default()
            },
        ),
        (
            "presence_penalty = 0.25",
            GenerationParams {
                presence_penalty: Some(0.25),
                ..GenerationParams::default()
            },
        ),
        (
            "repetition_penalty = 1.05",
            GenerationParams {
                repetition_penalty: Some(1.05),
                ..GenerationParams::default()
            },
        ),
        (
            "logit_bias = { \"50256\" = -100.0 }",
            GenerationParams {
                logit_bias: Some(BTreeMap::from([("50256".to_owned(), -100.0)])),
                ..GenerationParams::default()
            },
        ),
        (
            "max_output_tokens = 512",
            GenerationParams {
                max_output_tokens: Some(512),
                ..GenerationParams::default()
            },
        ),
        (
            "stop_sequences = [\"END\"]",
            GenerationParams {
                stop_sequences: vec!["END".to_owned()],
                ..GenerationParams::default()
            },
        ),
        (
            "seed = 42",
            GenerationParams {
                seed: Some(42),
                ..GenerationParams::default()
            },
        ),
        (
            "logprobs = 5",
            GenerationParams {
                logprobs: Some(5),
                ..GenerationParams::default()
            },
        ),
        (
            "disable_parallel_tool_use = true",
            GenerationParams {
                disable_parallel_tool_use: Some(true),
                ..GenerationParams::default()
            },
        ),
    ];
    for (fragment, expected) in cases {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        write(
            root,
            "agents/build.toml",
            &format!(
                "id = \"build\"\nname = \"Build\"\n[instructions]\ntext = \"x\"\n[generation]\n{fragment}\n"
            ),
        )?;
        let registry = published(root).await?;
        let definition = registry.get(&"build".parse()?).ok_or("definition")?;
        let descriptor =
            binding_with_capabilities("primary", "acme", "model", capabilities_for(&definition));
        let catalog = Catalog::new(vec![descriptor.clone()], Some(descriptor));
        let agent = definition
            .resolve(&catalog, &snapshot(&[]).await)
            .map_err(|error| format!("{fragment}: {error:?}"))?;
        assert_eq!(agent.definition().generation, expected, "{fragment}");
    }
    Ok(())
}

#[tokio::test]
async fn every_reasoning_variant_survives_the_boundary() -> R {
    let cases = [
        ("mode = \"automatic\"", ReasoningRequest::Automatic),
        ("mode = \"disabled\"", ReasoningRequest::Disabled),
        (
            "mode = \"effort\"\nvalue = \"high\"",
            ReasoningRequest::Effort(ReasoningEffort::High),
        ),
        (
            "mode = \"budget\"\nvalue = 8192",
            ReasoningRequest::Budget(8_192),
        ),
    ];
    for (fragment, expected) in cases {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        write(
            root,
            "agents/build.toml",
            &format!(
                "id = \"build\"\nname = \"Build\"\n[instructions]\ntext = \"x\"\n[reasoning]\n{fragment}\n"
            ),
        )?;
        let registry = published(root).await?;
        let definition = registry.get(&"build".parse()?).ok_or("definition")?;
        let descriptor =
            binding_with_capabilities("primary", "acme", "model", capabilities_for(&definition));
        let catalog = Catalog::new(vec![descriptor.clone()], Some(descriptor));
        let agent = definition.resolve(&catalog, &snapshot(&[]).await)?;
        assert_eq!(agent.definition().reasoning, expected, "{fragment}");
    }
    Ok(())
}
