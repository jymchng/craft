//! Agent definitions and delegation limits from `[agent.definitions]` and
//! `[agent.delegation]`.
//!
//! The library default reads **no user directory** (tests never touch the
//! real home); the `craft-daemon` binary fills `user_dirs` with
//! `~/.agents/agents` and `~/.claude/agents` when the configuration leaves it
//! empty (see `cli.rs`). Project directories (`.agents/agents`,
//! `.claude/agents`) are always read from the session's workspace; their
//! trust comes from `trust_projects` / `trusted_workspaces` only.

use std::sync::Arc;
use std::time::Duration;

use craft_application::services::{AgentCatalog, DelegationTimeouts};
use craft_config::CraftConfig;
use craft_domain::hierarchy::DelegationLimits;
use craft_domain::names::ToolId;
use craft_runtime::agent::READ_ONLY_TOOLS;

use crate::agent_definitions::{
    AgentCatalogConfig, AgentTrust, DefinitionLimits, FsAgentCatalog, builtin_definitions,
};
use crate::error::DaemonError;

/// The agent catalog of the daemon.
///
/// # Errors
///
/// [`DaemonError::Compose`] when a built-in definition fails validation.
pub fn catalog(config: &CraftConfig) -> Result<Arc<dyn AgentCatalog>, DaemonError> {
    Ok(Arc::new(FsAgentCatalog::new(catalog_config(config)?)))
}

/// The catalog configuration (built-in types always; user and project
/// directories only when `[agent.definitions] enabled`).
///
/// # Errors
///
/// [`DaemonError::Compose`] when a built-in definition fails validation.
pub fn catalog_config(config: &CraftConfig) -> Result<AgentCatalogConfig, DaemonError> {
    let defs = &config.agent.definitions;
    let builtins =
        builtin_definitions().map_err(|e| DaemonError::compose("the built-in agent types", e))?;
    let read_only_tools = READ_ONLY_TOOLS
        .iter()
        .map(|t| ToolId::new(*t))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| DaemonError::compose("the read-only tool list", e))?;
    let trust = if defs.trust_projects {
        AgentTrust::AllProjects
    } else if defs.trusted_workspaces.is_empty() {
        AgentTrust::UntrustedProjects
    } else {
        AgentTrust::Workspaces(defs.trusted_workspaces.clone())
    };
    let (user_dirs, project_dirs) = if defs.enabled {
        (
            defs.user_dirs.clone(),
            AgentCatalogConfig::default_project_dirs(),
        )
    } else {
        (Vec::new(), Vec::new())
    };
    Ok(AgentCatalogConfig {
        user_dirs,
        project_dirs,
        trust,
        limits: DefinitionLimits::default(),
        builtins,
        read_only_tools,
    })
}

/// Depth, fan-out and live-descendant limits.
#[must_use]
pub fn delegation_limits(config: &CraftConfig) -> DelegationLimits {
    let d = &config.agent.delegation;
    DelegationLimits {
        max_depth: d.max_depth,
        max_children: d.max_children,
        max_live_descendants: d.max_live_descendants,
    }
}

/// Wall-clock limits of delegations.
#[must_use]
pub fn delegation_timeouts(config: &CraftConfig) -> DelegationTimeouts {
    let d = &config.agent.delegation;
    DelegationTimeouts {
        default_secs: (d.default_timeout_seconds > 0).then_some(d.default_timeout_seconds),
        max_secs: (d.max_timeout_seconds > 0).then_some(d.max_timeout_seconds),
        sweep_interval: Duration::from_secs(d.sweep_interval_seconds.max(1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_follow_the_configuration() {
        let mut c = CraftConfig::default();
        assert_eq!(delegation_limits(&c), DelegationLimits::default());
        c.agent.delegation.max_depth = 1;
        c.agent.delegation.default_timeout_seconds = 30;
        c.agent.delegation.max_timeout_seconds = 20;
        assert_eq!(delegation_limits(&c).max_depth, 1);
        let t = delegation_timeouts(&c);
        assert_eq!(t.effective(None, None), Some(20));
        assert_eq!(t.effective(Some(5), None), Some(5));
        assert_eq!(t.effective(Some(15), Some(10)), Some(10));
    }

    #[test]
    fn the_library_default_reads_no_user_directory() {
        let cfg = catalog_config(&CraftConfig::default()).unwrap();
        assert!(cfg.user_dirs.is_empty());
        assert_eq!(cfg.trust, AgentTrust::UntrustedProjects);
        assert!(cfg.builtins.iter().any(|d| d.id.as_str() == "explore"));
    }
}
