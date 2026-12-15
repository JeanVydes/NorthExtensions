//! The byte limit must not change the identity of a valid child submission.
use super::*;
use norte_core::{
    ContinuityScope, ContinuityToken, Message, ModelRef, Part, Role, TextPart, WireFamily,
};

#[test]
fn compact_request_identity_and_ordinals_survive_the_byte_boundary()
-> Result<(), Box<dyn std::error::Error>> {
    let session = SessionId::new("test-session")?;
    let parent = [0x91; 32];
    let mut child = child_keys(parent, session.clone(), 4);
    let model: ModelRef = "test/native".parse()?;
    let mut text = TextPart::new("escaped: \n\t\"\\\u{1}, Unicode: 🪶");
    text.continuity = Some(ContinuityToken::new(
        WireFamily::new("test.wire")?,
        ContinuityScope::Exact(model.clone()),
        1,
        vec![0, 255, 128],
    ));
    let assistant = Message::new(Role::Assistant, vec![Part::Text(text)]);
    let request = |padding| {
        ModelRequest::new(
            model.clone(),
            vec![
                assistant.clone(),
                Message::user(format!("continue{}", "x".repeat(padding))),
            ],
        )
    };

    // Use the former compact encoding as an independent oracle, including
    // JSON escapes, UTF-8 and the SDK's opaque token representation.
    let overhead = serde_json::to_vec(&request(0))?.len();
    for (ordinal, size) in [
        (1, 1_048_575_usize),
        (2, 1_048_576),
        (3, 1_048_577),
        (4, overhead),
    ] {
        let native = request(size.checked_sub(overhead).ok_or("fixture exceeds budget")?);
        let compact = serde_json::to_vec(&native)?;
        assert_eq!(compact.len(), size);
        if size > 1_048_576 {
            assert!(matches!(child(&native), Err(SupervisionError::Limits)));
            continue;
        }
        let key = digest(&[b"north-ext/child-key/v1", &parent, &[ordinal]]);
        let fingerprint = digest(&[b"north-ext/child-fingerprint/v2", &compact]);
        assert_eq!(child(&native)?, intent(session.clone(), &key, fingerprint)?);
    }
    // Rejection consumed ordinal three; four was the last available ordinal.
    assert!(matches!(child(&request(0)), Err(SupervisionError::Limits)));
    Ok(())
}
