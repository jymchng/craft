//! [`ToolRegistry`]: the set of tools a runtime offers.
//!
//! * Names and ids are unique; registering a second tool with either is an
//!   error (a tool can never silently shadow another).
//! * Listing is deterministic: tools are ordered by name.
//! * Visibility is the intersection of up to three allow-lists: the agent's
//!   and the session's (configured here) and the caller's
//!   [`ToolScope::allowed`]. No allow-list means "everything registered".
//! * MCP and custom tools register at any time through the same
//!   [`ToolRegistry::register`]; the registry is shared (`Arc`) and interior
//!   mutable, and calls in flight keep the tool they resolved.
//!
//! Registration validates the tool's metadata and compiles its input schema
//! once, so a malformed tool fails at registration instead of on first use.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use craft_application::ports::{ToolScope, ToolSpec};
use craft_domain::ids::SessionId;
use craft_domain::names::{AgentId, ToolId};
use serde_json::Value;

use crate::error::RegistryError;
use crate::schema::{CompiledSchema, close_schema};
use crate::tool::{Tool, ToolMeta};

/// A registered tool with its compiled schema.
#[derive(Clone)]
pub struct RegisteredTool {
    tool: Arc<dyn Tool>,
    schema: Arc<CompiledSchema>,
    input_schema: Arc<Value>,
}

impl std::fmt::Debug for RegisteredTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisteredTool")
            .field("name", &self.tool.meta().name)
            .finish_non_exhaustive()
    }
}

impl RegisteredTool {
    /// The tool.
    #[must_use]
    pub fn tool(&self) -> &Arc<dyn Tool> {
        &self.tool
    }

    /// Metadata.
    #[must_use]
    pub fn meta(&self) -> &ToolMeta {
        self.tool.meta()
    }

    /// The compiled input schema.
    #[must_use]
    pub fn schema(&self) -> &CompiledSchema {
        &self.schema
    }

    /// The schema the model sees (top-level object closed).
    #[must_use]
    pub fn advertised_schema(&self) -> &Value {
        &self.input_schema
    }

    /// What the model is told.
    #[must_use]
    pub fn spec(&self) -> ToolSpec {
        let m = self.meta();
        ToolSpec {
            id: m.id.clone(),
            name: m.name.clone(),
            description: m.description.clone(),
            input_schema: (*self.input_schema).clone(),
            version: m.version.clone(),
        }
    }
}

#[derive(Default)]
struct Inner {
    by_name: BTreeMap<String, RegisteredTool>,
    name_of_id: BTreeMap<ToolId, String>,
    agent_allow: HashMap<AgentId, BTreeSet<ToolId>>,
    session_allow: HashMap<SessionId, BTreeSet<ToolId>>,
}

/// The tool registry. Share it behind an `Arc`.
#[derive(Default)]
pub struct ToolRegistry {
    inner: RwLock<Inner>,
}

impl std::fmt::Debug for ToolRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolRegistry")
            .field("tools", &self.names())
            .finish()
    }
}

fn valid_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl ToolRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn read(&self) -> RwLockReadGuard<'_, Inner> {
        self.inner.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, Inner> {
        self.inner.write().unwrap_or_else(PoisonError::into_inner)
    }

    /// Register a tool.
    ///
    /// # Errors
    ///
    /// [`RegistryError::Duplicate`] when the name or id is taken;
    /// [`RegistryError::InvalidTool`] for bad metadata (name characters, empty
    /// description or permission list, timeout, replay policy that is unsafe
    /// for the side-effect class, schema that does not compile).
    pub fn register(&self, tool: Arc<dyn Tool>) -> Result<(), RegistryError> {
        let meta = tool.meta();
        let invalid = |reason: &str| RegistryError::InvalidTool {
            tool: meta.name.clone(),
            reason: reason.to_owned(),
        };
        if !valid_tool_name(&meta.name) {
            return Err(invalid(
                "name must be 1-64 characters of letters, digits, `_` or `-`",
            ));
        }
        if meta.description.trim().is_empty() {
            return Err(invalid("description must not be empty"));
        }
        if meta.permissions.is_empty() {
            return Err(invalid(
                "a tool must declare at least one permission category",
            ));
        }
        if meta.timeout.default.is_zero() || meta.timeout.default > meta.timeout.max {
            return Err(invalid("timeout default must be > 0 and <= max"));
        }
        if let Err(e) = meta.side_effect.validate_policy(&meta.replay) {
            return Err(RegistryError::InvalidTool {
                tool: meta.name.clone(),
                reason: e.to_string(),
            });
        }
        let input_schema = close_schema(meta.input_schema.clone());
        let schema =
            CompiledSchema::compile(&input_schema).map_err(|e| RegistryError::InvalidTool {
                tool: meta.name.clone(),
                reason: format!("input schema does not compile: {e}"),
            })?;
        let name = meta.name.clone();
        let id = meta.id.clone();
        let entry = RegisteredTool {
            tool,
            schema: Arc::new(schema),
            input_schema: Arc::new(input_schema),
        };
        let mut inner = self.write();
        if inner.by_name.contains_key(&name) || inner.name_of_id.contains_key(&id) {
            return Err(RegistryError::Duplicate(name));
        }
        inner.name_of_id.insert(id, name.clone());
        inner.by_name.insert(name, entry);
        Ok(())
    }

    /// Remove a tool by name. Calls already resolved keep running.
    pub fn unregister(&self, name: &str) -> Option<Arc<dyn Tool>> {
        let mut inner = self.write();
        let entry = inner.by_name.remove(name)?;
        inner.name_of_id.remove(&entry.meta().id);
        Some(entry.tool)
    }

    /// Look a tool up by the name the model used.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<RegisteredTool> {
        self.read().by_name.get(name).cloned()
    }

    /// Look a tool up by id.
    #[must_use]
    pub fn get_by_id(&self, id: &ToolId) -> Option<RegisteredTool> {
        let inner = self.read();
        inner
            .name_of_id
            .get(id)
            .and_then(|n| inner.by_name.get(n))
            .cloned()
    }

    /// Every tool, ordered by name.
    #[must_use]
    pub fn list(&self) -> Vec<RegisteredTool> {
        self.read().by_name.values().cloned().collect()
    }

    /// Every registered name, ordered.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.read().by_name.keys().cloned().collect()
    }

    /// Number of registered tools.
    #[must_use]
    pub fn len(&self) -> usize {
        self.read().by_name.len()
    }

    /// Whether no tool is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.read().by_name.is_empty()
    }

    /// Restrict an agent to `tools` (`None` removes the restriction).
    pub fn set_agent_allowlist(&self, agent: AgentId, tools: Option<BTreeSet<ToolId>>) {
        let mut inner = self.write();
        match tools {
            Some(t) => {
                inner.agent_allow.insert(agent, t);
            }
            None => {
                inner.agent_allow.remove(&agent);
            }
        }
    }

    /// Restrict a session to `tools` (`None` removes the restriction).
    pub fn set_session_allowlist(&self, session: SessionId, tools: Option<BTreeSet<ToolId>>) {
        let mut inner = self.write();
        match tools {
            Some(t) => {
                inner.session_allow.insert(session, t);
            }
            None => {
                inner.session_allow.remove(&session);
            }
        }
    }

    /// Tools visible to `scope`, ordered by name.
    #[must_use]
    pub fn visible(&self, scope: &ToolScope) -> Vec<RegisteredTool> {
        let inner = self.read();
        let agent = scope
            .agent_id
            .as_ref()
            .and_then(|a| inner.agent_allow.get(a));
        let session = scope
            .session_id
            .as_ref()
            .and_then(|s| inner.session_allow.get(s));
        inner
            .by_name
            .values()
            .filter(|t| {
                let id = &t.meta().id;
                agent.is_none_or(|a| a.contains(id))
                    && session.is_none_or(|s| s.contains(id))
                    && scope.allowed.as_ref().is_none_or(|a| a.contains(id))
            })
            .cloned()
            .collect()
    }

    /// Resolve `name` if it is visible to `scope`.
    #[must_use]
    pub fn resolve(&self, name: &str, scope: &ToolScope) -> Option<RegisteredTool> {
        let tool = self.get(name)?;
        self.visible(scope)
            .iter()
            .any(|t| t.meta().id == tool.meta().id)
            .then_some(tool)
    }
}
