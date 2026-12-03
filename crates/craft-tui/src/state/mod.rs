//! State management (PRD 06 §3): three layers with explicit owners.
//!
//! | Layer | Type | Owner | Content |
//! |---|---|---|---|
//! | Application state | [`ApplicationCache`] | the server; the TUI only *projects* it | sessions, the open session's [`SessionView`], approvals |
//! | Client state | [`ClientState`] | the client integration layer | connection, capabilities, subscription, pending requests, last failure |
//! | UI state | [`UiState`] | the TUI | navigation, composer, selections, dialogs, toasts, theme |
//!
//! [`AppState`] ties the three together. It is mutated only by the
//! [dispatcher](crate::dispatch); render code receives `&AppState`.
//! Dropping it (quitting or crashing) cannot affect a session: the
//! application layer is a cache of what the server said, never a source of
//! truth.

pub mod activity;
pub mod client;
pub mod controls;
pub mod hub;
pub mod permissions;
pub mod ring;
pub mod session;
pub mod subagents;
pub mod ui;

use chrono::{DateTime, Utc};
use craft_protocol::dto::{ApprovalRequest, Session, SessionStatus, SessionTreeNode, Workspace};
use craft_protocol::ids::{ApprovalId, SessionId, WorkspaceId};

pub use activity::{Activity, ActivityKind, ActivityState};
pub use client::{
    Caps, ClientState, ClientStats, ControlCaps, FailedRequest, HubCaps, PendingRequest,
    SubscriptionState, recommended_capabilities,
};
pub use controls::{ControlsCache, ControlsUi};
pub use ring::RingBuffer;
pub use session::{
    ItemView, LogBuffer, LogKey, Notice as SessionNotice, Projection, SessionView, StreamLink,
    TextPhase,
};
pub use ui::{
    ApprovalPromptUi, CompletionUi, ConversationUi, Dialog, HistorySearch, InfoTab, InfoUi, ListUi,
    NewSessionUi, Notice, NoticeLevel, NotificationState, OverlayState, PaletteUi, ParkedSession,
    QueuedInput, SessionBrowserUi, SessionFilter, TasksTab, TasksUi, TerminalUi, TypedDraft,
    UiPrefs, UiState,
};

use crate::navigation::{GuardContext, NavigationSnapshot, RouteId};

/// Sessions kept in the session list.
pub const MAX_SESSIONS: usize = 500;
/// Pending approvals kept across all sessions.
pub const MAX_APPROVALS: usize = 256;
/// Workspaces kept.
pub const MAX_WORKSPACES: usize = 200;
/// Text shown when the server lacks a capability or method.
pub const NOT_AVAILABLE: &str = "not available on this server";

/// True for statuses in which a session is doing or about to do work.
#[must_use]
pub const fn is_active_status(status: SessionStatus) -> bool {
    matches!(
        status,
        SessionStatus::Queued
            | SessionStatus::Running
            | SessionStatus::Recovering
            | SessionStatus::WaitingForApproval
            | SessionStatus::WaitingForInput
    )
}

/// The application-state layer: a cache of authoritative data obtained from
/// Craft. The TUI never mutates it on its own; every change is the reduction
/// of a server response, snapshot or event.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ApplicationCache {
    /// Sessions as last listed by the server.
    pub sessions: Vec<Session>,
    /// The list was loaded at least once.
    pub sessions_loaded: bool,
    /// Pending approvals across all sessions (from `permission.list`).
    pub approvals: Vec<ApprovalRequest>,
    /// The projection of the open session (snapshot + events).
    pub open: Option<SessionView>,
    /// Workspaces as last reported by the server (`workspace.get`/`list`).
    pub workspaces: Vec<Workspace>,
    /// Workspaces the server would not describe (not asked again).
    pub unknown_workspaces: Vec<WorkspaceId>,
    /// The open session with its child sessions (`session.tree`).
    pub tree: Option<SessionTreeNode>,
    /// What the hub's peek panel shows about the peeked session.
    pub hub_peek: hub::HubPeekData,
    /// Model catalog, context, usage and workspace views (session controls).
    pub controls: controls::ControlsCache,
    /// Rules in effect and the skill catalog of the open session.
    pub permissions: permissions::PermissionsCache,
    /// The child agents of the panel session (`agent.list`, `agent.inspect`).
    pub subagents: subagents::SubagentsCache,
}

impl ApplicationCache {
    /// Every pending approval known to this client: those of the open session
    /// (from its event stream, always current) first, then those of other
    /// sessions (from `permission.list`).
    #[must_use]
    pub fn pending_approvals(&self) -> Vec<&ApprovalRequest> {
        let mut all: Vec<&ApprovalRequest> = Vec::new();
        if let Some(view) = self.open.as_ref() {
            all.extend(view.pending_approvals.iter());
        }
        let current = self.open.as_ref().map(|view| &view.session.id);
        for approval in &self.approvals {
            let from_stream = current == Some(&approval.session_id);
            if !from_stream && !all.iter().any(|a| a.id == approval.id) {
                all.push(approval);
            }
        }
        all
    }

    /// Sessions matching a search text (title, id, tags), most recent first
    /// as delivered by the server.
    #[must_use]
    pub fn search_sessions(&self, needle: &str) -> Vec<&Session> {
        let needle = needle.to_lowercase();
        self.sessions
            .iter()
            .filter(|s| {
                needle.is_empty()
                    || s.title.to_lowercase().contains(&needle)
                    || s.id.as_str().to_lowercase().contains(&needle)
                    || s.tags.iter().any(|t| t.to_lowercase().contains(&needle))
            })
            .collect()
    }

    /// Replaces or inserts a workspace.
    pub fn upsert_workspace(&mut self, workspace: Workspace) {
        match self.workspaces.iter_mut().find(|w| w.id == workspace.id) {
            Some(slot) => *slot = workspace,
            None => {
                self.workspaces.push(workspace);
                if self.workspaces.len() > MAX_WORKSPACES {
                    self.workspaces.remove(0);
                }
            }
        }
    }

    /// Replaces or inserts a session in the list.
    pub fn upsert_session(&mut self, session: Session) {
        match self.sessions.iter_mut().find(|s| s.id == session.id) {
            Some(slot) => *slot = session,
            None => {
                self.sessions.insert(0, session);
                self.sessions.truncate(MAX_SESSIONS);
            }
        }
    }
}

/// The central state of the TUI.
#[derive(Debug, Clone, PartialEq)]
pub struct AppState {
    /// Application state (projection of server data).
    pub app: ApplicationCache,
    /// Client state.
    pub client: ClientState,
    /// UI state.
    pub ui: UiState,
    /// Wall clock, advanced by timer events.
    pub now: DateTime<Utc>,
    /// Set when the user asked to leave.
    pub should_quit: bool,
}

impl AppState {
    /// A fresh state showing `route`.
    #[must_use]
    pub fn new(client: ClientState, route: RouteId, now: DateTime<Utc>) -> Self {
        Self {
            app: ApplicationCache::default(),
            client,
            ui: UiState::new(route),
            now,
            should_quit: false,
        }
    }

    /// The projection of the open session.
    #[must_use]
    pub fn view(&self) -> Option<&SessionView> {
        self.app.open.as_ref()
    }

    /// Id of the open session.
    #[must_use]
    pub fn session_id(&self) -> Option<&SessionId> {
        self.app.open.as_ref().map(|view| &view.session.id)
    }

    /// Every pending approval known to this client: those of the open session
    /// (from its event stream, always current) first, then those of other
    /// sessions (from the last `permission.list`).
    #[must_use]
    pub fn pending_approvals(&self) -> Vec<&ApprovalRequest> {
        self.app.pending_approvals()
    }

    /// A pending approval by id.
    #[must_use]
    pub fn approval(&self, id: &ApprovalId) -> Option<&ApprovalRequest> {
        self.pending_approvals().into_iter().find(|a| &a.id == id)
    }

    /// Facts for navigation guards.
    #[must_use]
    pub fn guard_context(&self, opening_session: bool) -> GuardContext {
        GuardContext {
            has_session: opening_session
                || self.app.open.is_some()
                || self.client.opening().is_some(),
            can_create_sessions: self.client.caps.create,
            connected: !matches!(
                self.client.connection,
                crate::events::ConnectionStatus::Closed { .. }
            ),
        }
    }

    /// The restorable essence of where the user is (§7.2 route restoration).
    #[must_use]
    pub fn navigation_snapshot(&self) -> NavigationSnapshot {
        NavigationSnapshot {
            route: self.ui.navigation.current().to_string(),
            session: self.session_id().map(ToString::to_string),
        }
    }
}

#[cfg(test)]
mod tests;
