//! Exercise both declarations through the same native SDK dispatch path.
use super::*;
use crate::Grants;
use norte_core::{CallId, ToolContext};

#[tokio::test]
async fn both_tools_have_independent_live_grants() -> Result<()> {
    let directory = tempfile::tempdir().map_err(Error::Io)?;
    std::fs::write(directory.path().join("allowed.txt"), b"authorized text").map_err(Error::Io)?;
    let grants = Grants::default();
    let tools = Tools::from_operator(Some(directory.path().into()), Some("1".into()), &grants)?;
    let context = ToolContext::new().with_call(CallId::new());
    let (registry, disclose) = tools.clone().bind(context.cancellation())?;
    assert_eq!(registry.len(), 2);
    let read = ToolName::new("read")?;
    let multiply = ToolName::new("multiply")?;
    let path = || serde_json::from_str(r#"{"path":"allowed.txt"}"#);
    let factors = || serde_json::from_str(r#"{"left":4,"right":7}"#);
    let output = registry.execute(&context, &read, path()?).await?;
    assert!(output.structured.is_some());
    let visible = disclose(&read, output.clone()).expect("authorized read");
    assert!(visible.structured.is_none());
    assert!(
        matches!(visible.parts.as_slice(), [norte_core::Part::Text(text)] if text.text.contains("authorized text"))
    );
    assert_eq!(
        disclose(&read, ToolOutput::error("private diagnostic")),
        Some(ToolOutput::error(
            "The tool could not complete the request."
        ))
    );
    assert!(disclose(&ToolName::new("unknown")?, output.clone()).is_none());
    grants.read.cancel();
    assert!(disclose(&read, output).is_none());
    assert!(registry.execute(&context, &read, path()?).await.is_err());
    let product = registry.execute(&context, &multiply, factors()?).await?;
    assert_eq!(
        disclose(&multiply, product.clone()),
        Some(ToolOutput::text("28"))
    );
    grants.calculator.cancel();
    assert!(disclose(&multiply, product).is_none());
    assert!(
        registry
            .execute(&context, &multiply, factors()?)
            .await
            .is_err()
    );
    let (fresh, _) = tools.bind(context.cancellation())?;
    assert!(fresh.is_empty());
    assert!(!context.is_cancelled());
    assert!(!grants.inference.is_cancelled());
    assert!(!grants.invoke.is_cancelled());
    Ok(())
}

#[test]
fn operator_selection_preserves_single_tool_and_empty_profiles() -> Result<()> {
    let grants = Grants::default();
    let directory = tempfile::tempdir().map_err(Error::Io)?;
    let root = Some(directory.path().into());
    let multiply = ToolName::new("multiply")?;
    let read = ToolName::new("read")?;
    let (registry, disclose) =
        Tools::from_operator(None, None, &grants)?.bind(Cancellation::new())?;
    assert!(registry.get(&multiply).is_some());
    assert!(registry.get(&read).is_none());
    assert!(disclose(&read, ToolOutput::text("private")).is_none());
    let (registry, disclose) =
        Tools::from_operator(root, None, &grants)?.bind(Cancellation::new())?;
    assert!(registry.get(&multiply).is_none());
    assert!(registry.get(&read).is_some());
    assert!(disclose(&multiply, ToolOutput::text("28")).is_none());
    let (registry, _) =
        Tools::from_operator(None, Some("0".into()), &grants)?.bind(Cancellation::new())?;
    assert!(registry.is_empty());
    assert!(Tools::from_operator(None, Some("yes".into()), &grants).is_err());
    Ok(())
}
