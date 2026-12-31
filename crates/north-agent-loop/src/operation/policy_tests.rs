//! Consistent fail-closed `SessionAgentPolicy` enforcement across
//! `north.agent-loop.{execute,query,catalog}`.

use super::catalog::project_session_policy;
use super::dispatch_auth::enforce_session_policy;
use crate::wire_contract::WireSessionPolicy;
use north_operation_api::{RuntimeError, SessionAgentPolicy};
use std::collections::BTreeSet;

#[test]
fn absent_session_policy_denies_catalog_query_and_execute() {
    for reason in [
        "session does not permit agent catalog access",
        "session does not permit agent queries",
        "session does not permit agent execution",
    ] {
        let err = enforce_session_policy(None, reason).expect_err("absent policy must deny");
        assert!(matches!(err, RuntimeError::Denied { reason: msg } if msg == reason));
    }
}

#[test]
fn explicit_session_policies_pass_and_project_identically() {
    let mut allowed = BTreeSet::new();
    allowed.insert("alpha".to_owned());
    let cases = [
        (
            SessionAgentPolicy::Fixed("alpha".to_owned()),
            WireSessionPolicy::Fixed {
                agent: "alpha".to_owned(),
            },
        ),
        (
            SessionAgentPolicy::WorkspaceAllowList(allowed.clone()),
            WireSessionPolicy::WorkspaceAllowList { agents: allowed },
        ),
        (
            SessionAgentPolicy::WorkspaceAllAuthorized,
            WireSessionPolicy::WorkspaceAllAuthorized,
        ),
    ];
    for (input, expected) in cases {
        let accepted =
            enforce_session_policy(Some(input.clone()), "denied").expect("explicit policy allowed");
        assert_eq!(accepted, input);
        assert_eq!(project_session_policy(accepted), expected);
    }
}
