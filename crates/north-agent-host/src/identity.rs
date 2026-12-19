//! Fingerprints bind exact SDK requests to an operation and child ordinal.
use norte_core::ModelRequest;
use north_runtime::{
    ExecutionId, Fingerprint, RequestKey, SessionId, Submission, supervisor::BoundModel,
    supervisor::SupervisionError,
};
use sha2::{Digest, Sha256};

pub(super) fn digest(fields: &[&[u8]]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for field in fields {
        hash.update((field.len() as u128).to_be_bytes());
        hash.update(field);
    }
    hash.finalize().into()
}

fn hex(value: &[u8; 32]) -> String {
    use std::fmt::Write as _;
    let mut result = String::with_capacity(64);
    for byte in value {
        let _ = write!(result, "{byte:02x}");
    }
    result
}

/// Commit configured instructions, binding, invocation and loop budget.
/// Optional numeric budgets encode absence as zero.
/// Both optional values are strictly positive when present. Byte lengths and
/// integer widths are fixed across architectures. No credentials or raw results.
pub(super) fn turn_fingerprint(
    binding: &BoundModel,
    invocation: &[u8],
    instructions: Option<&north_agent_loop::Instructions>,
    budget: north_agent_loop::Budget,
) -> [u8; 32] {
    let output = budget.output_tokens().map_or(0, std::num::NonZeroU64::get);
    let visible = budget
        .visible_tool_text_limit()
        .map_or(0, |n| n.get() as u128);
    digest(&[
        b"north-ext/turn-fingerprint/v3",
        instructions
            .map_or("", north_agent_loop::Instructions::as_str)
            .as_bytes(),
        &binding.deployment(),
        binding.reference().provider.as_str().as_bytes(),
        binding.reference().model.as_str().as_bytes(),
        invocation,
        b"north-ext/loop-budget/v1",
        &[budget.inferences(), budget.calls()],
        &output.to_be_bytes(),
        &visible.to_be_bytes(),
    ])
}

pub(super) fn intent(
    session: SessionId,
    key: &[u8; 32],
    fingerprint: [u8; 32],
) -> Result<Submission, north_runtime::InvalidInput> {
    let id = hex(key);
    Ok(Submission::new(
        Some(session),
        RequestKey::new(id.clone())?,
        Fingerprint::new(hex(&fingerprint))?,
        ExecutionId::new(id)?,
    ))
}

pub(super) fn child_keys<E>(
    parent_key: [u8; 32],
    session: SessionId,
    limit: u8,
) -> impl FnMut(&ModelRequest) -> Result<Submission, SupervisionError<E>> + Send {
    let mut ordinal = 0_u8;
    move |request| {
        ordinal = ordinal
            .checked_add(1)
            .filter(|count| *count <= limit)
            .ok_or(SupervisionError::Limits)?;
        let bytes =
            norte_core::wire::encode_json_bounded(request, 1_048_576, "child request bytes")
                .map_err(|error| match error {
                    norte_core::Error::LimitExceeded { .. } => SupervisionError::Limits,
                    _ => SupervisionError::Binding,
                })?;
        let key = digest(&[b"north-ext/child-key/v1", &parent_key, &[ordinal]]);
        // North commits the deployment and native model identity at admission.
        let fingerprint = digest(&[b"north-ext/child-fingerprint/v2", &bytes]);
        intent(session.clone(), &key, fingerprint).map_err(|_| SupervisionError::Binding)
    }
}

#[cfg(test)]
#[path = "../../../tests/private/identity.rs"]
mod tests;
