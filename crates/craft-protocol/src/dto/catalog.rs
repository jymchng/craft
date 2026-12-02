use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{PermissionCategory, default_schema_version};
use crate::ids::{ArtifactId, SessionId, TurnId};

/// A configured model provider. Never includes credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderInfo {
    /// Stable provider identifier, for example `anthropic`.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Whether credentials are configured and the provider is usable.
    pub configured: bool,
    /// Health as last observed (`ok`, `degraded`, `unavailable`, `unknown`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<String>,
}

/// A model offered by a provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    /// Model identifier, as accepted in session configuration.
    pub id: String,
    /// Owning provider.
    pub provider_id: String,
    /// Display name.
    pub name: String,
    /// Context window in tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// Maximum output tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    /// Capability tags such as `tools`, `vision`, `reasoning`, `streaming`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
}

/// A tool available to agents.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInfo {
    /// Stable tool name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Category, for example `filesystem`, `shell`, `git`, `mcp`.
    pub category: String,
    /// Tool version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// JSON Schema of the input.
    #[serde(default)]
    pub input_schema: Value,
    /// Permissions the tool needs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<PermissionCategory>,
}

wire_enum!(
    /// Where a skill or workflow is defined.
    DefinitionScope {
        /// Built into craft.
        Builtin => "builtin",
        /// User-level.
        User => "user",
        /// Project-level.
        Project => "project",
    }
);

/// A reusable skill definition (an installed Agent Skill, `SKILL.md`).
///
/// Fields after `required_tools` were added additively; older servers omit
/// them and the defaults apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillInfo {
    /// Skill name (unique within scope).
    pub name: String,
    /// Description.
    pub description: String,
    /// Scope (provenance): `project`, `user` or `builtin`.
    pub scope: DefinitionScope,
    /// Tools the skill requires.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_tools: Vec<String>,
    /// Whether the skill is trusted. Untrusted (project skills of an
    /// untrusted workspace) are only used when the user activates them for a
    /// turn.
    #[serde(default = "default_true")]
    pub trusted: bool,
    /// Whether the skill can be activated; see `problem` when not.
    #[serde(default = "default_true")]
    pub available: bool,
    /// Why the skill is unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// Lock state, in the `skills` CLI vocabulary: `tracked` (matches the
    /// lock), `modified` (changed since installation), `untracked` (not in a
    /// lock), `unverifiable` (version 1 lock, empty hash, unreadable or
    /// non-UTF-8 files) or `pending` (not hashed yet). Clients must accept
    /// unknown values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrity: Option<String>,
    /// `source` of the lock entry (a path or URL; informational, never fetched).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_source: Option<String>,
    /// `sourceType` of the lock entry (`github`, `local`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_source_type: Option<String>,
    /// Hint for the arguments the skill expects (`argument-hint`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument_hint: Option<String>,
    /// Tools the skill declares (`allowed-tools`). They are pre-approved (no
    /// approval prompt) for a turn that activates the skill; deny rules and
    /// the permission mode still apply.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_tools: Vec<String>,
    /// The model is not told about this skill; only the user activates it
    /// (`disable-model-invocation`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub user_invocable_only: bool,
    /// The skill directory on the daemon's host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Size of the skill directory in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
}

const fn default_true() -> bool {
    true
}

/// A skill hidden by another skill of the same name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowedSkillInfo {
    /// Name.
    pub name: String,
    /// Scope of the hidden skill.
    pub scope: DefinitionScope,
    /// Directory of the hidden skill.
    pub path: String,
    /// Directory of the skill used instead.
    pub shadowed_by: String,
}

/// A lock entry whose skill is not installed (`skill.list` `missing`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingSkillInfo {
    /// Name in the lock.
    pub name: String,
    /// `project` (`skills-lock.json`) or `user` (`.skill-lock.json`).
    pub scope: DefinitionScope,
    /// `source` of the entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// `sourceType` of the entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_type: Option<String>,
}

/// A problem found while loading skills (`skill.list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillProblemInfo {
    /// `info`, `warning` or `error`.
    pub severity: String,
    /// Stable code, for example `missing_description` or `integrity_mismatch`.
    pub code: String,
    /// File or directory concerned.
    pub path: String,
    /// Skill concerned, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<String>,
    /// Message (with a hint when there is one).
    pub message: String,
}

/// A skill the user explicitly activates for one turn (`turn.start`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillActivation {
    /// Skill name, as listed by `skill.list`.
    pub name: String,
    /// Free-text arguments (for example the rest of a `/skill-name ...` line).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
}

/// A workflow definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowInfo {
    /// Workflow name (unique within scope).
    pub name: String,
    /// Description.
    pub description: String,
    /// Scope.
    pub scope: DefinitionScope,
    /// Number of steps.
    #[serde(default)]
    pub step_count: u32,
}

/// Metadata of a stored artifact (file, image, large tool output).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Artifact id (`art_...`).
    pub id: ArtifactId,
    /// Owning session.
    pub session_id: SessionId,
    /// Turn that produced it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// File or display name.
    pub name: String,
    /// Media type.
    pub media_type: String,
    /// Size in bytes.
    pub size_bytes: u64,
    /// Creation time.
    pub created_at: DateTime<Utc>,
}

wire_enum!(
    /// Encoding of inline artifact content.
    ContentEncoding {
        /// UTF-8 text.
        Utf8 => "utf8",
        /// Base64 (standard alphabet) bytes.
        Base64 => "base64",
    }
);

/// Inline artifact content returned by `artifact.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactContent {
    /// Encoding of `data`.
    pub encoding: ContentEncoding,
    /// The bytes of the range, encoded per `encoding`.
    pub data: String,
    /// Byte offset of the first byte returned.
    #[serde(default)]
    pub offset: u64,
    /// True if more bytes exist beyond this range.
    #[serde(default)]
    pub has_more: bool,
}
