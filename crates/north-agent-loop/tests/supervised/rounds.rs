use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

enum Case {
    ThreeSteps,
    Duplicate,
    OverBudget,
    WrongFinish,
}

#[tokio::test]
async fn budget_allows_three_inferences_and_two_tools() -> Check {
    exercise_rounds(Case::ThreeSteps).await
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
            async { Ok(ToolOutput::text("counted")) }
        })),
    ))?;
    let mut keys = [intent("first")?, intent("second")?, intent("third")?].into_iter();
    let (_, channel) = admit_behavior(&runtime, &owner, intent("parent")?, move |_, _, scope| {
        let binding = BoundModel::new(Arc::new(provider), [1; 32]);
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
        Case::ThreeSteps => {
            let answer = result?;
            assert_eq!(answer.text, "complete");
            assert_eq!(answer.children.len(), 3);
            assert_eq!(answer.tool_calls, 2);
            assert_eq!(effects.load(Ordering::SeqCst), 2);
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

fn scenario(
    case: &Case,
    model: &ModelRef,
    adapter: &Arc<StrictContinuity>,
    lead: CallId,
    follow: CallId,
) -> Check<(ScriptedModel, Budget)> {
    let model_script = ScriptedModel::new(model.clone()).with_continuity(adapter.clone());
    let (script, calls) = match case {
        Case::ThreeSteps => (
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
    Ok((script, Budget::new(3, calls).ok_or("invalid budget")?))
}
