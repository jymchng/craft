//! `turn.*` methods.

use serde::{Deserialize, Serialize};

use crate::dto::{Item, SessionConfig, SkillActivation, Turn, TurnStatus};
use crate::ids::{ArtifactId, SessionId, TurnId};
use crate::pagination::{PageInfo, PageRequest, SortDirection};

/// User input of a turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnInput {
    /// Message text.
    pub text: String,
    /// Previously uploaded artifacts (files, images) attached to the message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_ids: Vec<ArtifactId>,
}

/// Params of `turn.start`.
///
/// By default only one turn is active per session. If another turn is active
/// the call fails with `session_conflict` unless `queue_if_busy` is set, in
/// which case the turn is queued. Send an idempotency key to make retries safe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnStartParams {
    /// Session.
    pub session_id: SessionId,
    /// Input.
    pub input: TurnInput,
    /// Per-turn configuration overrides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration: Option<SessionConfig>,
    /// Queue the turn when another is active instead of failing.
    #[serde(default)]
    pub queue_if_busy: bool,
    /// Skills the user explicitly activates for this turn (at most 16, no
    /// duplicates). Their instructions are added to the turn's context; they
    /// never grant tools or permissions. Unknown names are reported in the
    /// daemon log and ignored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<SkillActivation>,
}

/// Result of `turn.start`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnStartResult {
    /// The created turn (`pending`, `queued` or `running`).
    pub turn: Turn,
    /// The user-message item recorded for the input.
    pub input_item: Item,
}

/// Params of `turn.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnGetParams {
    /// Turn.
    pub turn_id: TurnId,
}

/// Result of turn methods returning one turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnResult {
    /// The turn.
    pub turn: Turn,
}

/// Params of `turn.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnListParams {
    /// Session.
    pub session_id: SessionId,
    /// Any of these statuses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub status: Vec<TurnStatus>,
    /// Order by turn sequence (default ascending).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<SortDirection>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `turn.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnListResult {
    /// Turns.
    pub items: Vec<Turn>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `turn.interrupt` and `turn.cancel` use this shape too (see
/// [`TurnGetParams`] for the id-only form); `reason` is optional.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnInterruptParams {
    /// Turn.
    pub turn_id: TurnId,
    /// Reason, for the audit trail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Params of `turn.cancel`.
pub type TurnCancelParams = TurnInterruptParams;

/// Params of `turn.steer`: inject guidance into the active turn without
/// starting a new one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnSteerParams {
    /// Active turn.
    pub turn_id: TurnId,
    /// Guidance text.
    pub text: String,
}

/// Result of `turn.steer`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnSteerResult {
    /// The turn.
    pub turn: Turn,
    /// The recorded user-message item.
    pub item: Item,
}
