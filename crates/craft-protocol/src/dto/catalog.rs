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

/// A reusable skill definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillInfo {
    /// Skill name (unique within scope).
    pub name: String,
    /// Description.
    pub description: String,
    /// Scope.
    pub scope: DefinitionScope,
    /// Tools the skill requires.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_tools: Vec<String>,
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
