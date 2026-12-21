//! Identity grammar, value bounds and diagnostic redaction.

use north_agents::{AgentDescription, AgentId, AgentName, Instructions, InvalidAgentValue};

#[test]
fn agent_ids_accept_the_documented_grammar_and_reject_the_rest() {
    for valid in [
        "build",
        "review",
        "explore",
        "reviewer.security",
        "backend-rust",
        "agent_2",
        "a",
        "1build",
    ] {
        assert!(AgentId::new(valid).is_ok(), "{valid}");
    }
    let oversized = "a".repeat(AgentId::MAX_BYTES + 1);
    for invalid in [
        "",
        "Build",
        " build",
        "build ",
        "build/x",
        "build\\x",
        ".build",
        "-build",
        "á",
        oversized.as_str(),
    ] {
        assert!(
            matches!(AgentId::new(invalid), Err(InvalidAgentValue::Identity)),
            "{invalid}"
        );
    }
}

#[test]
fn names_descriptions_and_instructions_are_bounded() {
    assert!(AgentName::new("Name").is_ok());
    assert!(AgentName::new("   ").is_err());
    assert!(AgentName::new("bad\nname").is_err());
    assert!(AgentName::new("a".repeat(AgentName::MAX_BYTES + 1)).is_err());
    assert!(AgentDescription::new("line\nnext\ttab").is_ok());
    assert!(AgentDescription::new("nul\0").is_err());
    assert!(Instructions::new("prompt").is_ok());
    assert!(matches!(
        Instructions::new(" \n\t "),
        Err(InvalidAgentValue::Instructions)
    ));
    assert!(Instructions::new("a".repeat(Instructions::MAX_BYTES + 1)).is_err());
}

#[test]
fn instruction_diagnostics_are_redacted() {
    let instructions = Instructions::new("private prompt").expect("valid");
    let debug = format!("{instructions:?}");
    assert!(!debug.contains("private prompt"), "{debug}");
    assert!(debug.contains("Instructions"), "{debug}");
    for error in [
        InvalidAgentValue::Identity,
        InvalidAgentValue::Name,
        InvalidAgentValue::Description,
        InvalidAgentValue::Instructions,
    ] {
        let rendered = format!("{error:?} {error}");
        assert!(!rendered.contains("private"), "{rendered}");
    }
}
