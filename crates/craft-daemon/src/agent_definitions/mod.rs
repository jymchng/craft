//! Custom agent definitions (`.claude/agents/*.md`, `.agents/agents/*.md`).
//!
//! * [`parse`]: one file (YAML front matter + Markdown body), budgeted YAML.
//! * [`tools`]: Claude Code tool names to Craft tool ids.
//! * [`catalog`]: locations, precedence, trust; the
//!   [`AgentCatalog`](craft_application::services::AgentCatalog) adapter.
//!
//! The built-in types (`general-purpose`, `explore`, `plan`) come from
//! [`craft_runtime::agent::AgentRegistry::builtin_agent_types`] and are
//! converted with [`builtin_definitions`]. See `docs/extensions/agents.md`.

pub mod catalog;
pub mod diagnostic;
pub mod parse;
pub mod tools;

pub use catalog::{AgentCatalogConfig, AgentTrust, FsAgentCatalog};
pub use diagnostic::{AgentDiagnostic, Severity};
pub use parse::{DefinitionLimits, ParsedAgent, parse_agent_md};

use craft_domain::entities::AgentDefinition;
use craft_domain::errors::ValidationError;
use craft_runtime::agent::AgentRegistry;

/// The built-in delegation types as definitions (same ids, prompts and tool
/// lists as the runner's registry).
///
/// # Errors
///
/// Only if a constant fails validation.
pub fn builtin_definitions() -> Result<Vec<AgentDefinition>, ValidationError> {
    let mut out = Vec::new();
    for p in AgentRegistry::builtin_agent_types()? {
        let mut d =
            AgentDefinition::new(p.id.clone(), p.name.clone(), p.description, p.instructions)
                .map_err(|e| ValidationError::new("agent", e.to_string()))?;
        if let Some(tools) = p.tool_allow_list {
            d.allowed_tools = tools.into_iter().collect();
            d.tools_restricted = true;
        }
        d.default_model = p.model;
        d.default_provider = p.provider;
        d.reasoning_effort = p.reasoning_effort;
        d.can_delegate =
            d.allowed_tools.iter().any(|t| t.as_str() == "delegate") || !d.tools_restricted;
        d.skills = p.skills;
        out.push(d);
    }
    Ok(out)
}
