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
    let mut child = child_keys::<std::convert::Infallible>(parent, session.clone(), 4);
    let model = ModelRef::new("test".parse()?, "native".parse()?);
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

#[test]
fn parent_fingerprint_distinguishes_each_effective_budget_field()
-> Result<(), Box<dyn std::error::Error>> {
    use norte_testing::ScriptedModel;
    use north_agent_loop::Budget;
    use north_runtime::supervisor::BoundModel;
    use std::num::{NonZeroU64, NonZeroUsize};
    use std::sync::Arc;

    let cap = Some(NonZeroU64::try_from(73_u64)?);
    let make = |rounds, calls, output| Budget::new(rounds, calls, output).ok_or("budget");
    let base = make(3, 2, cap)?;
    let key = [1; 32];
    let session = SessionId::new("budget-session")?;
    let model = ModelRef::new("test".parse()?, "native".parse()?);
    let binding = BoundModel::new(Arc::new(ScriptedModel::new(model)), [2; 32]);
    let parent = |budget| {
        intent(
            session.clone(),
            &key,
            turn_fingerprint(&binding, b"invocation", None, budget),
        )
    };
    let original = parent(base)?;
    assert_eq!(original, parent(make(3, 2, cap)?)?);
    for other in [
        make(2, 2, cap)?,
        make(3, 1, cap)?,
        make(3, 2, None)?,
        make(3, 2, Some(NonZeroU64::try_from(72_u64)?))?,
        base.with_visible_tool_text_limit(NonZeroUsize::try_from(73_usize)?),
    ] {
        let changed = parent(other)?;
        assert_eq!(original.key(), changed.key());
        assert_ne!(original.fingerprint(), changed.fingerprint());
    }
    Ok(())
}
