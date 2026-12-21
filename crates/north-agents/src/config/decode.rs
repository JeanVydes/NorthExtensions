//! TOML document decoding into one agent definition.

use crate::config::files::{Budget, PROMPT_BYTES, prompt_path, read_bounded};
use crate::config::model::ModelDocument;
use crate::config::tools::ToolsDocument;
use crate::definition::AgentDefinition;
use crate::error::AgentConfigError;
use crate::identity::{AgentDescription, AgentId, AgentName};
use crate::instructions::Instructions;
use norte_core::{GenerationParams, ReasoningRequest};
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// Decodes one TOML document strictly, rejecting every ignored field.
pub(crate) fn decode_toml<T>(path: &Path, text: &str) -> Result<T, AgentConfigError>
where
    T: serde::de::DeserializeOwned,
{
    let mut unknown: Option<String> = None;
    let deserializer = toml::de::Deserializer::parse(text)
        .map_err(|error| invalid_document(path, text, &error))?;
    let decoded = serde_ignored::deserialize(deserializer, |field| {
        if unknown.is_none() {
            unknown = Some(field.to_string());
        }
    });
    match decoded {
        Ok(value) => match unknown {
            Some(field) => Err(AgentConfigError::UnknownField {
                path: path.to_path_buf(),
                field,
            }),
            None => Ok(value),
        },
        Err(error) => Err(invalid_document(path, text, &error)),
    }
}

fn invalid_document(path: &Path, text: &str, error: &toml::de::Error) -> AgentConfigError {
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
        path: path.to_path_buf(),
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
    reasoning: ReasoningRequest,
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

fn load_instructions(
    directory: &Path,
    source: InstructionsSource,
    budget: &mut Budget,
) -> Result<Instructions, AgentConfigError> {
    let text = match source {
        InstructionsSource::Inline(inline) => inline.text,
        InstructionsSource::File(file) => {
            let path = prompt_path(directory, &file.file)?;
            read_bounded(&path, PROMPT_BYTES, budget)?
        }
    };
    Instructions::new(text).map_err(AgentConfigError::from)
}

impl AgentDocument {
    /// Materializes the domain definition exactly once.
    pub(crate) fn into_definition(
        self,
        directory: &Path,
        budget: &mut Budget,
    ) -> Result<AgentDefinition, AgentConfigError> {
        self.generation
            .validate()
            .map_err(AgentConfigError::InvalidGeneration)?;
        Ok(AgentDefinition {
            id: AgentId::new(self.id)?,
            name: AgentName::new(self.name)?,
            description: self.description.map(AgentDescription::new).transpose()?,
            instructions: load_instructions(directory, self.instructions, budget)?,
            model: self.model.map(ModelDocument::into_selection).transpose()?,
            generation: self.generation,
            reasoning: self.reasoning,
            tools: self.tools.into_selection()?,
        })
    }
}
