//! Authority attached to executions admitted through the RAEP operation.
use crate::coordinator::InputFingerprint;
use north_operation_api::{InvocationView, ResourceRef};

#[derive(Clone)]
pub(crate) struct OperationAuthority(InvocationView);

impl OperationAuthority {
    pub(crate) fn new(view: &InvocationView) -> Option<Self> {
        matches!(view.resource(), ResourceRef::Session(_)).then(|| Self(view.clone()))
    }

    /// Whether this authority may control executions owned by `other`:
    /// same authenticated principal within the same RAEP session.
    ///
    /// Session identity is part of the scope, matching the block-3
    /// delivery model (admitted invocation bindings revalidated at
    /// handoff, retained reads bound to the full admission receipt). A
    /// client that disconnects must reattach to its session to keep
    /// controlling its executions; a fresh session for the same principal
    /// is denied (composed `loop_e2e` cross-session witness).
    pub(crate) fn permits(&self, other: &Self) -> bool {
        self.0.principal() == other.0.principal() && self.0.resource() == other.0.resource()
    }

    pub(crate) fn bind(&self, fingerprint: InputFingerprint) -> InputFingerprint {
        let principal = self.0.principal();
        let session = match self.0.resource() {
            ResourceRef::Session(id) => id.as_str(),
            _ => "",
        };
        match &principal.tenant {
            Some(tenant) => {
                fingerprint.bind(principal.subject.as_str(), Some(tenant.as_str()), session)
            }
            None => fingerprint.bind(principal.subject.as_str(), None, session),
        }
    }

    /// Authenticated `(subject, tenant, session)` scope for tool invocations.
    pub(crate) fn tool_session_scope(
        &self,
    ) -> Option<north_tools::context_scope::ToolSessionScope> {
        let ResourceRef::Session(session) = self.0.resource() else {
            return None;
        };
        let principal = self.0.principal();
        Some(north_tools::context_scope::ToolSessionScope {
            subject: principal.subject.as_str().to_owned(),
            tenant: principal.tenant.as_ref().map(|t| t.as_str().to_owned()),
            session: session.as_str().to_owned(),
        })
    }
}
