//! Test tool provider emitting nested mixed JSON (`d64`, `d65`) and wide arrays.
#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Integration test builds nested and wide JSON payloads for native ToolOutput::structured"
)]

use super::support::R;
use norte_core::{FnExecutor, Part, ToolContext, ToolDeclaration, ToolOutput};
use north_extension_api::{
    ApiCompatibility, Cardinality, Extension, ExtensionContext, ExtensionError, ExtensionId,
    ExtensionIdentity, ExtensionManifest, ExtensionName, ProvidedService, RequiredService,
    ServiceId,
};
use north_tools::{
    ToolContribution, ToolGroupId, ToolProvider, ToolProviderContract, ToolProviderError,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
struct DepthArgs {
    mode: String,
}

fn nested_mixed(depth: usize) -> Value {
    let mut current = json!("secret-depth-leaf");
    for level in 0..depth {
        current = if level % 2 == 0 {
            Value::Array(vec![current])
        } else {
            let mut map = serde_json::Map::new();
            map.insert("n".to_owned(), current);
            Value::Object(map)
        };
    }
    current
}

struct DepthExec;

#[async_trait::async_trait]
impl FnExecutor<DepthArgs, ToolOutput> for DepthExec {
    async fn call(&self, args: DepthArgs) -> norte_core::Result<ToolOutput> {
        let structured = match args.mode.as_str() {
            "d64" => nested_mixed(64),
            "d65" => nested_mixed(65),
            "wide" => Value::Array((0..500).map(|i| json!(i)).collect()),
            _ => json!(null),
        };
        Ok(ToolOutput {
            parts: vec![Part::text("ok")],
            structured: Some(structured),
            is_error: false,
        })
    }

    async fn call_with_context(
        &self,
        _: &ToolContext,
        args: DepthArgs,
    ) -> norte_core::Result<ToolOutput> {
        self.call(args).await
    }
}

struct DepthProvider;

#[async_trait::async_trait]
impl ToolProvider for DepthProvider {
    async fn tools(&self) -> Result<Vec<ToolContribution>, ToolProviderError> {
        let group = ToolGroupId::new("depth").map_err(ToolProviderError::unavailable)?;
        let decl =
            ToolDeclaration::<DepthArgs>::new("depth_probe", "emit json", Arc::new(DepthExec));
        Ok(vec![ToolContribution {
            function: Arc::new(decl),
            groups: BTreeSet::from([group]),
        }])
    }
}

pub struct DepthExt;

#[async_trait::async_trait]
impl Extension for DepthExt {
    async fn initialize(&mut self, ctx: &mut ExtensionContext<'_>) -> Result<(), ExtensionError> {
        ctx.publish::<ToolProviderContract>(Arc::new(DepthProvider))?;
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<(), ExtensionError> {
        Ok(())
    }
}

pub fn manifest(
    id: &str,
    provides: &[(&str, &str)],
    requires: &[(&str, &str)],
) -> R<ExtensionManifest> {
    let ver = semver::Version::parse("0.1.0")?;
    let identity = ExtensionIdentity::new(
        ExtensionId::new(id)?,
        ExtensionName::new(id)?,
        ver.clone(),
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
        ApiCompatibility::new(ver),
        prov,
        req,
    ))
}
