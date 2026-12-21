//! Model selection document.

use crate::error::AgentConfigError;
use norte_core::{ModelId, ProviderId};
use north_inference_api::ModelSelection;
use north_selection::BindingAlias;
use serde::Deserialize;

/// One mutually exclusive way to name a model.
#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum ModelDocument {
    Binding(BindingDocument),
    Native(NativeModelDocument),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BindingDocument {
    binding: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NativeModelDocument {
    provider: String,
    model: String,
}

impl ModelDocument {
    /// Converts the DTO into the native selection without normalizing it.
    pub(crate) fn into_selection(self, file: &str) -> Result<ModelSelection, AgentConfigError> {
        match self {
            Self::Binding(document) => BindingAlias::new(document.binding)
                .map(ModelSelection::Binding)
                .map_err(|_| AgentConfigError::InvalidModel {
                    path: file.to_owned(),
                }),
            Self::Native(document) => {
                let provider = ProviderId::new(document.provider).map_err(|_| {
                    AgentConfigError::InvalidModel {
                        path: file.to_owned(),
                    }
                })?;
                let model =
                    ModelId::new(document.model).map_err(|_| AgentConfigError::InvalidModel {
                        path: file.to_owned(),
                    })?;
                Ok(ModelSelection::Model { provider, model })
            }
        }
    }
}
