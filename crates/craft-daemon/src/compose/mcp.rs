//! MCP servers (`[[mcp.servers]]`): the [`McpManager`] over the shared tool
//! registry. MCP tools run through the same `ToolRuntime` and permission
//! broker as the built-in tools.
//!
//! Building the manager starts nothing; [`Daemon::start`](crate::Daemon::start)
//! connects the eager servers in the background (a slow or broken server
//! never delays startup) and the shutdown sequence stops them within the
//! deadline. Without configured servers the manager is empty and inert.

use std::sync::Arc;

use async_trait::async_trait;
use craft_config::{CraftConfig, CredentialRef};
use craft_mcp::{CredentialSource, McpDeps, McpLimits, McpManager};
use craft_observability::{Redactor, Secret};
use craft_provider::{ChainResolver, CredentialResolver, CredentialSpec};
use craft_tools::ToolRegistry;

use crate::error::DaemonError;

/// Resolves MCP credential references with the providers' resolver chain
/// (environment, files with safe permissions, keyring extension point).
#[derive(Debug)]
struct ResolverCredentials(ChainResolver);

#[async_trait]
impl CredentialSource for ResolverCredentials {
    async fn resolve(&self, reference: &CredentialRef) -> Result<Secret<String>, String> {
        self.0
            .resolve(&CredentialSpec::from(reference))
            .await
            .map_err(|e| e.to_string())
    }
}

/// Build the manager (nothing is started).
///
/// # Errors
///
/// [`DaemonError::Config`] when a configured server is unusable.
pub fn build(
    config: &CraftConfig,
    registry: &Arc<ToolRegistry>,
    redactor: &Arc<Redactor>,
) -> Result<McpManager, DaemonError> {
    McpManager::from_config(
        &config.mcp,
        McpDeps {
            registry: Arc::clone(registry),
            redactor: Arc::clone(redactor),
            credentials: Arc::new(ResolverCredentials(ChainResolver::standard(Some(
                Arc::clone(redactor),
            )))),
            limits: McpLimits::default(),
            parent_env: None,
        },
    )
    .map_err(|e| DaemonError::Config(format!("mcp: {e}")))
}
