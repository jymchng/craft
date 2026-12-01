//! `project.*` methods.

use serde::{Deserialize, Serialize};

use super::double_option;
use crate::dto::{JsonObject, Project};
use crate::ids::ProjectId;
use crate::pagination::{PageInfo, PageRequest};

/// Params of `project.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCreateParams {
    /// Display name.
    pub name: String,
    /// Description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Repository URL (no embedded credentials).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_url: Option<String>,
    /// Default branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    /// Configuration overrides.
    #[serde(default, skip_serializing_if = "JsonObject::is_empty")]
    pub configuration: JsonObject,
}

/// Params of `project.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectGetParams {
    /// Project.
    pub project_id: ProjectId,
}

/// Result of project methods returning one project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectResult {
    /// The project.
    pub project: Project,
}

/// Params of `project.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectListParams {
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `project.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectListResult {
    /// Projects.
    pub items: Vec<Project>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `project.update`. Absent fields are unchanged; an explicit `null`
/// clears optional fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectUpdateParams {
    /// Project.
    pub project_id: ProjectId,
    /// Reject the update with `session_conflict` unless the stored revision
    /// equals this value (optimistic concurrency).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    /// New name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// New description (`null` clears).
    #[serde(
        default,
        deserialize_with = "double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<Option<String>>,
    /// New repository URL (`null` clears).
    #[serde(
        default,
        deserialize_with = "double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub repository_url: Option<Option<String>>,
    /// New default branch (`null` clears).
    #[serde(
        default,
        deserialize_with = "double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_branch: Option<Option<String>>,
    /// Configuration keys to merge (a `null` value removes the key).
    #[serde(default, skip_serializing_if = "JsonObject::is_empty")]
    pub configuration: JsonObject,
}

/// Params of `project.delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDeleteParams {
    /// Project.
    pub project_id: ProjectId,
    /// Must be `true`; deleting is destructive and never implicit.
    pub confirm: bool,
}
