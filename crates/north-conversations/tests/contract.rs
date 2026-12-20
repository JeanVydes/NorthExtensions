//! Domain identity and scalar contract regressions.

use north_conversations::{
    ContentRevision, ConversationId, ConversationName, PageLimit, Revision, SegmentId, Sequence,
    StoreError,
};
use std::str::FromStr;
use uuid::Uuid;

#[test]
fn uuid_identities_round_trip_and_reject_nil() {
    let conversation = ConversationId::generate();
    let parsed = ConversationId::from_str(&conversation.to_string()).expect("parse");
    assert_eq!(parsed, conversation);
    assert_eq!(parsed.as_uuid(), conversation.as_uuid());
    assert!(ConversationId::from_str("00000000-0000-0000-0000-000000000000").is_err());
    assert!(SegmentId::from_uuid(Uuid::nil()).is_err());
    assert!(ConversationId::from_str("not-a-uuid").is_err());
    // Canonical lowercase spelling.
    let text = conversation.to_string();
    assert_eq!(text, text.to_lowercase());
    assert!(text.contains('-'));
}

#[test]
fn root_segment_shares_conversation_uuid_explicitly() {
    let conversation = ConversationId::generate();
    assert_eq!(
        SegmentId::root(conversation).as_uuid(),
        conversation.as_uuid()
    );
    // No other implicit conversions exist between distinct identity types;
    // generation produces independent values.
    assert_ne!(SegmentId::generate(), SegmentId::root(conversation));
}

#[test]
fn identity_types_are_distinct_values() {
    let value = Uuid::now_v7();
    let conversation = ConversationId::from_uuid(value).expect("conversation");
    let segment = SegmentId::from_uuid(value).expect("segment");
    assert_eq!(conversation.to_string(), segment.to_string());
    assert_eq!(conversation.as_uuid(), segment.as_uuid());
}

#[test]
fn revision_counters_progress_and_overflow() {
    assert_eq!(Revision::ZERO.get(), 0);
    assert_eq!(Revision::new(41).incremented().expect("next").get(), 42);
    assert_eq!(ContentRevision::ZERO.incremented().expect("next").get(), 1);
    assert_eq!(Sequence::ZERO.incremented().expect("next").get(), 1);
    assert!(matches!(
        Revision::new(u64::MAX).incremented(),
        Err(StoreError::Overflow)
    ));
}

#[test]
fn conversation_names_follow_the_naming_rules() {
    assert!(ConversationName::new("").is_err());
    assert!(ConversationName::new("   ").is_err());
    assert!(ConversationName::new("bad\nname").is_err());
    assert!(ConversationName::new("x".repeat(257)).is_err());
    assert!(ConversationName::new("x".repeat(256)).is_ok());
    let spaced = ConversationName::new("  padded  ").expect("preserved");
    assert_eq!(spaced.as_str(), "  padded  ");
    let unicode = ConversationName::new("café ☕").expect("unicode");
    assert_eq!(unicode.as_str(), "café ☕");
}

#[test]
fn page_limits_are_bounded() {
    assert!(PageLimit::new(0).is_err());
    assert!(PageLimit::new(257).is_err());
    assert_eq!(PageLimit::new(1).expect("min").get(), 1);
    assert_eq!(PageLimit::new(256).expect("max").get(), 256);
}
