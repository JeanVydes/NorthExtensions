//! Rejected settlements leave the same JSONL conversation usable.
use super::{R, catalog, config, host, inference::Response, registry, tools};
use norte_core::{CallId, FinishReason, Part, Role, ToolCallPart, ToolName};

const PROVIDER: &str = "example.tool-provider-a";

fn options(responses: Vec<Response>, scenario: String) -> R<host::Options> {
    let selection = north_tools::ToolSelector::Group {
        extension: north_extension_api::ExtensionId::new(PROVIDER)?,
        group: north_tools::ToolGroupId::new("filesystem")?,
    };
    Ok(host::Options {
        agents: registry(vec![selection])?,
        models: catalog()?,
        tools: vec![config(PROVIDER, "echo", "filesystem", false)],
        responses,
        scenario,
        ..host::Options::default()
    })
}

fn call(id: CallId) -> R<Part> {
    Ok(Part::ToolCall(ToolCallPart {
        call_id: id,
        name: ToolName::new("echo")?,
        arguments: super::call("echo")?.arguments,
        continuity: None,
    }))
}

async fn reopen(fixture: host::Fixture) -> R {
    let id = fixture.conversation()?;
    let before = fixture.history()?;
    let fixture = fixture
        .restart(options(
            vec![Response::Text("after restart".into())],
            format!("conversation={id}\nprompt=resume\n"),
        )?)
        .await?;
    assert_eq!(fixture.conversation()?, id);
    assert!(fixture.result()?.contains("termination=Completed"));
    let after = fixture.history()?;
    assert!(after.starts_with(&before));
    assert_eq!(after.len(), before.len().checked_add(2).ok_or("length")?);
    assert_eq!(after.last().ok_or("assistant")?.text(), "after restart");
    assert_eq!(tools::calls(&fixture.root, PROVIDER)?, Vec::<String>::new());
    fixture.stop().await
}

#[tokio::test]
async fn malformed_batches_leave_only_the_user_turn_and_allow_continuation() -> R {
    let part = call(CallId::new())?;
    for (bad, error) in [
        (
            Response::Parts(vec![part.clone(), part.clone()]),
            "DuplicateToolCall",
        ),
        (
            Response::Native(vec![part.clone()], FinishReason::Stop),
            "InvalidModelResponse",
        ),
        (
            Response::Finish(FinishReason::ToolCalls),
            "InvalidModelResponse",
        ),
        (
            Response::EvidenceFailure(vec![part.clone(), part.clone()]),
            "DuplicateToolCall",
        ),
    ] {
        let fixture = host::Fixture::start(options(
            vec![bad, Response::Text("continued".into())],
            "runs=2\n".into(),
        )?)
        .await?;
        let result = fixture.result()?;
        assert!(
            result
                .lines()
                .any(|line| line.starts_with("run=0 error=") && line.contains(error)),
            "{result}"
        );
        assert!(result.contains("run=1 termination=Completed"), "{result}");
        let history = fixture.history()?;
        let roles: Vec<_> = history.iter().map(|m| m.role).collect();
        assert_eq!(roles, [Role::User, Role::User, Role::Assistant]);
        assert_eq!(history.last().ok_or("assistant")?.text(), "continued");
        assert_eq!(fixture.inference.requests()?.len(), 2);
        assert_eq!(tools::calls(&fixture.root, PROVIDER)?, Vec::<String>::new());
        reopen(fixture).await?;
    }
    Ok(())
}

#[tokio::test]
async fn earlier_committed_call_cannot_be_reused_after_restart() -> R {
    let part = call(CallId::new())?;
    let fixture = host::Fixture::start(options(
        vec![
            Response::Parts(vec![part.clone()]),
            Response::Text("first".into()),
        ],
        "prompt=first\n".into(),
    )?)
    .await?;
    assert_eq!(tools::calls(&fixture.root, PROVIDER)?, ["payload"]);
    let before = fixture.history()?;
    assert_eq!(before.len(), 4);
    let id = fixture.conversation()?;
    let fixture = fixture
        .restart(options(
            vec![Response::Parts(vec![call(CallId::new())?, part])],
            format!("conversation={id}\nprompt=second\n"),
        )?)
        .await?;
    assert!(fixture.result()?.contains("DuplicateToolCall"));
    let history = fixture.history()?;
    assert!(history.starts_with(&before));
    assert_eq!(history.len(), 5);
    assert_eq!(history.last().ok_or("user")?.role, Role::User);
    assert_eq!(tools::calls(&fixture.root, PROVIDER)?, Vec::<String>::new());
    reopen(fixture).await
}

#[tokio::test]
async fn valid_batch_survives_evidence_failure_without_effects() -> R {
    let parts = vec![Part::text("native"), call(CallId::new())?];
    let fixture = host::Fixture::start(options(
        vec![Response::EvidenceFailure(parts.clone())],
        "prompt=first\n".into(),
    )?)
    .await?;
    assert!(fixture.result()?.contains("ContinuityEvidence"));
    let history = fixture.history()?;
    assert_eq!(history.len(), 3);
    assert_eq!(history.get(1).ok_or("assistant")?.parts, parts);
    let settled = history.get(2).ok_or("settled tool result")?;
    assert_eq!(settled.role, Role::Tool);
    assert!(settled.parts.iter().any(|part| matches!(
        part,
        Part::ToolResult(result) if result.is_error
    )));
    assert_eq!(tools::calls(&fixture.root, PROVIDER)?, Vec::<String>::new());
    fixture.stop().await
}
