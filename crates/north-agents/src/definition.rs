//! Declarative agent definitions.

use crate::identity::{AgentDescription, AgentId, AgentName};
use crate::instructions::Instructions;
use norte_core::{GenerationParams, ReasoningRequest};
use north_inference_api::ModelSelection;
use north_tools::ToolSelection;

/// One declarative agent definition.
///
/// It is inert data: not a grant, an execution, a conversation or an
/// authorization. A definition may name a model a particular consumer cannot
/// use; that is decided during resolution against the consumer's own
/// authorized catalog and tool snapshot.
#[derive(Clone)]
pub struct AgentDefinition {
    /// Stable identity, independent of the name and the storing file.
    pub id: AgentId,
    /// Human-readable name.
    pub name: AgentName,
    /// Optional longer description.
    pub description: Option<AgentDescription>,
    /// Effective instruction content.
    pub instructions: Instructions,
    /// Requested model, or the consumer's default when absent.
    pub model: Option<ModelSelection>,
    /// Complete generation parameters for this agent.
    pub generation: GenerationParams,
    /// Requested reasoning behavior.
    pub reasoning: ReasoningRequest,
    /// Tools this agent selects from its consumer's snapshot.
    pub tools: ToolSelection,
}
