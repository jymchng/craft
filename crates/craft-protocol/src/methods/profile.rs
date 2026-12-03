//! Configuration profiles (ADR 0031): `profile.list` and
//! `session.set_profile`. `session.create` takes the profile as its
//! `profile` param.

use serde::{Deserialize, Serialize};

use super::double_option;
use crate::dto::{ConfigProfileInfo, ModelInfo, Session};
use crate::ids::{SessionId, WorkspaceId};

/// Params of `profile.list`. Pass `session_id` (its workspace) or
/// `workspace_id` to include the profiles that workspace's project and
/// workspace files define or refine; without either only the daemon's own
/// files are read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileListParams {
    /// Include the project files of this session's workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Include the project files of this workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<WorkspaceId>,
}

/// Result of `profile.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileListResult {
    /// Configuration profiles, sorted by name.
    pub items: Vec<ConfigProfileInfo>,
    /// The daemon's own selection (`craft-daemon --profile`, its
    /// `CRAFT_PROFILE`, then `default_profile`): what a session created
    /// without `profile` gets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_profile: Option<String>,
}

/// Params of `session.set_profile`.
///
/// Applies a configuration profile from the next turn on: its provider,
/// model and reasoning effort replace the session's (keys it leaves unset are
/// kept) and its permission mode follows the rules of
/// `session.set_permission_mode`. `profile: null` clears
/// `configuration.profile` and keeps the values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSetProfileParams {
    /// Session.
    pub session_id: SessionId,
    /// Configuration profile name, or `null` to clear the label. Required.
    #[serde(deserialize_with = "double_option")]
    pub profile: Option<Option<String>>,
    /// Optimistic concurrency guard (`session.revision`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
}

/// Result of `session.set_profile`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSetProfileResult {
    /// The session after the change (`configuration.profile`, the applied
    /// values and `permission_mode`).
    pub session: Session,
    /// Facts about the session's model when the profile changed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelInfo>,
}
