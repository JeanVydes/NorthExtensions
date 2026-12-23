//! Byte-budget and UTF-8 boundary checks for the conversation read projection.

use super::Budget;
use north_conversations_contract::{MAX_FIELD_BYTES, MAX_READ_BYTES};

#[test]
fn page_budget_truncates_on_character_boundaries_and_is_bounded() {
    let mut budget = Budget::new();
    let large = "é".repeat(MAX_FIELD_BYTES);
    let (out, truncated) = budget.field(&large);
    assert!(truncated);
    assert!(out.len() <= MAX_FIELD_BYTES);
    assert!(large.starts_with(&out));
    let mut total = out.len();
    while budget.remaining() > 0 {
        let (chunk, _) = budget.field(&"x".repeat(MAX_FIELD_BYTES));
        total = total.saturating_add(chunk.len());
    }
    assert!(total <= MAX_READ_BYTES);
    assert_eq!(budget.remaining(), 0);
}
