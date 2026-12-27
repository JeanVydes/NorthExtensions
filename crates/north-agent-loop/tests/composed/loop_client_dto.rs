//! Wire DTOs for the composed RAEP client (W01-W12).
use north_domain::{InvocationId, OperationContractId, ResourceRef};
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
pub(super) struct Invocation<'a, I> {
    pub(super) attachment: &'a north_domain::AttachmentId,
    #[serde(rename = "invocation")]
    pub(super) id: InvocationId,
    pub(super) contract: OperationContractId,
    pub(super) resource: ResourceRef,
    pub(super) input: I,
}

#[derive(Serialize)]
pub(super) struct TaskInput<'a> {
    pub(super) action: &'static str,
    pub(super) conversation: &'a str,
    pub(super) task: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) delivery: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) wake: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) input_id: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub(super) enum PartInput<'a> {
    Text {
        text: &'a str,
    },
    Media {
        kind: &'static str,
        mime: &'static str,
        source: MediaSourceInput<'a>,
    },
}

#[derive(Serialize)]
#[serde(tag = "source", rename_all = "kebab-case")]
pub(super) enum MediaSourceInput<'a> {
    Inline { data_base64: &'a str },
}

#[derive(Serialize)]
pub(super) struct MultimodalInput<'a> {
    pub(super) action: &'static str,
    pub(super) conversation: &'a str,
    pub(super) parts: &'a [PartInput<'a>],
}

#[derive(Serialize)]
pub(super) struct ObserveInput<'a> {
    pub(super) action: &'static str,
    pub(super) execution: &'a str,
    pub(super) limit: usize,
}

#[derive(Serialize)]
pub(super) struct ExecInput<'a> {
    pub(super) action: &'static str,
    pub(super) execution: &'a str,
}

#[derive(Serialize)]
pub(super) struct RemoveInput<'a> {
    pub(super) action: &'static str,
    pub(super) conversation: &'a str,
    pub(super) input_id: &'a str,
}

#[derive(Serialize)]
pub(super) struct ActiveInput<'a> {
    pub(super) action: &'static str,
    pub(super) conversation: &'a str,
}

#[derive(Deserialize)]
pub(super) struct AttemptDto {
    pub(super) status: String,
}

#[derive(Deserialize)]
pub(super) struct Outcome {
    pub(super) execution: String,
    pub(super) termination: String,
    pub(super) inferences: u32,
    pub(super) tool_calls: u32,
    pub(super) input_tokens: Option<u64>,
    pub(super) attempts: Vec<AttemptDto>,
}

#[derive(Deserialize)]
pub(super) struct ReceiptDto {
    pub(super) input_id: String,
    pub(super) disposition: String,
    pub(super) execution: Option<String>,
    pub(super) cancelling: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct StatusDto {
    pub(super) status: String,
    #[serde(default)]
    pub(super) termination: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct ObservationEventDto {
    pub(super) event: String,
    pub(super) index: Option<u32>,
    pub(super) call_id: Option<String>,
    pub(super) status: Option<String>,
    pub(super) total: Option<TokenCounts>,
}
#[derive(Deserialize)]
pub(super) struct TokenCounts {
    pub(super) input_tokens: Option<u64>,
    pub(super) output_tokens: Option<u64>,
}

#[derive(Deserialize)]
pub(super) struct ObservationPageDto {
    pub(super) phase: String,
    pub(super) total: TokenCounts,
    pub(super) gap: bool,
    pub(super) events: Vec<ObservationEventDto>,
}

#[derive(Deserialize)]
pub(super) struct ActiveDto {
    pub(super) execution: Option<String>,
}

impl ObservationPageDto {
    pub(super) fn check_tool_batch(&self) -> super::support::R {
        let mut indices = std::collections::BTreeSet::new();
        let mut calls = std::collections::BTreeSet::new();
        for event in self
            .events
            .iter()
            .filter(|e| e.event == "provisional-tool-call-started")
        {
            indices.insert(event.index.ok_or("missing tool part index")?);
            calls.insert(event.call_id.as_deref().ok_or("missing call identity")?);
        }
        assert_eq!(indices.len(), 2);
        let settled: Vec<_> = self
            .events
            .iter()
            .filter(|e| e.event == "tool-settled")
            .map(|e| (e.call_id.as_deref(), e.status.as_deref()))
            .collect();
        let [
            (Some(first), Some("completed")),
            (Some(second), Some("not-executed")),
        ] = settled.as_slice()
        else {
            return Err(format!("bad settlements {settled:?}").into());
        };
        assert_ne!(first, second);
        assert_eq!(calls, std::collections::BTreeSet::from([*first, *second]));
        Ok(())
    }
}
