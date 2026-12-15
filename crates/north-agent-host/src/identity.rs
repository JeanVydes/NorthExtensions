//! Fingerprints bind exact SDK requests to an operation and child ordinal.
use norte::ModelRequest;
use north_runtime::{
    ExecutionId, Fingerprint, RequestKey, SessionId, Submission, supervisor::SupervisionError,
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

pub(super) fn child_keys(
    parent_key: [u8; 32],
    session: SessionId,
    limit: u8,
) -> impl FnMut(&ModelRequest) -> Result<Submission, SupervisionError<std::convert::Infallible>> + Send
{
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
mod tests;
