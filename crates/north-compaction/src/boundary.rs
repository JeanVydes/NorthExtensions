//! Safe prefix/suffix boundary selection for compaction.
//!
//! Guarantees that a selected prefix boundary never splits a `ToolCall` from
//! its `ToolResult`, preserves leading/inline `System`/`Developer` policy
//! messages verbatim in order, and respects `keep_recent_messages`.

use norte_core::{CallId, Message, Part, Role};
use std::collections::BTreeSet;

/// Safe compaction split inside an active message slice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SafeBoundary {
    /// Number of leading messages covered by this compaction (`0 < len <= messages.len()`).
    pub covered_prefix_len: usize,
    /// Indices within `0..covered_prefix_len` that hold verbatim policy messages
    /// (`Role::System` or `Role::Developer`) to preserve at the head of the
    /// successor segment in original relative order.
    pub policy_indices: Vec<usize>,
    /// Whether the prefix contains at least one non-policy message worth summarizing.
    pub summarizable_count: usize,
}

/// Selects the largest safe prefix ending at or before
/// `messages.len().saturating_sub(keep_recent_messages)` that closes every
/// `ToolCall` opened within the prefix.
///
/// Returns `None` if no non-empty summarizable safe boundary exists (for
/// example, the conversation only contains recent messages or an open tool
/// call spans the entire eligible prefix).
#[must_use]
pub fn select_boundary(messages: &[Message], keep_recent_messages: usize) -> Option<SafeBoundary> {
    if messages.is_empty() {
        return None;
    }
    let target_end = messages.len().saturating_sub(keep_recent_messages);
    if target_end == 0 {
        return None;
    }

    // Track cumulative open tool calls at every message index so we only split
    // where zero tool calls remain outstanding.
    let mut calls = BTreeSet::<CallId>::new();
    let mut results = BTreeSet::<CallId>::new();
    let mut last_safe_end = None;

    for (idx, message) in messages.iter().enumerate() {
        let end = idx.saturating_add(1);
        for part in &message.parts {
            match part {
                Part::ToolCall(call) => {
                    calls.insert(call.call_id);
                }
                Part::ToolResult(result) => {
                    if !calls.contains(&result.call_id) {
                        return None;
                    }
                    results.insert(result.call_id);
                }
                _ => {}
            }
        }
        if end <= target_end && calls.len() == results.len() {
            last_safe_end = Some(end);
        }
    }

    let covered_prefix_len = last_safe_end?;
    let prefix = messages.get(..covered_prefix_len)?;
    let mut policy_indices = Vec::new();
    let mut summarizable_count = 0_usize;
    for (idx, message) in prefix.iter().enumerate() {
        if matches!(message.role, Role::System | Role::Developer) {
            policy_indices.push(idx);
        } else {
            summarizable_count = summarizable_count.saturating_add(1);
        }
    }
    if summarizable_count == 0 {
        return None;
    }
    Some(SafeBoundary {
        covered_prefix_len,
        policy_indices,
        summarizable_count,
    })
}

/// Checks whether a candidate prefix `[0..covered_prefix_len]` still contains
/// balanced tool calls with zero open calls at the split point.
#[must_use]
pub fn is_prefix_balanced(prefix: &[Message]) -> bool {
    let mut calls = BTreeSet::<CallId>::new();
    let mut results = BTreeSet::<CallId>::new();
    for message in prefix {
        for part in &message.parts {
            match part {
                Part::ToolCall(call) => {
                    if !calls.insert(call.call_id) {
                        return false;
                    }
                }
                Part::ToolResult(result)
                    if !calls.contains(&result.call_id) || !results.insert(result.call_id) =>
                {
                    return false;
                }
                _ => {}
            }
        }
    }
    calls.len() == results.len()
}
