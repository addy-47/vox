use std::{collections::HashMap, sync::Arc};

use super::{
    ask_user::AskUserTool, load_skill::LoadSkillTool, manage_task::ManageTaskTool,
    search_memory::MemorySearchTool, web_search::WebSearchTool, ToolDefinition,
};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use super::bash::BashTool;
use crate::{core::events::PipelineMode, services::llm::CanonicalToolDefinition};

/// Contextual filters governing tool availability on a per-turn basis.
#[derive(Debug, Clone, Default)]
pub struct ToolFilter {
    pub mode: PipelineMode,
    pub memory_retrieval_enabled: bool,
    pub web_search_enabled: bool,
}

/// Registry managing active tool definitions and dynamic per-turn filtering.
#[derive(Clone, Default)]
pub struct ToolRegistry {
    tools: HashMap<String, Arc<dyn ToolDefinition>>,
}

impl ToolRegistry {
    /// Initializes an empty tool registry.
    pub fn new() -> Self {
        Self {
            tools: HashMap::new(),
        }
    }

    /// Initializes a tool registry populated with the canonical built-in tools.
    pub fn with_default_tools() -> Self {
        let mut reg = Self::new();
        reg.register(Arc::new(MemorySearchTool));
        reg.register(Arc::new(WebSearchTool));
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        reg.register(Arc::new(BashTool));
        reg.register(Arc::new(ManageTaskTool));
        reg.register(Arc::new(AskUserTool));
        reg.register(Arc::new(LoadSkillTool));
        reg
    }

    /// Registers a tool definition in the active registry index.
    pub fn register(&mut self, tool: Arc<dyn ToolDefinition>) {
        self.tools.insert(tool.name().to_string(), tool);
    }

    /// Retrieves a tool definition by canonical name.
    pub fn get(&self, name: &str) -> Option<Arc<dyn ToolDefinition>> {
        self.tools.get(name).cloned()
    }

    /// Returns canonical definitions for all tools currently eligible under the provided turn filter.
    pub fn active_definitions(&self, filter: &ToolFilter) -> Vec<CanonicalToolDefinition> {
        let mut defs = Vec::new();
        for (name, tool) in &self.tools {
            if !tool.domain().matches(filter.mode) {
                continue;
            }
            if name == "search_memory" && !filter.memory_retrieval_enabled {
                log::info!(
                    "[Harness::Tools] '{}' excluded: memory retrieval disabled in settings",
                    name
                );
                continue;
            }
            if name == "web_search" && !filter.web_search_enabled {
                log::info!(
                    "[Harness::Tools] '{}' excluded: web search disabled in settings",
                    name
                );
                continue;
            }
            defs.push(tool.to_canonical(filter.mode));
        }
        defs.sort_by(|a, b| a.name.cmp(&b.name));
        defs
    }

    /// Returns canonical definitions for all registered tools matching the requested pipeline mode.
    pub fn canonical_definitions(&self, mode: PipelineMode) -> Vec<CanonicalToolDefinition> {
        let mut defs: Vec<CanonicalToolDefinition> = self
            .tools
            .values()
            .filter(|t| t.domain().matches(mode))
            .map(|t| t.to_canonical(mode))
            .collect();
        defs.sort_by(|a, b| a.name.cmp(&b.name));
        defs
    }
}
