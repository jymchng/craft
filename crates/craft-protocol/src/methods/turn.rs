//! `turn.*` methods.

use serde::{Deserialize, Serialize};

use crate::dto::{Item, LineRange, SessionConfig, SkillActivation, Turn, TurnStatus};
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
    /// Typed references the daemon expands into the model context (the
    /// `@path` mentions of a composer). At most 16. Unknown `kind`s are
    /// rejected (`invalid_params`), so a client never silently loses one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<InputReference>,
}

impl TurnInput {
    /// Text-only input.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            artifact_ids: Vec::new(),
            references: Vec::new(),
        }
    }
}

/// A typed reference of a [`TurnInput`], tagged by `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputReference {
    /// A workspace file or directory (`{"kind": "file_reference", "path":
    /// "src/lib.rs", "range": {"start_line": 10, "end_line": 40}}`).
    ///
    /// `path` is `/`-separated and relative to the workspace root; `..`,
    /// absolute paths and sensitive paths (`.env`, private keys, ...) are
    /// refused with a `validation` error (-32003), as is a path that does not exist.
    /// A file is expanded as its text (size-capped, with a truncation note),
    /// a directory as a listing of its entries; the user-message item records
    /// the reference (`file_references`).
    FileReference {
        /// Workspace-relative path.
        path: String,
        /// Lines to include (files only).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        range: Option<LineRange>,
    },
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
