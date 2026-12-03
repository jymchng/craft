//! Client state: what the client integration layer keeps track of (PRD 06
//! §3.1). Connection status, the negotiated capabilities, the active
//! subscription, pending requests with their correlation ids, and the last
//! failure (for "retry").

use chrono::{DateTime, Utc};
use craft_protocol::capabilities::{CapabilitySet, names};
use craft_protocol::ids::{AttachmentId, SessionId};
use craft_protocol::methods::Method;

use super::session::StreamLink;
use crate::client::{ClientRequest, RequestId};
use crate::events::{ConnectionStatus, TuiFailure};

/// Requests that may be in flight at once; further ones are refused.
pub const MAX_PENDING_REQUESTS: usize = 64;

/// What the negotiated capability set allows. The TUI never assumes a
/// capability the server did not negotiate: affordances are gated on these
/// flags and a refused call is still handled gracefully.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Caps {
    /// `session.subscribe`: live event streams.
    pub subscribe: bool,
    /// `session.attach`.
    pub attach: bool,
    /// `session.create`.
    pub create: bool,
    /// `permission.approve`: this client may decide approvals.
    pub approve: bool,
    /// `streaming`: partial content events (`item.delta`, output chunks).
    pub streaming: bool,
    /// `rich_diff`: file change items are delivered natively.
    pub rich_diff: bool,
    /// `terminal`: command execution items are delivered natively.
    pub terminal: bool,
    /// `transcript.read`: `transcript.get` pagination.
    pub transcript_read: bool,
    /// `debug.inspect`: timeline and invocation inspectors.
    pub debug_inspect: bool,
    /// Session controls the server implements (from its method list).
    pub controls: ControlCaps,
    /// Agent-hub methods the server implements (from its method list).
    pub hub: HubCaps,
}

/// Agent-hub methods the server lists (ADR 0022). Listed is not the same as
/// enabled: a server without the hub store answers `unsupported_capability`,
/// and the hub then falls back as if the method were missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct HubCaps {
    /// `feed.subscribe`: pushed feed batches.
    pub feed_subscribe: bool,
    /// `feed.replay`: the feed by pulling (transports that cannot push).
    pub feed_replay: bool,
    /// `session.mark_seen`.
    pub mark_seen: bool,
    /// `hub.preferences.get` and `hub.preferences.set`.
    pub preferences: bool,
}

impl HubCaps {
    /// The flags for a server that lists `methods`.
    #[must_use]
    pub fn from_methods<S: AsRef<str>>(methods: &[S]) -> Self {
        let has = |method: Method| methods.iter().any(|m| m.as_ref() == method.as_str());
        Self {
            feed_subscribe: has(Method::FeedSubscribe),
            feed_replay: has(Method::FeedReplay),
            mark_seen: has(Method::SessionMarkSeen),
            preferences: has(Method::HubPreferencesGet) && has(Method::HubPreferencesSet),
        }
    }

    /// Everything listed (tests, demos).
    #[must_use]
    pub const fn all() -> Self {
        Self {
            feed_subscribe: true,
            feed_replay: true,
            mark_seen: true,
            preferences: true,
        }
    }
}

/// Session-control methods the server lists in `ServerCapabilities::methods`
/// (`system.capabilities`, also announced at the handshake). A command is
/// offered only when its method is listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct ControlCaps {
    /// `model.list`.
    pub model_list: bool,
    /// `session.set_model`.
    pub set_model: bool,
    /// `session.compact`.
    pub compact: bool,
    /// `session.context`.
    pub context: bool,
    /// `session.usage`.
    pub usage: bool,
    /// `workspace.list_files`.
    pub list_files: bool,
    /// `workspace.status`.
    pub workspace_status: bool,
    /// `workspace.diff`.
    pub workspace_diff: bool,
    /// `session.set_permission_mode`: the mode cycle and `/plan`.
    pub set_permission_mode: bool,
    /// `permission.list_policies`: `/permissions` and whether `bypass` is
    /// offered in the mode cycle.
    pub list_policies: bool,
    /// `permission.update_policy`: revoking a grant from `/permissions`.
    pub update_policy: bool,
    /// `skill.list`: `/skills` and `/<skill-name>`.
    pub skill_list: bool,
}

impl ControlCaps {
    /// The flags for a server that lists `methods`.
    #[must_use]
    pub fn from_methods<S: AsRef<str>>(methods: &[S]) -> Self {
        let has = |method: Method| methods.iter().any(|m| m.as_ref() == method.as_str());
        Self {
            model_list: has(Method::ModelList),
            set_model: has(Method::SessionSetModel),
            compact: has(Method::SessionCompact),
            context: has(Method::SessionContext),
            usage: has(Method::SessionUsage),
            list_files: has(Method::WorkspaceListFiles),
            workspace_status: has(Method::WorkspaceStatus),
            workspace_diff: has(Method::WorkspaceDiff),
            set_permission_mode: has(Method::SessionSetPermissionMode),
            list_policies: has(Method::PermissionListPolicies),
            update_policy: has(Method::PermissionUpdatePolicy),
            skill_list: has(Method::SkillList),
        }
    }

    /// Everything listed (tests, demos).
    #[must_use]
    pub const fn all() -> Self {
        Self {
            model_list: true,
            set_model: true,
            compact: true,
            context: true,
            usage: true,
            list_files: true,
            workspace_status: true,
            workspace_diff: true,
            set_permission_mode: true,
            list_policies: true,
            update_policy: true,
            skill_list: true,
        }
    }
}

impl Caps {
    /// Derives the flags from the negotiated set.
    #[must_use]
    pub fn from_set(set: &CapabilitySet) -> Self {
        Self {
            subscribe: set.contains(names::SESSION_SUBSCRIBE),
            attach: set.contains(names::SESSION_ATTACH),
            create: set.contains(names::SESSION_CREATE),
            approve: set.contains(names::PERMISSION_APPROVE),
            streaming: set.contains(names::STREAMING),
            rich_diff: set.contains(names::RICH_DIFF),
            terminal: set.contains(names::TERMINAL),
            transcript_read: set.contains(names::TRANSCRIPT_READ),
            debug_inspect: set.contains(names::DEBUG_INSPECT),
            controls: ControlCaps::default(),
            hub: HubCaps::default(),
        }
    }

    /// Adds the session controls the server's method list names.
    #[must_use]
    pub fn with_methods<S: AsRef<str>>(mut self, methods: &[S]) -> Self {
        self.controls = ControlCaps::from_methods(methods);
        self.hub = HubCaps::from_methods(methods);
        self
    }

    /// Everything enabled (tests, demos).
    #[must_use]
    pub const fn all() -> Self {
        Self {
            subscribe: true,
            attach: true,
            create: true,
            approve: true,
            streaming: true,
            rich_diff: true,
            terminal: true,
            transcript_read: true,
            debug_inspect: true,
            controls: ControlCaps::all(),
            hub: HubCaps::all(),
        }
    }
}

/// The capabilities the TUI can make use of. The host declares these in
/// `ConnectOptions::with_capabilities` before calling [`run`](crate::run);
/// the server's answer decides what is actually enabled.
#[must_use]
pub fn recommended_capabilities() -> CapabilitySet {
    CapabilitySet::try_from_names([
        names::SESSION_SUBSCRIBE,
        names::SESSION_ATTACH,
        names::SESSION_CREATE,
        names::PERMISSION_APPROVE,
        names::STREAMING,
        names::RICH_DIFF,
        names::TERMINAL,
        names::NOTIFICATIONS,
        names::TRANSCRIPT_READ,
        names::DEBUG_INSPECT,
    ])
    .unwrap_or_default()
}

/// A request that has been issued and not answered yet.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingRequest {
    /// Correlation id.
    pub id: RequestId,
    /// What was asked.
    pub request: ClientRequest,
    /// When it was issued.
    pub started_at: DateTime<Utc>,
}

/// The most recent failed request, kept so it can be retried.
#[derive(Debug, Clone, PartialEq)]
pub struct FailedRequest {
    /// What was asked.
    pub request: ClientRequest,
    /// Why it failed.
    pub failure: TuiFailure,
    /// When it failed.
    pub at: DateTime<Utc>,
}

/// The event subscription of the open session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionState {
    /// The session.
    pub session_id: SessionId,
    /// State of the stream.
    pub link: StreamLink,
    /// How often the projection was rebuilt from a snapshot (`Resynced`).
    pub resyncs: u32,
    /// How often the stream resumed after a reconnect.
    pub reconnects: u32,
    /// How often the projection was refreshed from `event.snapshot` because
    /// the stream delivered an event whose payload this version could not
    /// decode (see `SessionView::refresh`).
    pub refreshes: u32,
    /// Another refresh is wanted once the one in flight has answered.
    pub refresh_again: bool,
    /// This client's attachment to the session, when attached.
    pub attachment: Option<AttachmentId>,
}

/// Counters for the diagnostics view (never contain content or secrets).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClientStats {
    /// Events handled by the dispatcher.
    pub events: u64,
    /// Durable session events applied to the projection.
    pub session_events: u64,
    /// Requests issued.
    pub requests: u64,
    /// Requests that failed.
    pub failures: u64,
    /// Requests cancelled locally.
    pub cancelled: u64,
}

/// Client state.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientState {
    /// Negotiated capabilities.
    pub caps: Caps,
    /// Server version string.
    pub server_version: String,
    /// Connection status.
    pub connection: ConnectionStatus,
    /// Subscription of the open session.
    pub subscription: Option<SubscriptionState>,
    /// Requests in flight, oldest first.
    pub pending: Vec<PendingRequest>,
    /// Last failed request.
    pub last_failure: Option<FailedRequest>,
    /// Diagnostics counters.
    pub stats: ClientStats,
    /// Configuration profile (ADR 0031) the host selected for this client
    /// (`craft --profile`, `CRAFT_PROFILE`): sent as `profile` with every
    /// `session.create` that names none.
    pub session_profile: Option<String>,
    instance: String,
    next_request: u64,
    next_key: u64,
}

impl ClientState {
    /// Fresh client state. `instance` prefixes the idempotency keys minted by
    /// this TUI instance and must be unique per instance.
    #[must_use]
    pub fn new(caps: Caps, instance: impl Into<String>) -> Self {
        Self {
            caps,
            server_version: String::new(),
            connection: ConnectionStatus::Connected,
            subscription: None,
            pending: Vec::new(),
            last_failure: None,
            stats: ClientStats::default(),
            session_profile: None,
            instance: instance.into(),
            next_request: 0,
            next_key: 0,
        }
    }

    /// Registers a request as pending and returns its correlation id, or
    /// `None` when an identical read is already in flight or the pending
    /// table is full.
    pub fn begin(&mut self, request: &ClientRequest, now: DateTime<Utc>) -> Option<RequestId> {
        let duplicate_read =
            request.is_read() && self.pending.iter().any(|p| &p.request == request);
        if duplicate_read || self.pending.len() >= MAX_PENDING_REQUESTS {
            return None;
        }
        self.next_request += 1;
        self.stats.requests += 1;
        let id = RequestId(self.next_request);
        self.pending.push(PendingRequest {
            id,
            request: request.clone(),
            started_at: now,
        });
        Some(id)
    }

    /// Removes and returns the pending entry of `id`.
    pub fn finish(&mut self, id: RequestId) -> Option<PendingRequest> {
        let index = self.pending.iter().position(|p| p.id == id)?;
        Some(self.pending.remove(index))
    }

    /// True when a request matching `predicate` is in flight.
    #[must_use]
    pub fn is_pending(&self, predicate: impl Fn(&ClientRequest) -> bool) -> bool {
        self.pending.iter().any(|p| predicate(&p.request))
    }

    /// The session whose `OpenSession` request is in flight.
    #[must_use]
    pub fn opening(&self) -> Option<&SessionId> {
        self.pending.iter().rev().find_map(|p| match &p.request {
            ClientRequest::OpenSession { session_id, .. } => Some(session_id),
            _ => None,
        })
    }

    /// Requests the user is waiting for (background refreshes excluded).
    pub fn foreground_pending(&self) -> impl Iterator<Item = &PendingRequest> {
        self.pending.iter().filter(|p| !p.request.is_background())
    }

    /// Mints the next idempotency key of this instance.
    pub fn mint_key(&mut self) -> String {
        self.next_key += 1;
        format!("{}-{}", self.instance, self.next_key)
    }

    /// State of the open session's stream.
    #[must_use]
    pub fn link(&self) -> Option<&StreamLink> {
        self.subscription.as_ref().map(|s| &s.link)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::<Utc>::UNIX_EPOCH
    }

    #[test]
    fn pending_table_correlates_and_deduplicates_reads() {
        let mut client = ClientState::new(Caps::all(), "t");
        let first = client.begin(&ClientRequest::ListSessions, now()).unwrap();
        assert_eq!(client.begin(&ClientRequest::ListSessions, now()), None);
        let second = client.begin(&ClientRequest::ListApprovals, now()).unwrap();
        assert_ne!(first, second);
        assert!(client.is_pending(|r| matches!(r, ClientRequest::ListSessions)));
        assert_eq!(client.foreground_pending().count(), 0);
        assert_eq!(
            client.finish(first).map(|p| p.request),
            Some(ClientRequest::ListSessions)
        );
        assert_eq!(client.finish(first), None);
        assert!(client.begin(&ClientRequest::ListSessions, now()).is_some());
    }

    #[test]
    fn pending_table_is_bounded() {
        let mut client = ClientState::new(Caps::all(), "t");
        let session: SessionId = "ses_1".parse().unwrap();
        for n in 0..(MAX_PENDING_REQUESTS + 10) {
            client.begin(
                &ClientRequest::StartTurn {
                    session_id: session.clone(),
                    key: format!("k{n}"),
                    text: "x".into(),
                    skills: Vec::new(),
                    references: Vec::new(),
                },
                now(),
            );
        }
        assert_eq!(client.pending.len(), MAX_PENDING_REQUESTS);
    }

    #[test]
    fn keys_are_unique_per_instance() {
        let mut a = ClientState::new(Caps::all(), "a");
        let mut b = ClientState::new(Caps::all(), "b");
        assert_eq!(a.mint_key(), "a-1");
        assert_eq!(a.mint_key(), "a-2");
        assert_eq!(b.mint_key(), "b-1");
    }

    #[test]
    fn recommended_capabilities_are_valid_names() {
        let set = recommended_capabilities();
        assert!(set.contains(names::SESSION_SUBSCRIBE));
        let all_methods: Vec<&str> = Method::ALL.iter().map(|m| m.as_str()).collect();
        assert_eq!(Caps::from_set(&set).with_methods(&all_methods), Caps::all());
        assert_eq!(Caps::from_set(&CapabilitySet::new()), Caps::default());
    }

    #[test]
    fn session_controls_follow_the_method_list() {
        let caps = Caps::from_set(&recommended_capabilities()).with_methods(&[
            "session.set_model",
            "model.list",
            "workspace.diff",
        ]);
        assert!(caps.controls.set_model && caps.controls.model_list);
        assert!(caps.controls.workspace_diff && !caps.controls.workspace_status);
        assert!(!caps.controls.compact && !caps.controls.list_files);
        let none: [&str; 0] = [];
        assert_eq!(ControlCaps::from_methods(&none), ControlCaps::default());
    }
}
