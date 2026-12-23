//! Bounded projection of committed conversation entries for the read operation.

use crate::{MessageEntry, MessageProvenance};
use norte_core::{Part, Role};
use north_conversations_contract::{
    EntryWire, MAX_FIELD_BYTES, MAX_READ_BYTES, ToolCallWire, ToolResultWire,
};

/// Byte budget for one projected read page.
pub(super) struct Budget {
    remaining: usize,
}

impl Budget {
    pub(super) fn new() -> Self {
        Self {
            remaining: MAX_READ_BYTES,
        }
    }

    pub(super) fn remaining(&self) -> usize {
        self.remaining
    }

    /// Appends as much of `value` as fits and reports whether it was shortened.
    fn append(&mut self, target: &mut String, value: &str) -> bool {
        let (piece, truncated) = self.field(value);
        target.push_str(&piece);
        truncated
    }

    /// Charges one bounded field using its JSON-serialized UTF-8 cost,
    /// truncating on a character boundary when needed.
    fn field(&mut self, value: &str) -> (String, bool) {
        let cap = MAX_FIELD_BYTES.min(self.remaining);
        let mut used = 0usize;
        let mut end = 0usize;
        for (index, character) in value.char_indices() {
            let cost = escaped_len(character);
            if used.saturating_add(cost) > cap {
                break;
            }
            used = used.saturating_add(cost);
            end = index.saturating_add(character.len_utf8());
        }
        let out = value.get(..end).unwrap_or_default().to_owned();
        let truncated = end < value.len();
        self.remaining = self.remaining.saturating_sub(used);
        (out, truncated)
    }
}

/// Projects one stored native message without exposing continuity material.
pub(super) fn project_entry(entry: &MessageEntry, budget: &mut Budget) -> EntryWire {
    let mut truncated = false;
    let mut text = String::new();
    let mut tool_calls = Vec::new();
    let mut tool_results = Vec::new();
    for part in &entry.message.parts {
        if budget.remaining() == 0 {
            truncated = true;
            break;
        }
        match part {
            Part::Text(item) => {
                truncated |= budget.append(&mut text, &item.text);
            }
            Part::ToolCall(call) => {
                let arguments = serde_json::to_string(&call.arguments).unwrap_or_default();
                let (arguments, cut) = budget.field(&arguments);
                truncated |= cut;
                tool_calls.push(ToolCallWire {
                    call_id: call.call_id.to_string(),
                    name: call.name.as_str().to_owned(),
                    arguments,
                });
            }
            Part::ToolResult(result) => {
                let mut body = String::new();
                for item in &result.parts {
                    if let Part::Text(item) = item {
                        let cut = budget.append(&mut body, &item.text);
                        truncated |= cut;
                        if cut && budget.remaining() == 0 {
                            break;
                        }
                    }
                }
                tool_results.push(ToolResultWire {
                    call_id: result.call_id.to_string(),
                    is_error: result.is_error,
                    text: body,
                });
            }
            _ => {}
        }
    }
    let (provenance, extension) = provenance_name(&entry.provenance);
    EntryWire {
        sequence: entry.sequence.get(),
        role: role_name(entry.message.role).to_owned(),
        provenance: provenance.to_owned(),
        extension,
        text,
        tool_calls,
        tool_results,
        truncated,
    }
}

fn escaped_len(character: char) -> usize {
    match character {
        '"' | '\\' => 2,
        c if c.is_control() => 6,
        c => c.len_utf8(),
    }
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::Developer => "developer",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
        _ => "unknown",
    }
}

fn provenance_name(provenance: &MessageProvenance) -> (&'static str, Option<String>) {
    match provenance {
        MessageProvenance::User => ("user", None),
        MessageProvenance::Model => ("model", None),
        MessageProvenance::Extension(id) => ("extension", Some(id.as_str().to_owned())),
    }
}

#[cfg(test)]
#[path = "../../tests/private/project.rs"]
mod tests;
