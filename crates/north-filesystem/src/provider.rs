//! One shared SDK backend and its four native declarations.
use norte_core::AnyFunction;
use norte_tools::files::FileSystem;
use norte_tools::{EditTool, ReadTool, SearchLimits, SearchTool, WriteTool};
use north_extension_api::ExtensionError;
use north_tools::{ToolContribution, ToolGroupId, ToolProvider, ToolProviderError};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

pub(crate) struct Provider {
    group: ToolGroupId,
    functions: [Arc<dyn AnyFunction>; 4],
}

impl Provider {
    pub(crate) fn new(files: Arc<dyn FileSystem>, root: PathBuf) -> Result<Self, ExtensionError> {
        let group = ToolGroupId::new("filesystem")
            .map_err(|_| ExtensionError::message("invalid filesystem group"))?;
        let read = ReadTool::new().with_file_system(files.clone());
        let write = WriteTool::new().with_file_system(files.clone());
        let edit = EditTool::new().with_file_system(files.clone());
        let search = SearchTool::new(files, root, SearchLimits::default());
        Ok(Self {
            group,
            functions: [
                Arc::new(read.into_declaration()),
                Arc::new(write.into_declaration()),
                Arc::new(edit.into_declaration()),
                Arc::new(search.into_declaration()),
            ],
        })
    }
}

#[async_trait::async_trait]
impl ToolProvider for Provider {
    async fn tools(&self) -> Result<Vec<ToolContribution>, ToolProviderError> {
        Ok(self
            .functions
            .iter()
            .map(|function| ToolContribution {
                function: Arc::clone(function),
                groups: BTreeSet::from([self.group.clone()]),
            })
            .collect())
    }
}
