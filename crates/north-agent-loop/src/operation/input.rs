//! Typed multimodal wire-to-native user message decoding and strict base64
//! validation for the RAEP operation boundary.

use super::wire::{WireInputPart, WireMediaKind, WireMediaSource};
use norte_core::{BlobId, MediaKind, MediaPart, MediaSource, Message, MimeType, Part, Role};
use north_operation_api::RuntimeError;
use std::str::FromStr;

/// Maximum parts accepted in a single RAEP user message.
const MAX_WIRE_PARTS: usize = 64;
/// Maximum decoded byte budget across all parts of one RAEP user message.
const MAX_WIRE_INPUT_BYTES: usize = 4 * 1024 * 1024;

/// Decodes either a shorthand `task` string or a multimodal `parts` list into
/// a validated native `norte_core::Message` with `Role::User`.
pub(super) fn decode_user_message(
    task: Option<String>,
    parts: Option<Vec<WireInputPart>>,
) -> Result<Message, RuntimeError> {
    match (task, parts) {
        (Some(text), None) => {
            if text.is_empty() || text.len() > MAX_WIRE_INPUT_BYTES || text.trim().is_empty() {
                return Err(RuntimeError::InvalidIdentifier);
            }
            Ok(Message::user(text))
        }
        (None, Some(raw_parts)) => {
            if raw_parts.is_empty() || raw_parts.len() > MAX_WIRE_PARTS {
                return Err(RuntimeError::InvalidIdentifier);
            }
            let mut total_bytes = 0_usize;
            let mut decoded = Vec::with_capacity(raw_parts.len());
            for part in raw_parts {
                let (native, bytes) = decode_part(part)?;
                total_bytes = total_bytes
                    .checked_add(bytes)
                    .ok_or(RuntimeError::InvalidIdentifier)?;
                if total_bytes > MAX_WIRE_INPUT_BYTES {
                    return Err(RuntimeError::InvalidIdentifier);
                }
                decoded.push(native);
            }
            let message = Message::new(Role::User, decoded);
            crate::request::validate_user_message(&message)
                .map_err(|_| RuntimeError::InvalidIdentifier)?;
            Ok(message)
        }
        _ => Err(RuntimeError::InvalidIdentifier),
    }
}

fn decode_part(part: WireInputPart) -> Result<(Part, usize), RuntimeError> {
    match part {
        WireInputPart::Text { text } => {
            let len = text.len();
            Ok((Part::text(text), len))
        }
        WireInputPart::Media { kind, mime, source } => {
            let mime = MimeType::new(mime).map_err(|_| RuntimeError::InvalidIdentifier)?;
            let kind = match kind {
                WireMediaKind::Image => MediaKind::Image,
                WireMediaKind::Audio => MediaKind::Audio,
                WireMediaKind::Video => MediaKind::Video,
                WireMediaKind::Document => MediaKind::Document,
            };
            let (native_source, bytes) = match source {
                WireMediaSource::Inline { data_base64 } => {
                    let bytes = decode_base64_strict(&data_base64)?;
                    if bytes.is_empty() {
                        return Err(RuntimeError::InvalidIdentifier);
                    }
                    let len = bytes.len();
                    (MediaSource::Inline(bytes), len)
                }
                WireMediaSource::Url { url } => {
                    if url.trim().is_empty() || url.len() > 4096 {
                        return Err(RuntimeError::InvalidIdentifier);
                    }
                    let len = url.len();
                    (MediaSource::Url(url), len)
                }
                WireMediaSource::Blob { id } => {
                    let blob =
                        BlobId::from_str(&id).map_err(|_| RuntimeError::InvalidIdentifier)?;
                    (MediaSource::Blob(blob), 64)
                }
            };
            Ok((
                Part::Media(MediaPart::new(kind, native_source, mime)),
                bytes,
            ))
        }
    }
}

/// Strict RFC 4648 standard base64 decoder rejecting whitespace, invalid
/// characters, malformed padding, or non-canonical trailing bits.
fn decode_base64_strict(input: &str) -> Result<Vec<u8>, RuntimeError> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return Err(RuntimeError::InvalidIdentifier);
    }
    let mut out = Vec::with_capacity((bytes.len() / 4).saturating_mul(3));
    let (chunks, remainder) = bytes.as_chunks::<4>();
    if !remainder.is_empty() {
        return Err(RuntimeError::InvalidIdentifier);
    }
    let total_chunks = chunks.len();
    for (idx, &[a, b, c, d]) in chunks.iter().enumerate() {
        let is_last = idx.saturating_add(1) == total_chunks;
        let v0 = b64_val(a)?;
        let v1 = b64_val(b)?;
        match (c, d) {
            (b'=', b'=') if is_last => {
                if (v1 & 0x0f) != 0 {
                    return Err(RuntimeError::InvalidIdentifier);
                }
                out.push((v0 << 2) | (v1 >> 4));
            }
            (c_byte, b'=') if is_last => {
                let v2 = b64_val(c_byte)?;
                if (v2 & 0x03) != 0 {
                    return Err(RuntimeError::InvalidIdentifier);
                }
                out.push((v0 << 2) | (v1 >> 4));
                out.push((v1 << 4) | (v2 >> 2));
            }
            (c_byte, d_byte) => {
                let v2 = b64_val(c_byte)?;
                let v3 = b64_val(d_byte)?;
                out.push((v0 << 2) | (v1 >> 4));
                out.push((v1 << 4) | (v2 >> 2));
                out.push((v2 << 6) | v3);
            }
        }
    }
    Ok(out)
}

fn b64_val(byte: u8) -> Result<u8, RuntimeError> {
    match byte {
        b'A'..=b'Z' => Ok(byte.saturating_sub(b'A')),
        b'a'..=b'z' => Ok(byte.saturating_sub(b'a').saturating_add(26)),
        b'0'..=b'9' => Ok(byte.saturating_sub(b'0').saturating_add(52)),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(RuntimeError::InvalidIdentifier),
    }
}
