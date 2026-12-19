use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

enum Case {
    ThreeSteps,
    Compact,
    ContextTooSmall,
    Duplicate,
    OverBudget,
    WrongFinish,
}

#[tokio::test]
async fn budget_allows_three_inferences_and_two_tools() -> Check {
    exercise_rounds(Case::ThreeSteps).await
}

#[tokio::test]
async fn context_projection_preserves_the_latest_native_group() -> Check {
    exercise_rounds(Case::Compact).await
}

#[tokio::test]
async fn impossible_projection_never_dispatches_another_inference_or_tool() -> Check {
    exercise_rounds(Case::ContextTooSmall).await
}

#[tokio::test]
async fn rejects_malformed_batches_before_dispatch() -> Check {
    for case in [Case::Duplicate, Case::OverBudget, Case::WrongFinish] {
        exercise_rounds(case).await?;
    }
    Ok(())
}

async fn exercise_rounds(case: Case) -> Check {
    tokio::time::timeout(Duration::from_secs(5), run_case(case)).await?
}

async fn run_case(case: Case) -> Check {
    let owner = Owner::new(PrincipalId::new("consumer")?, ScopeId::new("local")?);
    let model = ModelRef::new(ProviderId::new("test")?, ModelId::new("native")?);
    let adapter = Arc::new(StrictContinuity::new(model.clone()));
    let lead = CallId::new();
    let follow = CallId::new();
    let (provider, budget) = scenario(&case, &model, &adapter, lead, follow)?;
    let provider = Arc::new(provider);
    let captured = provider.clone();
    let stop = CancellationToken::new();
    let (runtime, worker) = Supervisor::start(
        Memory::new(),
        &owner,
        NonZeroUsize::MIN,
        NonZeroUsize::MIN,
        stop.clone(),
    )
    .await?;
    let effects = Arc::new(AtomicUsize::new(0));
    let counter = effects.clone();
    let mut tools = ToolRegistry::new();
    tools.register_tool_declaration(ToolDeclaration::new(
        "count",
        "Count fixture effects",
        Arc::new(FnTool::new(move |_: arguments::Operands| {
            counter.fetch_add(1, Ordering::SeqCst);
            async { Ok(ToolOutput::text("é".repeat(40))) }
        })),
    ))?;
    let mut keys = [intent("first")?, intent("second")?, intent("third")?].into_iter();
    let (_, channel) = admit_behavior(&runtime, &owner, intent("parent")?, move |_, _, scope| {
        let binding = BoundModel::new(provider, [1; 32]);
        let mut inference = scope.inference(CancellationToken::new(), move |_| {
            Ok((
                keys.next().ok_or(SupervisionError::Binding)?,
                binding.clone(),
            ))
        });
        Ok::<_, ()>(async move {
            run(
                (TASK, None),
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
    let result = channel.ok_or("not freshly admitted")?.await?;
    stop.cancel();
    worker.await??;
    match case {
        Case::ThreeSteps | Case::Compact => {
            let answer = result?;
            assert_eq!(answer.text, "complete");
            assert_eq!(answer.children.len(), 3);
            assert_eq!(answer.tool_calls, 2);
            assert_eq!(effects.load(Ordering::SeqCst), 2);
            let compact = matches!(case, Case::Compact);
            assert!(
                captured
                    .requests()
                    .iter()
                    .all(|request| request.params.max_output_tokens
                        == if compact { None } else { Some(73) }),
                "every inference carries the exact chosen parameter, including omission"
            );
            check_projection(&captured, lead, follow, compact)?;
        }
        Case::ContextTooSmall => {
            assert!(matches!(result, Err(LoopError::ContextLimit)));
            assert_eq!(effects.load(Ordering::SeqCst), 1);
            assert_eq!(captured.requests().len(), 1);
        }
        Case::Duplicate | Case::WrongFinish => {
            assert!(matches!(result, Err(LoopError::Incomplete)));
            assert_eq!(effects.load(Ordering::SeqCst), 0);
        }
        Case::OverBudget => {
            assert!(matches!(result, Err(LoopError::Limit)));
            assert_eq!(effects.load(Ordering::SeqCst), 0);
        }
    }
    Ok(())
}

fn check_projection(
    provider: &ScriptedModel,
    lead: CallId,
    follow: CallId,
    compact: bool,
) -> Check {
    let requests = provider.requests();
    let [_, second, third] = requests.as_slice() else {
        return Err("expected three exact inference requests".into());
    };
    let old = "é".repeat(40);
    assert_eq!(
        second.messages.last(),
        Some(&Message::tool(vec![ToolResultPart::text(
            lead,
            old.clone()
        )]))
    );
    let [_, first_call, first_result, second_call, second_result] = third.messages.as_slice()
    else {
        return Err("lost a native call/result group".into());
    };
    let first_calls = first_call.tool_calls();
    let second_calls = second_call.tool_calls();
    let ([first], [second]) = (first_calls.as_slice(), second_calls.as_slice()) else {
        return Err("missing exact call identities".into());
    };
    assert_eq!(first.call_id, lead);
    assert_eq!(second.call_id, follow);
    assert_eq!(
        first
            .continuity
            .as_ref()
            .ok_or("lost first opaque token")?
            .payload(),
        &[1, 0, 255]
    );
    let expected = if compact {
        "[earlier tool output omitted]"
    } else {
        &old
    };
    assert_eq!(
        *first_result,
        Message::tool(vec![ToolResultPart::text(lead, expected)])
    );
    assert_eq!(
        *second_result,
        Message::tool(vec![ToolResultPart::text(follow, old)])
    );
    Ok(())
}

fn scenario(
    case: &Case,
    model: &ModelRef,
    adapter: &Arc<StrictContinuity>,
    lead: CallId,
    follow: CallId,
) -> Check<(ScriptedModel, Budget)> {
    let model_script = ScriptedModel::new(model.clone()).with_continuity(adapter.clone());
    let (script, calls) = match case {
        Case::ThreeSteps | Case::Compact | Case::ContextTooSmall => (
            model_script
                .turn(tool_turn(model, lead, "count")?)
                .turn(tool_turn(model, follow, "count")?)
                .turn_text("complete"),
            2,
        ),
        Case::Duplicate | Case::OverBudget | Case::WrongFinish => {
            let mut batch = call_events(model, lead, "count", 0)?;
            if matches!(case, Case::Duplicate | Case::OverBudget) {
                let second = if matches!(case, Case::Duplicate) {
                    lead
                } else {
                    follow
                };
                batch.extend(call_events(model, second, "count", 1)?);
            }
            let finish = if matches!(case, Case::WrongFinish) {
                FinishReason::Stop
            } else {
                FinishReason::ToolCalls
            };
            batch.push(StreamEvent::Finish(finish));
            (
                model_script.turn(batch),
                if matches!(case, Case::OverBudget) {
                    1
                } else {
                    4
                },
            )
        }
    };
    let tokens = if matches!(case, Case::Compact) {
        None
    } else {
        Some(std::num::NonZeroU64::try_from(73_u64)?)
    };
    let budget = Budget::new(3, calls, tokens).ok_or("invalid budget")?;
    let budget = match case {
        Case::Compact => {
            budget.with_visible_tool_text_limit(NonZeroUsize::new(110).ok_or("limit")?)
        }
        Case::ContextTooSmall => {
            budget.with_visible_tool_text_limit(NonZeroUsize::new(79).ok_or("limit")?)
        }
        _ => budget,
    };
    Ok((script, budget))
}
