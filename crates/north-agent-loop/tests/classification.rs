//! Native response classification preserves the committed provider message.
#![cfg(feature = "native")]
mod support;

use norte_core::{
    FinishReason, MessageStatus, Part, ReasoningPart, ReasoningVisibility, RefusalPart,
};
use support::{R, agents, host, inference, models};

async fn fixture(response: inference::Response) -> R<host::Fixture> {
    let mut registry = agents::Registry::new();
    registry.add(agents::definition("primary")?);
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    host::Fixture::start(host::Options {
        agents: registry.with_default("primary")?,
        models: catalog.with_default("primary")?,
        responses: vec![response],
        ..host::Options::default()
    })
    .await
}

#[tokio::test]
async fn terminal_reasons_preserve_native_parts_and_origin() -> R {
    for (reason, termination, status) in [
        (FinishReason::Stop, "Completed", MessageStatus::Complete),
        (
            FinishReason::Length,
            "OutputLimit",
            MessageStatus::Truncated,
        ),
        (FinishReason::Refusal, "Refused", MessageStatus::Complete),
        (
            FinishReason::ContentFilter,
            "ContentFiltered",
            MessageStatus::Complete,
        ),
        (
            FinishReason::Cancelled,
            "Cancelled",
            MessageStatus::Interrupted,
        ),
        (
            FinishReason::Other("vendor".to_owned()),
            "Interrupted",
            MessageStatus::Complete,
        ),
    ] {
        let parts = vec![
            Part::Reasoning(ReasoningPart {
                visibility: ReasoningVisibility::Summary,
                text: "reasoning".to_owned(),
                continuity: None,
            }),
            Part::Refusal(RefusalPart {
                text: "native refusal".to_owned(),
            }),
        ];
        let fixture = fixture(inference::Response::Native(parts.clone(), reason.clone())).await?;
        let result = fixture.result()?;
        assert!(
            result.contains(&format!("termination={termination}")),
            "{result}"
        );
        let history = fixture.history()?;
        let assistant = history.last().ok_or("missing assistant")?;
        assert_eq!(assistant.parts, parts);
        let origin = assistant.origin.as_ref().ok_or("missing origin")?;
        assert_eq!(origin.finish_reason, reason);
        assert_eq!(origin.status, status);
        fixture.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn invalid_tool_finish_combinations_never_execute_an_effect() -> R {
    for response in [
        inference::Response::Parts(Vec::new()),
        inference::Response::Native(
            vec![Part::ToolCall(norte_core::ToolCallPart {
                call_id: norte_core::CallId::new(),
                name: norte_core::ToolName::new("echo".to_owned())?,
                arguments: serde_json::Value::Null,
                continuity: None,
            })],
            FinishReason::Stop,
        ),
    ] {
        let fixture = fixture(response).await?;
        let result = fixture.result()?;
        assert!(result.contains("InvalidModelResponse"), "{result}");
        assert_eq!(fixture.inference.requests()?.len(), 1);
        fixture.stop().await?;
    }
    Ok(())
}
