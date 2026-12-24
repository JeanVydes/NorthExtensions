//! Conversation operation checks for the full production composition.
use north_domain::NorthDomain;
use super::production::{invoke, invoke_with, returned, returned_with};
use super::support::R;
use raep_client::Client;
use raep_net::NetworkCarrier;
use raep_types::{Attachment, InvocationId, Response};
use serde::{Deserialize, Serialize};

#[allow(
    clippy::too_many_lines,
    reason = "sequential conversation operation checks"
)]
pub(super) async fn verify(
    address: std::net::SocketAddr,
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
) -> R<String> {
    // Conversations are created and read over RAEP, independent of the RAEP session.
    let created: Created = returned(
        client,
        binding,
        "north.conversations.create",
        "0.1.0",
        CreateInput { name: "production" },
    )
    .await?;
    assert_eq!(created.name, "production");
    let conversation = created.conversation;
    let listed: Listed = returned(
        client,
        binding,
        "north.conversations.list",
        "0.1.0",
        ListInput {
            after: None,
            limit: 8,
        },
    )
    .await?;
    assert!(listed.conversations.iter().any(|entry| {
        entry.conversation == conversation
            && entry.name.as_deref() == Some("production")
            && !entry.unavailable
    }));
    let empty: ReadOutput = returned(
        client,
        binding,
        "north.conversations.read",
        "0.1.0",
        ReadInput {
            conversation: &conversation,
        },
    )
    .await?;
    assert_eq!(empty.conversation, conversation);
    assert!(empty.entries.is_empty());

    // A second conversation proves bounded pagination.
    let second: Created = returned(
        client,
        binding,
        "north.conversations.create",
        "0.1.0",
        CreateInput { name: "second" },
    )
    .await?;
    let first_page: Listed = returned(
        client,
        binding,
        "north.conversations.list",
        "0.1.0",
        ListInput {
            after: None,
            limit: 1,
        },
    )
    .await?;
    assert_eq!(first_page.conversations.len(), 1);
    let cursor = first_page.next.clone().ok_or("missing next page cursor")?;
    let second_page: Listed = returned(
        client,
        binding,
        "north.conversations.list",
        "0.1.0",
        ListInput {
            after: Some(cursor),
            limit: 1,
        },
    )
    .await?;
    assert_eq!(second_page.conversations.len(), 1);
    let ids: Vec<&str> = first_page
        .conversations
        .iter()
        .chain(second_page.conversations.iter())
        .map(|entry| entry.conversation.as_str())
        .collect();
    assert!(ids.contains(&conversation.as_str()));
    assert!(ids.contains(&second.conversation.as_str()));

    // Exact retry with the same RAEP invocation reuses the created conversation;
    // a conflicting body under that identity is rejected.
    let invocation = InvocationId::generate();
    let first: Created = returned_with(
        client,
        binding,
        "north.conversations.create",
        "0.1.0",
        invocation.clone(),
        CreateInput { name: "idempotent" },
    )
    .await?;
    let replay: Created = returned_with(
        client,
        binding,
        "north.conversations.create",
        "0.1.0",
        invocation.clone(),
        CreateInput { name: "idempotent" },
    )
    .await?;
    assert_eq!(first.conversation, replay.conversation);
    let conflict = invoke_with(
        client,
        binding,
        "north.conversations.create",
        "0.1.0",
        invocation,
        CreateInput { name: "different" },
    )
    .await?;
    assert!(matches!(conflict, Response::Rejected(_)));

    // Reading an unknown conversation is rejected explicitly.
    let missing_id = north_conversations::ConversationId::generate().to_string();
    let missing = invoke(
        client,
        binding,
        "north.conversations.read",
        "0.1.0",
        ReadInput {
            conversation: &missing_id,
        },
    )
    .await?;
    assert!(matches!(missing, Response::Rejected(_)));

    // Concurrent authorized reads from independent RAEP sessions.
    let mut c1 = super::production::connect(address).await?;
    let b1 = super::production::attach(&mut c1).await?;
    let mut c2 = super::production::connect(address).await?;
    let b2 = super::production::attach(&mut c2).await?;
    let mut c3 = super::production::connect(address).await?;
    let b3 = super::production::attach(&mut c3).await?;
    let (r1, r2, r3) = tokio::join!(
        returned::<ReadOutput>(
            &mut c1,
            &b1,
            "north.conversations.read",
            "0.1.0",
            ReadInput {
                conversation: &conversation
            },
        ),
        returned::<ReadOutput>(
            &mut c2,
            &b2,
            "north.conversations.read",
            "0.1.0",
            ReadInput {
                conversation: &conversation
            },
        ),
        returned::<ReadOutput>(
            &mut c3,
            &b3,
            "north.conversations.read",
            "0.1.0",
            ReadInput {
                conversation: &conversation
            },
        ),
    );
    assert_eq!(r1?.conversation, conversation);
    assert_eq!(r2?.conversation, conversation);
    assert_eq!(r3?.conversation, conversation);
    c1.shutdown().await?;
    c2.shutdown().await?;
    c3.shutdown().await?;
    Ok(conversation)
}

#[derive(Serialize)]
pub(super) struct CreateInput<'a> {
    pub(super) name: &'a str,
}
#[derive(Deserialize)]
pub(super) struct Created {
    pub(super) conversation: String,
    pub(super) name: String,
}
#[derive(Serialize)]
pub(super) struct ListInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) after: Option<String>,
    pub(super) limit: usize,
}
#[derive(Deserialize)]
pub(super) struct Listed {
    pub(super) conversations: Vec<ListedConversation>,
    #[serde(default)]
    pub(super) next: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct ListedConversation {
    pub(super) conversation: String,
    pub(super) name: Option<String>,
    #[serde(default)]
    pub(super) unavailable: bool,
}
#[derive(Serialize)]
pub(super) struct ReadInput<'a> {
    pub(super) conversation: &'a str,
}
#[derive(Deserialize)]
pub(super) struct ReadOutput {
    pub(super) conversation: String,
    pub(super) entries: Vec<Entry>,
}
#[derive(Deserialize)]
pub(super) struct Entry {
    pub(super) role: String,
    pub(super) provenance: String,
    pub(super) text: String,
    pub(super) tool_calls: Vec<Call>,
    pub(super) tool_results: Vec<ToolResult>,
}
#[derive(Deserialize)]
pub(super) struct Call {
    pub(super) name: String,
}
#[derive(Deserialize)]
pub(super) struct ToolResult {
    pub(super) is_error: bool,
    pub(super) text: String,
}
