//! Method registry and typed request/response dispatch.
//!
//! [`Method`] enumerates every client-to-server method with its metadata
//! ([`MethodSpec`]): namespace, whether authentication is required, the access
//! needed on the target resource ([`AccessRequirement`]) and its idempotency
//! class ([`Idempotency`]). [`Request`] and [`Response`] are the typed
//! counterparts: one variant per method carrying that method's params / result
//! type. Raw JSON-RPC method + params are converted with [`Request::parse`];
//! typed results are serialized with [`Response::to_value`].
//!
//! ```
//! use craft_protocol::methods::{Method, Request, Response, SystemHealthResult};
//! use craft_protocol::dto::Health;
//! use serde_json::json;
//!
//! // Server side: raw -> typed.
//! let req = Request::parse("system.health", None).unwrap();
//! assert_eq!(req.method(), Method::SystemHealth);
//! assert!(!req.method().spec().requires_auth());
//!
//! // Typed -> raw result.
//! let res = Response::SystemHealth(SystemHealthResult { status: Health::Ok, uptime_secs: 3 });
//! assert_eq!(res.to_value().unwrap(), json!({"status": "ok", "uptime_secs": 3}));
//!
//! // Unknown methods and bad params are structured errors.
//! assert_eq!(Request::parse("nope.nope", None).unwrap_err().code.as_i64(), -32601);
//! assert_eq!(
//!     Request::parse("session.get", Some(json!({"session_id": 5}))).unwrap_err().code.as_i64(),
//!     -32602
//! );
//! ```

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::events::{
    AckParams, AckResult, ReplayParams, ReplayResult, SubscribeParams, SubscribeResult,
};
use crate::jsonrpc::{self, RequestId, RequestMeta, RpcError};

mod agent;
mod auth;
mod catalog;
mod checkpoint;
mod client;
mod diagnostics;
mod event;
mod execution;
mod governance;
mod hub;
mod instructions;
mod invocation;
mod item;
mod memory;
mod messaging;
mod permission;
mod process;
mod profile;
mod project;
mod replay;
mod rewind;
mod runtime;
mod session;
mod session_controls;
mod system;
mod trace;
mod transcript;
mod turn;
mod workspace;
mod workspace_files;

pub use agent::*;
pub use auth::*;
pub use catalog::*;
pub use checkpoint::*;
pub use client::*;
pub use diagnostics::*;
pub use event::*;
pub use execution::*;
pub use governance::*;
pub use hub::*;
pub use instructions::*;
pub use invocation::*;
pub use item::*;
pub use memory::*;
pub use messaging::*;
pub use permission::*;
pub use process::*;
pub use profile::*;
pub use project::*;
pub use replay::*;
pub use rewind::*;
pub use runtime::*;
pub use session::*;
pub use session_controls::*;
pub use system::*;
pub use trace::*;
pub use transcript::*;
pub use turn::*;
pub use workspace::*;
pub use workspace_files::*;

/// Parameters of methods that take none. Accepts `{}`, `null` and absent params.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Empty {}

/// Result of methods that return nothing meaningful.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmptyResult {}

/// Result of delete operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteResult {
    /// True when something was deleted; false when it was already gone
    /// (deletes are idempotent).
    pub deleted: bool,
}

pub(crate) fn is_false(value: &bool) -> bool {
    !*value
}

/// Deserializes `Option<Option<T>>` so that an absent field is `None`
/// ("unchanged") and an explicit `null` is `Some(None)` ("clear").
pub(crate) fn double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Access the caller needs on the target resource.
///
/// For session-scoped methods the levels map to attachment access levels
/// (PRD §5.9). For project/workspace methods `Owner` means "owner of that
/// resource". The server MUST enforce this independently of what the client UI
/// shows (PRD §34.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AccessRequirement {
    /// No authentication needed.
    Public,
    /// Any authenticated principal; visibility filtering is applied to results.
    Authenticated,
    /// At least `observer` on the target session.
    Observer,
    /// At least `editor` on the target session.
    Editor,
    /// `approver` (or owner) on the target session.
    Approver,
    /// `owner` of the target resource.
    Owner,
    /// Server administrator.
    Admin,
}

impl AccessRequirement {
    /// Stable lowercase name used in documentation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Authenticated => "authenticated",
            Self::Observer => "observer",
            Self::Editor => "editor",
            Self::Approver => "approver",
            Self::Owner => "owner",
            Self::Admin => "admin",
        }
    }
}

/// Idempotency class of a method (PRD §6.6, AC-019).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Idempotency {
    /// Read-only; never has side effects.
    ReadOnly,
    /// Mutating but naturally idempotent: repeating the same request converges
    /// to the same state (for example `session.interrupt`, `permission.approve`
    /// by the same decider, deletes).
    Natural,
    /// Mutating and *not* naturally idempotent (creates resources, starts work).
    /// Clients SHOULD send `meta.idempotency_key`; the server MUST execute the
    /// first request with a given key once and replay the recorded outcome for
    /// duplicates (flagged `idempotent_replay`), or fail with
    /// `idempotency_conflict` when the same key carries different params.
    Keyed,
}

impl Idempotency {
    /// Stable lowercase name used in documentation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Natural => "natural",
            Self::Keyed => "keyed",
        }
    }

    /// Whether a client may blindly retry the request after a transport failure
    /// without an idempotency key.
    #[must_use]
    pub const fn safe_to_retry_without_key(self) -> bool {
        !matches!(self, Self::Keyed)
    }
}

/// Static metadata of a method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MethodSpec {
    /// The method.
    pub method: Method,
    /// Required access.
    pub access: AccessRequirement,
    /// Idempotency class.
    pub idempotency: Idempotency,
    /// Capability (and matching principal grant) the method needs in addition
    /// to `access`, or `None`. Debugging, replay and payload methods are gated
    /// this way so that access to a session never implies access to its
    /// diagnostics: see [`Method::required_capability`].
    pub capability: Option<&'static str>,
}

impl MethodSpec {
    /// Wire name, for example `session.create`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.method.as_str()
    }

    /// Namespace, the part before the first dot, for example `session`.
    #[must_use]
    pub fn namespace(&self) -> &'static str {
        self.method.namespace()
    }

    /// Whether the caller must be authenticated.
    #[must_use]
    pub const fn requires_auth(&self) -> bool {
        !matches!(self.access, AccessRequirement::Public)
    }
}

use AccessRequirement as A;
use Idempotency as I;

macro_rules! define_methods {
    ($(
        $(#[$doc:meta])*
        $variant:ident => $name:literal, $params:ty, $result:ty, $access:expr, $idem:expr;
    )+) => {
        /// Every client-to-server method.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Method {
            $( $(#[$doc])* $variant, )+
        }

        impl Method {
            /// All methods, in registry order.
            pub const ALL: &'static [Method] = &[ $( Self::$variant ),+ ];

            /// The wire name.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self { $( Self::$variant => $name, )+ }
            }

            /// Metadata of the method.
            #[must_use]
            pub const fn spec(self) -> MethodSpec {
                match self {
                    $( Self::$variant => MethodSpec { method: self, access: $access, idempotency: $idem, capability: required_capability(self) }, )+
                }
            }
        }

        /// A typed request: one variant per [`Method`] carrying its params.
        // A dispatch enum is built and consumed immediately, never stored in
        // bulk, so boxing every large variant would only add noise.
        #[allow(clippy::large_enum_variant)]
        #[derive(Debug, Clone, PartialEq)]
        pub enum Request {
            $( $(#[$doc])* $variant($params), )+
        }

        impl Request {
            /// The method this request invokes.
            #[must_use]
            pub const fn method(&self) -> Method {
                match self { $( Self::$variant(_) => Method::$variant, )+ }
            }

            /// Parses raw JSON-RPC `method` and `params`.
            ///
            /// # Errors
            ///
            /// * `-32601 method_not_found` for unknown methods;
            /// * `-32602 invalid_params` when `params` is not a JSON object or
            ///   does not match the method's schema.
            pub fn parse(method: &str, params: Option<Value>) -> Result<Self, RpcError> {
                let method: Method = method.parse()?;
                let params = normalize_params(method, params)?;
                match method {
                    $( Method::$variant => serde_json::from_value::<$params>(params)
                        .map(Self::$variant)
                        .map_err(|e| invalid_params(method, &e)), )+
                }
            }

            /// Serializes the params to a JSON object.
            ///
            /// # Errors
            ///
            /// Serialization of these plain data types does not fail in practice.
            pub fn to_params(&self) -> Result<Value, serde_json::Error> {
                match self { $( Self::$variant(p) => serde_json::to_value(p), )+ }
            }
        }

        /// A typed result: one variant per [`Method`] carrying its result.
        #[allow(clippy::large_enum_variant)]
        #[derive(Debug, Clone, PartialEq)]
        pub enum Response {
            $( $(#[$doc])* $variant($result), )+
        }

        impl Response {
            /// The method this result answers.
            #[must_use]
            pub const fn method(&self) -> Method {
                match self { $( Self::$variant(_) => Method::$variant, )+ }
            }

            /// Serializes the result to its JSON-RPC `result` value.
            ///
            /// # Errors
            ///
            /// Serialization of these plain data types does not fail in practice.
            pub fn to_value(&self) -> Result<Value, serde_json::Error> {
                match self { $( Self::$variant(r) => serde_json::to_value(r), )+ }
            }

            /// Parses a JSON-RPC `result` for `method` (client side).
            ///
            /// # Errors
            ///
            /// The serde error when the value does not match the method's result schema.
            pub fn parse(method: Method, value: Value) -> Result<Self, serde_json::Error> {
                match method {
                    $( Method::$variant => serde_json::from_value::<$result>(value).map(Self::$variant), )+
                }
            }
        }
    };
}

fn normalize_params(method: Method, params: Option<Value>) -> Result<Value, RpcError> {
    match params {
        None | Some(Value::Null) => Ok(Value::Object(serde_json::Map::new())),
        Some(v @ Value::Object(_)) => Ok(v),
        Some(_) => Err(RpcError::invalid_params(format!(
            "`{}` expects named parameters (a JSON object)",
            method.as_str()
        ))),
    }
}

fn invalid_params(method: Method, err: &serde_json::Error) -> RpcError {
    RpcError::invalid_params(format!("invalid params for `{}`: {err}", method.as_str()))
}

define_methods! {
    // ---- system ----
    /// `system.health`: liveness probe.
    SystemHealth => "system.health", Empty, SystemHealthResult, A::Public, I::ReadOnly;
    /// `system.info`: server identity and runtime facts.
    SystemInfo => "system.info", Empty, SystemInfoResult, A::Authenticated, I::ReadOnly;
    /// `system.version`: version information usable before authentication.
    SystemVersion => "system.version", Empty, SystemVersionResult, A::Public, I::ReadOnly;
    /// `system.capabilities`: features, methods, event types and limits.
    SystemCapabilities => "system.capabilities", Empty, SystemCapabilitiesResult, A::Authenticated, I::ReadOnly;
    /// `system.shutdown`: gracefully stop the daemon.
    SystemShutdown => "system.shutdown", SystemShutdownParams, SystemShutdownResult, A::Admin, I::Natural;
    // ---- auth ----
    /// `auth.authenticate`: establish a principal on the connection.
    AuthAuthenticate => "auth.authenticate", AuthAuthenticateParams, AuthAuthenticateResult, A::Public, I::Natural;
    /// `auth.token.create`: mint an API token.
    AuthTokenCreate => "auth.token.create", AuthTokenCreateParams, AuthTokenCreateResult, A::Authenticated, I::Keyed;
    /// `auth.token.revoke`: revoke an API token.
    AuthTokenRevoke => "auth.token.revoke", AuthTokenRevokeParams, AuthTokenRevokeResult, A::Authenticated, I::Natural;
    /// `auth.token.list`: list API tokens (metadata only).
    AuthTokenList => "auth.token.list", AuthTokenListParams, AuthTokenListResult, A::Authenticated, I::ReadOnly;
    // ---- client ----
    /// `client.hello`: register the client, negotiate version and capabilities.
    ClientHello => "client.hello", ClientHelloParams, ClientHelloResult, A::Public, I::Natural;
    /// `client.bye`: deregister the client gracefully (never stops sessions).
    ClientBye => "client.bye", ClientByeParams, EmptyResult, A::Authenticated, I::Natural;
    /// `client.list`: presence of connected clients.
    ClientList => "client.list", ClientListParams, ClientListResult, A::Authenticated, I::ReadOnly;
    /// `client.update_presence`: set this client's presence status.
    ClientUpdatePresence => "client.update_presence", ClientUpdatePresenceParams, ClientUpdatePresenceResult, A::Authenticated, I::Natural;
    // ---- project ----
    /// `project.create`
    ProjectCreate => "project.create", ProjectCreateParams, ProjectResult, A::Authenticated, I::Keyed;
    /// `project.get`
    ProjectGet => "project.get", ProjectGetParams, ProjectResult, A::Authenticated, I::ReadOnly;
    /// `project.list`
    ProjectList => "project.list", ProjectListParams, ProjectListResult, A::Authenticated, I::ReadOnly;
    /// `project.update`
    ProjectUpdate => "project.update", ProjectUpdateParams, ProjectResult, A::Owner, I::Natural;
    /// `project.delete`
    ProjectDelete => "project.delete", ProjectDeleteParams, DeleteResult, A::Owner, I::Natural;
    // ---- workspace ----
    /// `workspace.create`
    WorkspaceCreate => "workspace.create", WorkspaceCreateParams, WorkspaceResult, A::Authenticated, I::Keyed;
    /// `workspace.get`
    WorkspaceGet => "workspace.get", WorkspaceGetParams, WorkspaceResult, A::Authenticated, I::ReadOnly;
    /// `workspace.list`
    WorkspaceList => "workspace.list", WorkspaceListParams, WorkspaceListResult, A::Authenticated, I::ReadOnly;
    /// `workspace.update`
    WorkspaceUpdate => "workspace.update", WorkspaceUpdateParams, WorkspaceResult, A::Owner, I::Natural;
    /// `workspace.delete`
    WorkspaceDelete => "workspace.delete", WorkspaceDeleteParams, DeleteResult, A::Owner, I::Natural;
    /// `workspace.snapshot`
    WorkspaceSnapshot => "workspace.snapshot", WorkspaceSnapshotParams, WorkspaceSnapshotResult, A::Owner, I::Keyed;
    /// `workspace.restore`
    WorkspaceRestore => "workspace.restore", WorkspaceRestoreParams, WorkspaceRestoreResult, A::Owner, I::Keyed;
    /// `workspace.list_files`: files of a session's workspace (`.gitignore`-aware, policy-filtered).
    WorkspaceListFiles => "workspace.list_files", WorkspaceListFilesParams, WorkspaceListFilesResult, A::Observer, I::ReadOnly;
    /// `workspace.status`: git status of a session's workspace.
    WorkspaceStatus => "workspace.status", WorkspaceStatusParams, WorkspaceStatusResult, A::Observer, I::ReadOnly;
    /// `workspace.diff`: changed files of a session's workspace with unified diff text.
    WorkspaceDiff => "workspace.diff", WorkspaceDiffParams, WorkspaceDiffResult, A::Observer, I::ReadOnly;
    // ---- session ----
    /// `session.create`
    SessionCreate => "session.create", SessionCreateParams, SessionResult, A::Authenticated, I::Keyed;
    /// `session.get`
    SessionGet => "session.get", SessionGetParams, SessionResult, A::Observer, I::ReadOnly;
    /// `session.list`
    SessionList => "session.list", SessionListParams, SessionListResult, A::Authenticated, I::ReadOnly;
    /// `session.update`
    SessionUpdate => "session.update", SessionUpdateParams, SessionResult, A::Editor, I::Natural;
    /// `session.archive`
    SessionArchive => "session.archive", SessionIdParams, SessionResult, A::Editor, I::Natural;
    /// `session.unarchive`
    SessionUnarchive => "session.unarchive", SessionIdParams, SessionResult, A::Editor, I::Natural;
    /// `session.delete`: explicitly authorized destructive operation.
    SessionDelete => "session.delete", SessionDeleteParams, DeleteResult, A::Owner, I::Natural;
    /// `session.fork`
    SessionFork => "session.fork", SessionForkParams, SessionForkResult, A::Observer, I::Keyed;
    /// `session.clone`
    SessionClone => "session.clone", SessionCloneParams, SessionResult, A::Observer, I::Keyed;
    /// `session.attach`
    SessionAttach => "session.attach", SessionAttachParams, SessionAttachResult, A::Observer, I::Natural;
    /// `session.detach`
    SessionDetach => "session.detach", SessionDetachParams, SessionDetachResult, A::Observer, I::Natural;
    /// `session.resume`
    SessionResume => "session.resume", SessionResumeParams, SessionResumeResult, A::Editor, I::Natural;
    /// `session.interrupt`: stop the current turn.
    SessionInterrupt => "session.interrupt", SessionInterruptParams, SessionInterruptResult, A::Editor, I::Natural;
    /// `session.cancel`: cancel queued or active work.
    SessionCancel => "session.cancel", SessionCancelParams, SessionCancelResult, A::Editor, I::Natural;
    /// `session.terminate`: stop the associated runtime.
    SessionTerminate => "session.terminate", SessionTerminateParams, SessionTerminateResult, A::Owner, I::Natural;
    /// `session.subscribe`: replay-to-live event subscription.
    SessionSubscribe => "session.subscribe", SubscribeParams, SubscribeResult, A::Observer, I::Natural;
    /// `session.unsubscribe`
    SessionUnsubscribe => "session.unsubscribe", SessionUnsubscribeParams, SessionUnsubscribeResult, A::Observer, I::Natural;
    /// `session.set_execution_mode`
    SessionSetExecutionMode => "session.set_execution_mode", SessionSetExecutionModeParams, SessionResult, A::Editor, I::Natural;
    /// `session.tree`: parent/child hierarchy.
    SessionTree => "session.tree", SessionTreeParams, SessionTreeResult, A::Observer, I::ReadOnly;
    /// `session.set_model`: validated provider / model / reasoning-effort override from the next turn on.
    SessionSetModel => "session.set_model", SessionSetModelParams, SessionSetModelResult, A::Editor, I::Natural;
    /// `session.compact`: summarize older history in a compaction turn (history is kept).
    SessionCompact => "session.compact", SessionCompactParams, SessionCompactResult, A::Editor, I::Keyed;
    /// `session.context`: context-window usage of the session.
    SessionContext => "session.context", SessionIdParams, SessionContextResult, A::Observer, I::ReadOnly;
    /// `session.usage`: token and cost totals of the session.
    SessionUsage => "session.usage", SessionUsageParams, SessionUsageResult, A::Observer, I::ReadOnly;
    /// `session.set_permission_mode`: the daemon-enforced permission mode.
    SessionSetPermissionMode => "session.set_permission_mode", SessionSetPermissionModeParams, SessionResult, A::Editor, I::Natural;
    /// `session.set_profile`: apply a configuration profile (ADR 0031) from the next turn on.
    SessionSetProfile => "session.set_profile", SessionSetProfileParams, SessionSetProfileResult, A::Editor, I::Natural;
    /// `session.rewind`: restore files and/or the conversation to a turn boundary (ADR 0021).
    SessionRewind => "session.rewind", SessionRewindParams, SessionRewindResult, A::Editor, I::Keyed;
    /// `session.checkpoints.list`: user turns with change summaries (rewind picker).
    SessionCheckpointsList => "session.checkpoints.list", SessionCheckpointsListParams, SessionCheckpointsListResult, A::Observer, I::ReadOnly;
    /// `files.changed`: files changed by a session or one turn.
    FilesChanged => "files.changed", FilesChangedParams, FilesChangedResult, A::Observer, I::ReadOnly;
    /// `session.mark_seen`: record that the caller has seen a session (per-principal attention).
    SessionMarkSeen => "session.mark_seen", SessionMarkSeenParams, SessionMarkSeenResult, A::Observer, I::Natural;
    /// `session.peers`: sessions the asking session can message (WP11).
    SessionPeers => "session.peers", SessionPeersParams, SessionPeersResult, A::Observer, I::ReadOnly;
    /// `session.message.send`: a message to another session, queued at its next tool round or starting a turn (WP11).
    SessionMessageSend => "session.message.send", SessionMessageSendParams, SessionMessageSendResult, A::Authenticated, I::Keyed;
    /// `session.notify_when_idle`: one notice when another session is next idle (WP11).
    SessionNotifyWhenIdle => "session.notify_when_idle", SessionNotifyWhenIdleParams, SessionNotifyWhenIdleResult, A::Editor, I::Natural;
    // ---- turn ----
    /// `turn.start`
    TurnStart => "turn.start", TurnStartParams, TurnStartResult, A::Editor, I::Keyed;
    /// `turn.get`
    TurnGet => "turn.get", TurnGetParams, TurnResult, A::Observer, I::ReadOnly;
    /// `turn.list`
    TurnList => "turn.list", TurnListParams, TurnListResult, A::Observer, I::ReadOnly;
    /// `turn.interrupt`
    TurnInterrupt => "turn.interrupt", TurnInterruptParams, TurnResult, A::Editor, I::Natural;
    /// `turn.cancel`
    TurnCancel => "turn.cancel", TurnCancelParams, TurnResult, A::Editor, I::Natural;
    /// `turn.steer`: inject guidance into the active turn.
    TurnSteer => "turn.steer", TurnSteerParams, TurnSteerResult, A::Editor, I::Keyed;
    // ---- item ----
    /// `item.get`
    ItemGet => "item.get", ItemGetParams, ItemResult, A::Observer, I::ReadOnly;
    /// `item.list`
    ItemList => "item.list", ItemListParams, ItemListResult, A::Observer, I::ReadOnly;
    // ---- permission ----
    /// `permission.list`
    PermissionList => "permission.list", PermissionListParams, PermissionListResult, A::Observer, I::ReadOnly;
    /// `permission.get`
    PermissionGet => "permission.get", PermissionGetParams, PermissionResult, A::Observer, I::ReadOnly;
    /// `permission.approve`: atomic; exactly one decision is ever applied.
    PermissionApprove => "permission.approve", PermissionApproveParams, PermissionDecisionResult, A::Approver, I::Natural;
    /// `permission.reject`: atomic; exactly one decision is ever applied.
    PermissionReject => "permission.reject", PermissionRejectParams, PermissionDecisionResult, A::Approver, I::Natural;
    /// `permission.update_policy`
    PermissionUpdatePolicy => "permission.update_policy", PermissionUpdatePolicyParams, PermissionUpdatePolicyResult, A::Owner, I::Natural;
    /// `permission.list_policies`: read-only view of the rules in effect.
    PermissionListPolicies => "permission.list_policies", PermissionListPoliciesParams, PermissionListPoliciesResult, A::Observer, I::ReadOnly;
    // ---- runtime ----
    /// `runtime.get`
    RuntimeGet => "runtime.get", RuntimeGetParams, RuntimeResult, A::Observer, I::ReadOnly;
    /// `runtime.list`
    RuntimeList => "runtime.list", RuntimeListParams, RuntimeListResult, A::Authenticated, I::ReadOnly;
    /// `runtime.restart`
    RuntimeRestart => "runtime.restart", RuntimeRestartParams, RuntimeResult, A::Owner, I::Keyed;
    /// `runtime.stop`
    RuntimeStop => "runtime.stop", RuntimeStopParams, RuntimeResult, A::Owner, I::Natural;
    /// `runtime.inspect`
    RuntimeInspect => "runtime.inspect", RuntimeGetParams, RuntimeInspectResult, A::Observer, I::ReadOnly;
    // ---- agent ----
    /// `agent.list`
    AgentList => "agent.list", AgentListParams, AgentListResult, A::Observer, I::ReadOnly;
    /// `agent.get`
    AgentGet => "agent.get", AgentGetParams, AgentResult, A::Observer, I::ReadOnly;
    /// `agent.spawn`: create a child session and delegate a task to it.
    AgentSpawn => "agent.spawn", AgentSpawnParams, AgentResult, A::Editor, I::Keyed;
    /// `agent.delegate`: delegate a task to an existing child session.
    AgentDelegate => "agent.delegate", AgentDelegateParams, AgentResult, A::Editor, I::Keyed;
    /// `agent.cancel`
    AgentCancel => "agent.cancel", AgentGetParams, AgentResult, A::Editor, I::Natural;
    /// `agent.inspect`
    AgentInspect => "agent.inspect", AgentGetParams, AgentInspectResult, A::Observer, I::ReadOnly;
    /// `agent.definitions.list`: built-in, user and project agent definitions.
    AgentDefinitionsList => "agent.definitions.list", AgentDefinitionsListParams, AgentDefinitionsListResult, A::Authenticated, I::ReadOnly;
    // ---- process ----
    /// `process.list`
    ProcessList => "process.list", ProcessListParams, ProcessListResult, A::Observer, I::ReadOnly;
    /// `process.get`
    ProcessGet => "process.get", ProcessGetParams, ProcessResult, A::Observer, I::ReadOnly;
    /// `process.start`
    ProcessStart => "process.start", ProcessStartParams, ProcessResult, A::Editor, I::Keyed;
    /// `process.stop`
    ProcessStop => "process.stop", ProcessStopParams, ProcessResult, A::Editor, I::Natural;
    /// `process.restart`
    ProcessRestart => "process.restart", ProcessGetParams, ProcessResult, A::Editor, I::Keyed;
    /// `process.signal`
    ProcessSignal => "process.signal", ProcessSignalParams, ProcessResult, A::Editor, I::Keyed;
    /// `process.logs`
    ProcessLogs => "process.logs", ProcessLogsParams, ProcessLogsResult, A::Observer, I::ReadOnly;
    // ---- background work (WP5) ----
    /// `monitor.list`
    MonitorList => "monitor.list", MonitorListParams, MonitorListResult, A::Observer, I::ReadOnly;
    /// `monitor.stop`
    MonitorStop => "monitor.stop", MonitorStopParams, MonitorResult, A::Editor, I::Natural;
    /// `tool.background`: move a running shell tool call to the background.
    ToolBackground => "tool.background", ToolBackgroundParams, ToolBackgroundResult, A::Editor, I::Natural;
    // ---- catalog ----
    /// `provider.list`
    ProviderList => "provider.list", Empty, ProviderListResult, A::Authenticated, I::ReadOnly;
    /// `model.list`
    ModelList => "model.list", ModelListParams, ModelListResult, A::Authenticated, I::ReadOnly;
    /// `tool.list`
    ToolList => "tool.list", ToolListParams, ToolListResult, A::Authenticated, I::ReadOnly;
    /// `skill.list`
    SkillList => "skill.list", CatalogScopeParams, SkillListResult, A::Authenticated, I::ReadOnly;
    /// `profile.list`: the configuration profiles (ADR 0031), not agent profiles.
    ProfileList => "profile.list", ProfileListParams, ProfileListResult, A::Authenticated, I::ReadOnly;
    /// `instructions.resolve`: the instruction files (`CLAUDE.md` family) a session's requests carry.
    InstructionsResolve => "instructions.resolve", InstructionsResolveParams, InstructionsResolveResult, A::Observer, I::ReadOnly;
    /// `workflow.list`
    WorkflowList => "workflow.list", CatalogScopeParams, WorkflowListResult, A::Authenticated, I::ReadOnly;
    /// `artifact.get`
    ArtifactGet => "artifact.get", ArtifactGetParams, ArtifactGetResult, A::Observer, I::ReadOnly;
    /// `artifact.list`
    ArtifactList => "artifact.list", ArtifactListParams, ArtifactListResult, A::Observer, I::ReadOnly;
    // ---- event ----
    /// `event.replay`: fetch events after a sequence (gap recovery).
    EventReplay => "event.replay", ReplayParams, ReplayResult, A::Observer, I::ReadOnly;
    /// `event.list`: query events with filters and opaque cursors.
    EventList => "event.list", EventListParams, EventListResult, A::Observer, I::ReadOnly;
    /// `event.ack`: acknowledge processed events.
    EventAck => "event.ack", AckParams, AckResult, A::Observer, I::Natural;
    /// `event.snapshot`: session snapshot for fast bootstrap and cursor-expiry recovery.
    EventSnapshot => "event.snapshot", EventSnapshotParams, EventSnapshotResult, A::Observer, I::ReadOnly;
    // ---- feed (daemon-wide, ADR 0022) ----
    /// `feed.subscribe`: replay-to-live subscription to the daemon-wide feed (`feed.notify`).
    FeedSubscribe => "feed.subscribe", FeedSubscribeParams, FeedSubscribeResult, A::Authenticated, I::Natural;
    /// `feed.unsubscribe`
    FeedUnsubscribe => "feed.unsubscribe", FeedUnsubscribeParams, FeedUnsubscribeResult, A::Authenticated, I::Natural;
    /// `feed.replay`: one page of the feed after a cursor (pull model).
    FeedReplay => "feed.replay", FeedReplayParams, FeedReplayResult, A::Authenticated, I::ReadOnly;
    // ---- hub preferences ----
    /// `hub.preferences.get`: the caller's agent-hub preferences.
    HubPreferencesGet => "hub.preferences.get", Empty, HubPreferencesResult, A::Authenticated, I::ReadOnly;
    /// `hub.preferences.set`: replace the caller's agent-hub preferences (compare-and-set).
    HubPreferencesSet => "hub.preferences.set", HubPreferencesSetParams, HubPreferencesResult, A::Authenticated, I::Natural;
    // ---- diagnostics ----
    /// `diagnostics.run`
    DiagnosticsRun => "diagnostics.run", DiagnosticsRunParams, DiagnosticsResult, A::Admin, I::ReadOnly;
    /// `diagnostics.session`
    DiagnosticsSession => "diagnostics.session", DiagnosticsSessionParams, DiagnosticsResult, A::Observer, I::ReadOnly;
    /// `diagnostics.export`: sanitized-by-default diagnostic bundle.
    DiagnosticsExport => "diagnostics.export", DiagnosticsExportParams, DiagnosticsExportResult, A::Observer, I::Keyed;
    // ---- transcript (PRD 04 section 5) ----
    /// `transcript.get`: cursor, sequence and anchor based transcript reads.
    TranscriptGet => "transcript.get", TranscriptGetParams, TranscriptGetResult, A::Observer, I::ReadOnly;
    /// `transcript.get_message`
    TranscriptGetMessage => "transcript.get_message", TranscriptGetMessageParams, TranscriptGetMessageResult, A::Observer, I::ReadOnly;
    // ---- execution ----
    /// `execution.list`
    ExecutionList => "execution.list", ExecutionListParams, ExecutionListResult, A::Observer, I::ReadOnly;
    /// `execution.get`
    ExecutionGet => "execution.get", ExecutionGetParams, ExecutionGetResult, A::Observer, I::ReadOnly;
    /// `execution.timeline`: unified, filterable chronological timeline.
    ExecutionTimeline => "execution.timeline", ExecutionTimelineParams, ExecutionTimelineResult, A::Observer, I::ReadOnly;
    // ---- provider / tool inspection ----
    /// `provider_invocation.list`
    ProviderInvocationList => "provider_invocation.list", ProviderInvocationListParams, ProviderInvocationListResult, A::Observer, I::ReadOnly;
    /// `provider_invocation.get`: with the retry-attempt chain.
    ProviderInvocationGet => "provider_invocation.get", ProviderInvocationGetParams, ProviderInvocationGetResult, A::Observer, I::ReadOnly;
    /// `tool_invocation.list`
    ToolInvocationList => "tool_invocation.list", ToolInvocationListParams, ToolInvocationListResult, A::Observer, I::ReadOnly;
    /// `tool_invocation.get`
    ToolInvocationGet => "tool_invocation.get", ToolInvocationGetParams, ToolInvocationGetResult, A::Observer, I::ReadOnly;
    // ---- trace ----
    /// `trace.get`
    TraceGet => "trace.get", TraceGetParams, TraceGetResult, A::Observer, I::ReadOnly;
    /// `span.get`
    SpanGet => "span.get", SpanGetParams, SpanGetResult, A::Observer, I::ReadOnly;
    // ---- checkpoint ----
    /// `checkpoint.list`
    CheckpointList => "checkpoint.list", CheckpointListParams, CheckpointListResult, A::Observer, I::ReadOnly;
    /// `checkpoint.get`
    CheckpointGet => "checkpoint.get", CheckpointGetParams, CheckpointResult, A::Observer, I::ReadOnly;
    /// `checkpoint.create`: explicit, user-requested checkpoint.
    CheckpointCreate => "checkpoint.create", CheckpointCreateParams, CheckpointResult, A::Editor, I::Keyed;
    // ---- replay (PRD 04 section 11) ----
    /// `replay.create`: create a replay manifest; executes nothing.
    ReplayCreate => "replay.create", ReplayCreateParams, ReplayManifestResult, A::Editor, I::Keyed;
    /// `replay.get`
    ReplayGet => "replay.get", ReplayGetParams, ReplayManifestResult, A::Observer, I::ReadOnly;
    /// `replay.timeline`: original and replayed executions side by side.
    ReplayTimeline => "replay.timeline", ReplayTimelineParams, ReplayTimelineResult, A::Observer, I::ReadOnly;
    /// `replay.start`: run a created replay.
    ReplayStart => "replay.start", ReplayStartParams, ReplayManifestResult, A::Editor, I::Keyed;
    /// `replay.cancel`
    ReplayCancel => "replay.cancel", ReplayCancelParams, ReplayManifestResult, A::Editor, I::Natural;
    /// `replay.compare`: structural comparison with the original.
    ReplayCompare => "replay.compare", ReplayCompareParams, ReplayCompareResult, A::Observer, I::ReadOnly;
    // ---- artifact payload reads and data governance (PRD 04 section 14) ----
    /// `artifact.read`: bounded range read, authorized separately from the session.
    ArtifactRead => "artifact.read", ArtifactReadParams, ArtifactReadResult, A::Observer, I::ReadOnly;
    /// `retention.get`: retention rules and capture policy of a scope.
    RetentionGet => "retention.get", RetentionGetParams, RetentionResult, A::Authenticated, I::ReadOnly;
    /// `retention.set`
    RetentionSet => "retention.set", RetentionSetParams, RetentionResult, A::Owner, I::Natural;
    /// `redaction.request`: explicit, audited redaction or deletion.
    RedactionRequest => "redaction.request", RedactionRequestParams, RedactionRequestResult, A::Owner, I::Natural;
    // ---- memory (WP12): agentic memory entries, history and change feed ----
    /// `memory.list`: entries of the context's scopes (no bodies).
    MemoryList => "memory.list", MemoryListParams, MemoryListResult, A::Observer, I::ReadOnly;
    /// `memory.get`: one entry with its body and claim checks, optionally at a past revision.
    MemoryGet => "memory.get", MemoryGetParams, MemoryResult, A::Observer, I::ReadOnly;
    /// `memory.save`: create an entry (actor `user`); `already_exists` with near-duplicates.
    MemorySave => "memory.save", MemorySaveParams, MemorySaveResult, A::Editor, I::Keyed;
    /// `memory.update`: patch an entry (`expected_revision` precondition).
    MemoryUpdate => "memory.update", MemoryUpdateParams, MemoryResult, A::Editor, I::Natural;
    /// `memory.delete`: tombstone an entry (reversible).
    MemoryDelete => "memory.delete", MemoryDeleteParams, MemoryResult, A::Editor, I::Natural;
    /// `memory.restore`: a new revision copying an older one (also un-deletes).
    MemoryRestore => "memory.restore", MemoryRestoreParams, MemoryResult, A::Editor, I::Natural;
    /// `memory.revisions`: history of an entry with provenance.
    MemoryRevisions => "memory.revisions", MemoryRevisionsParams, MemoryRevisionsResult, A::Observer, I::ReadOnly;
    /// `memory.link`: add or remove an explicit edge.
    MemoryLink => "memory.link", MemoryLinkParams, MemoryResult, A::Editor, I::Natural;
    /// `memory.changes`: the durable change feed after a cursor (`cursor_expired` / `cursor_invalid` carry `resync_from`).
    MemoryChanges => "memory.changes", MemoryChangesParams, MemoryChangesResult, A::Observer, I::ReadOnly;
    /// `memory.export`: one scope in the Claude Code file layout.
    MemoryExport => "memory.export", MemoryExportParams, MemoryExportResult, A::Observer, I::ReadOnly;
    /// `memory.import`: files of the Claude Code layout into the context's scopes.
    MemoryImport => "memory.import", MemoryImportParams, MemoryImportResult, A::Editor, I::Keyed;
}

/// The capability (and equally named principal grant) a method needs beyond its
/// [`AccessRequirement`], if any.
///
/// | Capability | Methods |
/// |---|---|
/// | `transcript.read` | `transcript.*`, `execution.list`, `execution.get` |
/// | `debug.inspect` | `execution.timeline`, `provider_invocation.*`, `tool_invocation.*`, `checkpoint.*`, `replay.get`, `replay.timeline`, `replay.compare` |
/// | `trace.read` | `trace.get`, `span.get` |
/// | `replay.create` | `replay.create` |
/// | `replay.run` | `replay.start`, `replay.cancel` |
/// | `artifact.read` | `artifact.read` |
/// | `diagnostics.export` | `diagnostics.export` |
///
/// A server answers a call whose capability the client did not negotiate with
/// `-32009 unsupported_capability`, and a call from a principal lacking the
/// grant with `-32002 authorization`.
const fn required_capability(method: Method) -> Option<&'static str> {
    use crate::capabilities::names;
    match method {
        Method::TranscriptGet
        | Method::TranscriptGetMessage
        | Method::ExecutionList
        | Method::ExecutionGet => Some(names::TRANSCRIPT_READ),
        Method::ExecutionTimeline
        | Method::ProviderInvocationList
        | Method::ProviderInvocationGet
        | Method::ToolInvocationList
        | Method::ToolInvocationGet
        | Method::CheckpointList
        | Method::CheckpointGet
        | Method::CheckpointCreate
        | Method::ReplayGet
        | Method::ReplayTimeline
        | Method::ReplayCompare => Some(names::DEBUG_INSPECT),
        Method::TraceGet | Method::SpanGet => Some(names::TRACE_READ),
        Method::ReplayCreate => Some(names::REPLAY_CREATE),
        Method::ReplayStart | Method::ReplayCancel => Some(names::REPLAY_RUN),
        Method::ArtifactRead => Some(names::ARTIFACT_READ),
        Method::DiagnosticsExport => Some(names::DIAGNOSTICS_EXPORT),
        _ => None,
    }
}

impl Method {
    /// The capability (and equally named principal grant) the method needs in
    /// addition to its access requirement; see [`MethodSpec::capability`].
    #[must_use]
    pub const fn required_capability(self) -> Option<&'static str> {
        required_capability(self)
    }

    /// The namespace: the part of the name before the first dot.
    #[must_use]
    pub fn namespace(self) -> &'static str {
        let name = self.as_str();
        name.split_once('.').map_or(name, |(ns, _)| ns)
    }

    /// Methods of one namespace.
    pub fn in_namespace(namespace: &str) -> impl Iterator<Item = Method> + '_ {
        Self::ALL
            .iter()
            .copied()
            .filter(move |m| m.namespace() == namespace)
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Method {
    type Err = RpcError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .iter()
            .copied()
            .find(|m| m.as_str() == s)
            .ok_or_else(|| RpcError::method_not_found(s))
    }
}

impl Request {
    /// Builds the JSON-RPC request envelope for this typed request.
    ///
    /// # Errors
    ///
    /// Serialization of these plain data types does not fail in practice.
    pub fn into_jsonrpc(
        self,
        id: impl Into<RequestId>,
        meta: RequestMeta,
    ) -> Result<jsonrpc::Request, serde_json::Error> {
        let params = self.to_params()?;
        Ok(jsonrpc::Request::new(id, self.method().as_str(), Some(params)).with_meta(meta))
    }

    /// Parses a JSON-RPC request envelope.
    ///
    /// # Errors
    ///
    /// See [`Request::parse`].
    pub fn from_jsonrpc(request: &jsonrpc::Request) -> Result<Self, RpcError> {
        Self::parse(&request.method, request.params.clone())
    }
}

impl Response {
    /// Builds the JSON-RPC success response for `id`.
    ///
    /// # Errors
    ///
    /// Serialization of these plain data types does not fail in practice.
    pub fn into_jsonrpc(
        self,
        id: impl Into<RequestId>,
    ) -> Result<jsonrpc::Response, serde_json::Error> {
        Ok(jsonrpc::Response::success(id, self.to_value()?))
    }
}
