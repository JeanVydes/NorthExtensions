//! Deterministic instruction composition tests (`Instructions::append`).

use north_agents::{Instructions, InvalidAgentValue};

#[test]
fn append_composes_deterministically_without_mutating_base() {
    let base = Instructions::new("Base system instructions.").expect("base");
    let workspace = base
        .append("Workspace rules.\nPreserve UTF-8: café.")
        .expect("workspace");
    let full = workspace.append("Skill guidance.").expect("skills");

    assert_eq!(base.as_str(), "Base system instructions.");
    assert_eq!(
        full.as_str(),
        "Base system instructions.\n\nWorkspace rules.\nPreserve UTF-8: café.\n\nSkill guidance."
    );

    // Trailing single or double newlines never add accidental blank lines.
    let single_nl = Instructions::new("Base.\n").expect("nl");
    assert_eq!(
        single_nl.append("Next.").expect("next").as_str(),
        "Base.\n\nNext."
    );
    let double_nl = Instructions::new("Base.\n\n").expect("nl2");
    assert_eq!(
        double_nl.append("Next.").expect("next").as_str(),
        "Base.\n\nNext."
    );
}

#[test]
fn append_enforces_existing_validation_and_byte_limit() {
    let base = Instructions::new("Base.").expect("base");
    assert_eq!(base.append(""), Err(InvalidAgentValue::Instructions));
    assert_eq!(
        base.append("   \n\t "),
        Err(InvalidAgentValue::Instructions)
    );
    assert_eq!(
        base.append("bad\0nul"),
        Err(InvalidAgentValue::Instructions)
    );

    let near_limit = Instructions::new("a".repeat(Instructions::MAX_BYTES - 2)).expect("near");
    assert_eq!(
        near_limit.append("b"),
        Err(InvalidAgentValue::Instructions),
        "base + separator + section exceeds MAX_BYTES"
    );
}
