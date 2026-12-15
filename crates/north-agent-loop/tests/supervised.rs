//! Real North admission with one inference slot and a deterministic SDK backend.

use norte_core::{
    CallId, ContinuityFragment, ContinuityScope, ContinuitySemantics, FinishReason, Message,
    ModelId, ModelRef, ModelRequest, ProviderId, StreamEvent, ToolResultPart, WireFamily,
};
use norte_testing::{ScriptedModel, StrictContinuity};
use north_agent_loop::{Calculator, LoopError, run};
use north_runtime::{
    Cursor, ExecutionId, Fingerprint, Observation, Outcome, Owner, PrincipalId, RequestKey,
    ScopeId, Submission,
    supervisor::{SupervisionError, Supervisor, admit_behavior_with_inference},
};
use north_store_memory::Memory;
use std::{num::NonZeroUsize, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

const TASK: &str = "Multiply 12345 by 98765 using the tool.";

fn intent(key: &str) -> Check<Submission> {
    Ok(Submission::new(
        None,
        RequestKey::new(key)?,
        Fingerprint::new(key)?,
        ExecutionId::new(key)?,
    ))
}

fn tool_turn(model: &ModelRef, call_id: CallId) -> Check<Vec<StreamEvent>> {
    Ok(vec![
        StreamEvent::ToolCallStart {
            index: 0,
            call_id,
            name: "multiply".into(),
        },
        StreamEvent::ToolCallDelta {
            index: 0,
            call_id,
            name: None,
            arguments: r#"{"left":12345,"right":98765}"#.into(),
        },
        StreamEvent::Continuity {
            index: 0,
            fragment: ContinuityFragment::new(
                WireFamily::new("test.strict")?,
                ContinuityScope::Exact(model.clone()),
                1,
                ContinuitySemantics::Replace,
                vec![1, 0, 255],
            ),
        },
        StreamEvent::ToolCallDone { index: 0 },
        StreamEvent::Finish(FinishReason::ToolCalls),
    ])
}

fn check_follow_up(request: &ModelRequest, call_id: CallId) -> Check {
    assert_eq!(request.tools.len(), 0);
    let [task, assistant, result] = request.messages.as_slice() else {
        return Err("expected task, assistant call and tool result".into());
    };
    assert_eq!(*task, Message::user(TASK));
    let call = assistant.tool_calls().pop().ok_or("missing tool call")?;
    assert_eq!(call.call_id, call_id);
    assert_eq!(
        call.continuity.as_ref().ok_or("lost token")?.payload(),
        &[1, 0, 255]
    );
    assert_eq!(
        *result,
        Message::tool(vec![ToolResultPart::text(call_id, "1219253925")])
    );
    Ok(())
}

#[tokio::test]
async fn one_slot_handles_a_native_tool_round_trip() -> Check {
    tokio::time::timeout(Duration::from_secs(5), exercise(Grant::Current)).await?
}

#[tokio::test]
async fn revoking_the_bound_tool_does_not_cancel_the_parent() -> Check {
    tokio::time::timeout(Duration::from_secs(5), exercise(Grant::Revoke)).await?
}

#[derive(Clone, Copy)]
enum Grant {
    Current,
    Revoke,
}

async fn exercise(grant: Grant) -> Check {
    let owner = Owner::new(PrincipalId::new("consumer")?, ScopeId::new("local")?);
    let model = ModelRef::new(ProviderId::new("test")?, ModelId::new("native")?);
    let adapter = Arc::new(StrictContinuity::new(model.clone()));
    let call_id = CallId::new();
    let provider = ScriptedModel::new(model.clone())
        .with_continuity(adapter.clone())
        .turn(tool_turn(&model, call_id)?)
        .turn_text("1219253925");
    let stop = CancellationToken::new();
    let one = NonZeroUsize::MIN;
    let (runtime, worker) =
        Supervisor::start(Memory::new(), provider, &owner, one, one, stop.clone()).await?;
    let denied = CancellationToken::new();
    let guard = denied.clone();
    let calculator = Calculator::new(move || !guard.is_cancelled());
    // One-shot fixture keys commit to the fixed script above, not arbitrary requests.
    let mut first = Some(intent("multiply-task")?);
    let mut second = Some(intent("multiply-answer")?);
    let (_, channel) = admit_behavior_with_inference(
        &runtime,
        &owner,
        intent("parent")?,
        CancellationToken::new(),
        move |request| {
            if let Some(initial) = first.take() {
                assert_eq!(request.messages, [Message::user(TASK)]);
                let [tool] = request.tools.as_slice() else {
                    return Err(SupervisionError::Binding);
                };
                assert_eq!(tool.name.as_str(), "multiply");
                if matches!(grant, Grant::Revoke) {
                    denied.cancel();
                }
                return Ok(initial);
            }
            check_follow_up(request, call_id).map_err(|_| SupervisionError::Binding)?;
            second.take().ok_or(SupervisionError::Conflict)
        },
        move |_, _, mut inference| {
            Ok::<_, ()>(async move {
                run(TASK, &model, adapter.as_ref(), &mut inference, &calculator).await
            })
        },
    )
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
        Grant::Current => {
            let answer = result?;
            assert_eq!(answer.text, "1219253925");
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
            assert!(matches!(result, Err(LoopError::Denied)));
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
