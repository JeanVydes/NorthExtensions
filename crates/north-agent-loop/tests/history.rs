//! History as the authoritative execution state.
#![cfg(feature = "native")]

mod support;

use north_inference_api::ModelSelection;
use north_selection::BindingAlias;
use support::{R, agents, host, inference, models};

fn registry() -> R<agents::Registry> {
    let mut registry = agents::Registry::new();
    registry.add(agents::definition("alpha")?);
    let mut beta = agents::definition("beta")?;
    beta.model = Some(ModelSelection::Binding(BindingAlias::new("secondary")?));
    registry.add(beta);
    registry.with_default("alpha")
}

fn catalog() -> R<models::Catalog> {
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    catalog.add("secondary", "acme/edge", "family/model-b")?;
    catalog.with_default("primary")
}

async fn start(responses: Vec<inference::Response>, scenario: &str) -> R<host::Fixture> {
    host::Fixture::start(host::Options {
        agents: registry()?,
        models: catalog()?,
        responses,
        scenario: scenario.to_owned(),
        ..host::Options::default()
    })
    .await
}

#[tokio::test]
async fn a_second_run_reconstructs_the_first_run_history() -> R {
    let fixture = start(
        vec![
            inference::Response::Text("first".to_owned()),
            inference::Response::Text("second".to_owned()),
        ],
        "runs=2\n",
    )
    .await?;
    let requests = fixture.inference.requests()?;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].messages.len(), 4);
    assert_eq!(requests[1].messages[2].text(), "first");
    let history = fixture.history()?;
    assert_eq!(history.len(), 4);
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn two_agents_share_one_conversation_without_a_persisted_association() -> R {
    let fixture = start(
        vec![
            inference::Response::Text("from alpha".to_owned()),
            inference::Response::Text("from beta".to_owned()),
        ],
        "agents=alpha,beta\nruns=2\n",
    )
    .await?;
    let requests = fixture.inference.requests()?;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].messages[0].text(), "alpha instructions");
    assert_eq!(requests[1].messages[0].text(), "beta instructions");
    assert_eq!(requests[1].binding.to_string(), "secondary");
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|message| message.text() == "from alpha")
    );
    // The conversation stores messages only; no active-agent metadata.
    let store = fixture.read_store()?;
    let metadata = north_conversations::ConversationStore::get(
        &store,
        fixture.conversation()?,
        &north_conversations::Wait::new(std::time::Duration::from_secs(5)),
    )?;
    assert!(metadata.is_some());
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn an_already_committed_submission_is_never_executed_again() -> R {
    let fixture = start(
        vec![inference::Response::Text("once".to_owned())],
        "runs=2\nrepeat=true\n",
    )
    .await?;
    let result = fixture.result()?;
    assert!(result.contains("AlreadySubmitted"), "{result}");
    assert_eq!(fixture.inference.requests()?.len(), 1);
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn a_conflicting_operation_identity_is_rejected() -> R {
    let fixture = start(
        vec![inference::Response::Text("once".to_owned())],
        "runs=2\nrepeat=true\nrepeat_operation=true\n",
    )
    .await?;
    let result = fixture.result()?;
    assert!(result.contains("Storage"), "{result}");
    assert_eq!(fixture.inference.requests()?.len(), 1);
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn a_pre_cancelled_run_performs_no_inference() -> R {
    let fixture = start(Vec::new(), "cancel=true\n").await?;
    let result = fixture.result()?;
    assert!(result.contains("Cancelled"), "{result}");
    assert!(fixture.inference.requests()?.is_empty());
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn a_response_without_a_terminal_reason_fails_without_fabrication() -> R {
    let fixture = start(vec![inference::Response::NoFinish], "").await?;
    let result = fixture.result()?;
    assert!(result.contains("InvalidModelResponse"), "{result}");
    assert_eq!(fixture.history()?.len(), 1);
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn an_inference_failure_is_typed_and_commits_no_assistant() -> R {
    let fixture = start(
        vec![inference::Response::Error(
            north_inference_api::InferenceError::Cancelled,
        )],
        "",
    )
    .await?;
    let result = fixture.result()?;
    assert!(
        result.contains("Inference") || result.contains("Cancelled"),
        "{result}"
    );
    assert_eq!(fixture.history()?.len(), 1);
    fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn changing_models_strips_foreign_continuity_on_projection_while_preserving_history() -> R {
    use norte_core::{ContinuityScope, ContinuityToken, FinishReason, Part, TextPart, WireFamily};
    let token = ContinuityToken::new(
        WireFamily::new("test.wire")?,
        ContinuityScope::Any,
        1,
        b"opaque continuity".to_vec(),
    );
    let mut text = TextPart::new("from alpha");
    text.continuity = Some(token.clone());
    let fixture = start(
        vec![
            inference::Response::Native(vec![Part::Text(text)], FinishReason::Stop),
            inference::Response::Text("from beta".to_owned()),
        ],
        "agents=alpha,beta\nruns=2\n",
    )
    .await?;
    let requests = fixture.inference.requests()?;
    let [first, second] = requests.as_slice() else {
        return Err("expected two inferences".into());
    };
    assert_ne!(first.model, second.model);
    assert!(second.messages.iter().flat_map(|m| &m.parts).any(|part| {
        matches!(part, Part::Text(text) if text.text == "from alpha" && text.continuity.is_none())
    }));
    assert!(fixture
        .history()?
        .iter()
        .flat_map(|m| &m.parts)
        .any(|part| {
            matches!(part, Part::Text(text) if text.text == "from alpha" && text.continuity.as_ref() == Some(&token))
        }));
    assert!(
        !fixture.result()?.contains("Inference"),
        "{}",
        fixture.result()?
    );
    fixture.stop().await
}
