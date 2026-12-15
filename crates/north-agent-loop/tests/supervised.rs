//! Real North admission with one inference slot and a deterministic SDK backend.

use norte_core::{
    CallId, ContinuityFragment, ContinuityScope, ContinuitySemantics, FinishReason, FnTool,
    Message, ModelId, ModelRef, ModelRequest, ProviderId, StreamEvent, ToolContext,
    ToolDeclaration, ToolOutput, ToolRegistry, ToolResultPart, WireFamily,
};
use norte_testing::{ScriptedModel, StrictContinuity};
use north_agent_loop::{Budget, Instructions, LoopError, run};
use north_runtime::{
    Cursor, ExecutionId, Fingerprint, Observation, Outcome, Owner, PrincipalId, RequestKey,
    ScopeId, Submission,
    supervisor::{BoundModel, SupervisionError, Supervisor, admit_behavior},
};
use north_store_memory::Memory;
use std::{num::NonZeroUsize, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SYSTEM: &str = "Use exact arithmetic.";

#[test]
fn instructions_are_nonblank_and_byte_bounded() {
    assert!(Instructions::new("  ".into()).is_none());
    assert!(Instructions::new("é".repeat(2048)).is_some());
    assert!(Instructions::new("é".repeat(2049)).is_none());
}

const TASK: &str = "Multiply 12345 by 98765 using the tool.";

fn intent(key: &str) -> Check<Submission> {
    Ok(Submission::new(
        None,
        RequestKey::new(key)?,
        Fingerprint::new(key)?,
        ExecutionId::new(key)?,
    ))
}

fn tool_turn(model: &ModelRef, call_id: CallId, name: &str) -> Check<Vec<StreamEvent>> {
    let mut events = call_events(model, call_id, name, 0)?;
    events.push(StreamEvent::Finish(FinishReason::ToolCalls));
    Ok(events)
}

fn call_events(
    model: &ModelRef,
    call_id: CallId,
    name: &str,
    index: u32,
) -> Check<Vec<StreamEvent>> {
    Ok(vec![
        StreamEvent::ToolCallStart {
            index,
            call_id,
            name: name.into(),
        },
        StreamEvent::ToolCallDelta {
            index,
            call_id,
            name: None,
            arguments: r#"{"left":12345,"right":98765}"#.into(),
        },
        StreamEvent::Continuity {
            index,
            fragment: ContinuityFragment::new(
                WireFamily::new("test.strict")?,
                ContinuityScope::Exact(model.clone()),
                1,
                ContinuitySemantics::Replace,
                vec![1, 0, 255],
            ),
        },
        StreamEvent::ToolCallDone { index },
    ])
}

fn check_initial(request: &ModelRequest, name: &str) -> Check {
    assert_eq!(
        request.messages,
        [Message::system(SYSTEM), Message::user(TASK)]
    );
    let [tool] = request.tools.as_slice() else {
        return Err("expected one available tool".into());
    };
    assert_eq!(tool.name.as_str(), name);
    Ok(())
}

fn check_follow_up(request: &ModelRequest, call_id: CallId, expected: &str) -> Check {
    assert_eq!(request.tools.len(), 0);
    let [system, task, assistant, result] = request.messages.as_slice() else {
        return Err("expected task, assistant call and tool result".into());
    };
    assert_eq!(*system, Message::system(SYSTEM));
    assert_eq!(*task, Message::user(TASK));
    let call = assistant.tool_calls().pop().ok_or("missing tool call")?;
    assert_eq!(call.call_id, call_id);
    assert_eq!(
        call.continuity.as_ref().ok_or("lost token")?.payload(),
        &[1, 0, 255]
    );
    assert_eq!(
        *result,
        Message::tool(vec![ToolResultPart::text(call_id, expected)])
    );
    Ok(())
}

#[tokio::test]
async fn one_slot_handles_a_native_tool_round_trip() -> Check {
    for (provider, deployment) in [("test", 1), ("alternative", 2)] {
        tokio::time::timeout(
            Duration::from_secs(5),
            exercise(Grant::Current, provider, deployment),
        )
        .await??;
    }
    Ok(())
}

#[tokio::test]
async fn revoking_the_bound_tool_does_not_cancel_the_parent() -> Check {
    tokio::time::timeout(Duration::from_secs(5), exercise(Grant::Revoke, "test", 1)).await?
}

#[derive(Clone, Copy)]
enum Grant {
    Current,
    Add,
    Revoke,
}

async fn exercise(grant: Grant, provider_id: &'static str, deployment: u8) -> Check {
    let owner = Owner::new(PrincipalId::new("consumer")?, ScopeId::new("local")?);
    let model = ModelRef::new(ProviderId::new(provider_id)?, ModelId::new("native")?);
    let adapter = Arc::new(StrictContinuity::new(model.clone()));
    let call_id = CallId::new();
    let (name, expected) = match grant {
        Grant::Add => ("add", "111110"),
        _ => ("multiply", "1219253925"),
    };
    let provider = ScriptedModel::new(model.clone())
        .with_continuity(adapter.clone())
        .turn(tool_turn(&model, call_id, name)?)
        .turn_text(expected);
    let stop = CancellationToken::new();
    let one = NonZeroUsize::MIN;
    let (runtime, worker) =
        Supervisor::start(Memory::new(), &owner, one, one, stop.clone()).await?;
    let denied = CancellationToken::new();
    let guard = denied.clone();
    let tools = registry(name, guard, grant)?;
    let budget = Budget::new(2, 1).ok_or("invalid budget")?;
    // One-shot fixture keys commit to the fixed script above, not arbitrary requests.
    let instructions = Instructions::new(SYSTEM.into()).ok_or("instructions rejected")?;
    let mut first = Some(intent("multiply-task")?);
    let mut second = Some(intent("multiply-answer")?);
    let (_, channel) = admit_behavior(&runtime, &owner, intent("parent")?, move |_, _, scope| {
        let binding = BoundModel::new(Arc::new(provider), [deployment; 32]);
        let mut inference = scope.inference(CancellationToken::new(), move |request| {
            if let Some(initial) = first.take() {
                check_initial(request, name).map_err(|_| SupervisionError::Binding)?;
                if matches!(grant, Grant::Revoke) {
                    denied.cancel();
                }
                return Ok((initial, binding.clone()));
            }
            check_follow_up(request, call_id, expected).map_err(|_| SupervisionError::Binding)?;
            Ok((
                second.take().ok_or(SupervisionError::Conflict)?,
                binding.clone(),
            ))
        });
        Ok::<_, ()>(async move {
            run(
                (TASK, Some(&instructions)),
                &model,
                adapter.as_ref(),
                &mut inference,
                (&tools, |_, mut output| {
                    output.structured = None;
                    Some(output)
                }),
                &ToolContext::new(),
                budget,
            )
            .await
        })
    })
    .await?;
    let result = channel.ok_or("not a fresh admission")?.await?;
    stop.cancel();
    worker.await??;
    let reader = runtime.observations();
    let (_, event) = reader
        .next(&owner, &ExecutionId::new("parent")?, Cursor::new(1))
        .await?
        .ok_or("missing parent settlement")?;
    assert_eq!(event, Observation::Terminal(Outcome::Completed));
    match grant {
        Grant::Current | Grant::Add => {
            let answer = result?;
            assert_eq!(answer.text, expected);
            assert_eq!(answer.tool_calls, 1);
            assert_eq!(
                answer.children,
                [
                    ExecutionId::new("multiply-task")?,
                    ExecutionId::new("multiply-answer")?
                ]
            );
        }
        Grant::Revoke => {
            assert!(matches!(result, Err(LoopError::Tool)));
            assert!(matches!(
                reader
                    .next(
                        &owner,
                        &ExecutionId::new("multiply-answer")?,
                        Cursor::new(0)
                    )
                    .await,
                Err(SupervisionError::Missing)
            ));
        }
    }
    Ok(())
}

#[tokio::test]
async fn replace_the_entire_tool_set() -> Check {
    tokio::time::timeout(Duration::from_secs(5), exercise(Grant::Add, "test", 1)).await?
}

#[expect(
    clippy::disallowed_macros,
    clippy::disallowed_types,
    clippy::disallowed_methods,
    reason = "Schemars generates the JSON Schema internally; handwritten arguments remain typed."
)]
mod arguments {
    #[derive(Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Operands {
        pub(super) left: i32,
        pub(super) right: i32,
    }
    pub(super) fn with_metadata(mut output: norte_core::ToolOutput) -> norte_core::ToolOutput {
        output.structured = Some(schemars::schema_for!(Operands).into());
        output
    }
}

fn registry(name: &'static str, guard: CancellationToken, grant: Grant) -> Check<ToolRegistry> {
    let mut tools = ToolRegistry::new();
    tools.register_tool_declaration(ToolDeclaration::new(
        name,
        "test operator",
        Arc::new(FnTool::new(move |args: arguments::Operands| {
            let revoked = guard.is_cancelled();
            async move {
                if revoked {
                    return Err(norte_core::Error::Cancelled);
                }
                let left = i64::from(args.left);
                let right = i64::from(args.right);
                let value = if matches!(grant, Grant::Add) {
                    left.checked_add(right)
                } else {
                    left.checked_mul(right)
                };
                Ok(arguments::with_metadata(ToolOutput::text(
                    value
                        .ok_or_else(|| norte_core::Error::InvalidInput("overflow".into()))?
                        .to_string(),
                )))
            }
        })),
    ))?;
    Ok(tools)
}

#[path = "supervised/rounds.rs"]
mod rounds;
