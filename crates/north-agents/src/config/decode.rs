//! TOML document decoding into one agent definition.

use crate::config::files::{Budget, display_path, prompt_path, read_bounded, sanitize};
use crate::config::model::ModelDocument;
use crate::config::tools::ToolsDocument;
use crate::definition::AgentDefinition;
use crate::error::AgentConfigError;
use crate::identity::{AgentDescription, AgentId, AgentName};
use crate::instructions::Instructions;
use norte_core::{GenerationParams, ReasoningEffort, ReasoningRequest};
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// Decodes one TOML document strictly, rejecting every ignored field.
pub(crate) fn decode_toml<T>(root: &Path, path: &Path, text: &str) -> Result<T, AgentConfigError>
where
    T: serde::de::DeserializeOwned,
{
    let file = display_path(root, path);
    let mut unknown: Option<String> = None;
    let deserializer = toml::de::Deserializer::parse(text)
        .map_err(|error| invalid_document(&file, text, &error))?;
    let decoded = serde_ignored::deserialize(deserializer, |field| {
        if unknown.is_none() {
            unknown = Some(field.to_string());
        }
    });
    match decoded {
        Ok(value) => match unknown {
            Some(field) => Err(AgentConfigError::UnknownField {
                path: file,
                field: sanitize(&field),
            }),
            None => Ok(value),
        },
        Err(error) => Err(invalid_document(&file, text, &error)),
    }
}

fn invalid_document(file: &str, text: &str, error: &toml::de::Error) -> AgentConfigError {
    let (line, column) =
        error
            .span()
            .and_then(|span| text.get(..span.start))
            .map_or((None, None), |prefix| {
                let line = prefix
                    .bytes()
                    .filter(|byte| *byte == b'\n')
                    .count()
                    .saturating_add(1);
                let column = prefix
                    .rsplit('\n')
                    .next()
                    .map_or(1, |tail| tail.chars().count().saturating_add(1));
                (Some(line), Some(column))
            });
    AgentConfigError::InvalidDocument {
        path: file.to_owned(),
        line,
        column,
    }
}

/// One agent definition file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AgentDocument {
    id: String,
    name: String,
    description: Option<String>,
    instructions: InstructionsSource,
    model: Option<ModelDocument>,
    #[serde(default)]
    generation: GenerationParams,
    #[serde(default)]
    reasoning: Option<ReasoningDocument>,
    #[serde(default)]
    tools: ToolsDocument,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum InstructionsSource {
    Inline(InlineInstructions),
    File(FileInstructions),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InlineInstructions {
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileInstructions {
    file: PathBuf,
}

/// Strict boundary shape for the SDK reasoning enum.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReasoningDocument {
    mode: ModeDocument,
    #[serde(default)]
    value: Option<ValueDocument>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ModeDocument {
    Disabled,
    Automatic,
    Effort,
    Budget,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ValueDocument {
    Effort(ReasoningEffort),
    Budget(u32),
}

impl ReasoningDocument {
    fn into_request(self, file: &str) -> Result<ReasoningRequest, AgentConfigError> {
        let invalid = || AgentConfigError::InvalidDocument {
            path: file.to_owned(),
            line: None,
            column: None,
        };
        match (self.mode, self.value) {
            (ModeDocument::Disabled, None) => Ok(ReasoningRequest::Disabled),
            (ModeDocument::Automatic, None) => Ok(ReasoningRequest::Automatic),
            (ModeDocument::Effort, Some(ValueDocument::Effort(effort))) => {
                Ok(ReasoningRequest::Effort(effort))
            }
            (ModeDocument::Budget, Some(ValueDocument::Budget(budget))) => {
                Ok(ReasoningRequest::Budget(budget))
            }
            _ => Err(invalid()),
        }
    }
}

fn load_instructions(
    directory: &Path,
    file: &str,
    source: InstructionsSource,
    budget: &mut Budget,
) -> Result<Instructions, AgentConfigError> {
    let text = match source {
        InstructionsSource::Inline(inline) => inline.text,
        InstructionsSource::File(file_source) => {
            let path = prompt_path(directory, &file_source.file)?;
            read_bounded(directory, &path, Instructions::MAX_BYTES, budget)?
        }
    };
    Instructions::new(text).map_err(|source| AgentConfigError::InvalidValue {
        path: file.to_owned(),
        source,
    })
}

impl AgentDocument {
    /// Materializes the domain definition exactly once.
    pub(crate) fn into_definition(
        self,
        directory: &Path,
        path: &Path,
        budget: &mut Budget,
    ) -> Result<AgentDefinition, AgentConfigError> {
        let file = display_path(directory, path);
        self.generation
            .validate()
            .map_err(|source| AgentConfigError::InvalidGeneration {
                path: file.clone(),
                source,
            })?;
        let value = |source| AgentConfigError::InvalidValue {
            path: file.clone(),
            source,
        };
        Ok(AgentDefinition {
            id: AgentId::new(self.id).map_err(value)?,
            name: AgentName::new(self.name).map_err(value)?,
            description: self
                .description
                .map(AgentDescription::new)
                .transpose()
                .map_err(value)?,
            instructions: load_instructions(directory, &file, self.instructions, budget)?,
            model: self
                .model
                .map(|model| model.into_selection(&file))
                .transpose()?,
            generation: self.generation,
            reasoning: self
                .reasoning
                .map(|reasoning| reasoning.into_request(&file))
                .transpose()?
                .unwrap_or_default(),
            tools: self.tools.into_selection(&file)?,
        })
    }
}
