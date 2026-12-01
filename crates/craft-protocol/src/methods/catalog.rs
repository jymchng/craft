//! `provider.*`, `model.*`, `tool.*`, `skill.*`, `workflow.*`, `artifact.*`.

use serde::{Deserialize, Serialize};

use crate::dto::{
    Artifact, ArtifactContent, MissingSkillInfo, ModelInfo, ProviderInfo, ShadowedSkillInfo,
    SkillInfo, SkillProblemInfo, ToolInfo, WorkflowInfo,
};
use crate::ids::{ArtifactId, ProjectId, SessionId, TurnId, WorkspaceId};
use crate::pagination::{PageInfo, PageRequest};

/// Result of `provider.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderListResult {
    /// Providers (never includes credentials).
    pub items: Vec<ProviderInfo>,
}

/// Params of `model.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelListParams {
    /// Restrict to a provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `model.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelListResult {
    /// Models.
    pub items: Vec<ModelInfo>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `tool.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolListParams {
    /// Restrict to the tools available to a session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
}

/// Result of `tool.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolListResult {
    /// Tools.
    pub items: Vec<ToolInfo>,
}

/// Params of `skill.list` and `workflow.list`.
///
/// Project-level skills are read from a workspace: pass `session_id` (its
/// workspace) or `workspace_id`. Without either only user-level and built-in
/// definitions are listed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogScopeParams {
    /// Include project-level definitions of this project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
    /// Include project-level definitions of this workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<WorkspaceId>,
    /// Include project-level definitions of this session's workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
}

/// Result of `skill.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillListResult {
    /// Skills, sorted by name.
    pub items: Vec<SkillInfo>,
    /// Skills hidden by another skill of the same name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shadowed: Vec<ShadowedSkillInfo>,
    /// Lock entries whose skill is not installed (the CLI's `missing`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<MissingSkillInfo>,
    /// Problems found while loading (invalid `SKILL.md`, integrity
    /// mismatches, ignored symlinks, ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<SkillProblemInfo>,
    /// Whether the workspace's project skills are trusted (absent without a
    /// workspace).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_trusted: Option<bool>,
}

/// Result of `workflow.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowListResult {
    /// Workflows.
    pub items: Vec<WorkflowInfo>,
}

/// Params of `artifact.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactGetParams {
    /// Artifact.
    pub artifact_id: ArtifactId,
    /// Return content as well as metadata.
    #[serde(default)]
    pub include_content: bool,
    /// Byte offset of the content range (default 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    /// Maximum bytes of content (server clamps).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<u64>,
}

/// Result of `artifact.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactGetResult {
    /// Metadata.
    pub artifact: Artifact,
    /// Content range, when requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<ArtifactContent>,
}

/// Params of `artifact.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactListParams {
    /// Session.
    pub session_id: SessionId,
    /// Restrict to a turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `artifact.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactListResult {
    /// Artifacts.
    pub items: Vec<Artifact>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}
