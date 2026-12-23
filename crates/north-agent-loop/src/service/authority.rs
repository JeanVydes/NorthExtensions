//! Authority attached to executions admitted through the RAEP operation.
use crate::coordinator::InputFingerprint;
use north_operation_api::{InvocationView, ResourceRef};

#[derive(Clone)]
pub(crate) struct OperationAuthority(InvocationView);

impl OperationAuthority {
    pub(crate) fn new(view: &InvocationView) -> Option<Self> {
        matches!(view.resource(), ResourceRef::Session(_)).then(|| Self(view.clone()))
    }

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
}
