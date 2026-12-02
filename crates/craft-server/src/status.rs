//! Implementation status of every protocol method.
//!
//! The single source of truth for what this server implements. It drives:
//!
//! * dispatch: [`Status::NotYet`] methods are answered with the structured
//!   `unsupported_capability` error (`details.not_implemented = true`)
//!   instead of reaching a handler;
//! * `system.capabilities`: only methods that are not `NotYet` are listed;
//! * documentation: `docs/api/implementation-status.md` is generated from
//!   [`status_table_markdown`] and a test fails when the file is stale.

use craft_protocol::methods::Method;

/// How completely a method is implemented.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Fully implemented and tested.
    Implemented,
    /// Works with the documented limitation.
    Partial(&'static str),
    /// Registered in the protocol, answered with `unsupported_capability`
    /// until its backing service exists.
    NotYet(&'static str),
}

impl Status {
    /// Label used in the documentation table.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Implemented => "Implemented",
            Self::Partial(_) => "Partial",
            Self::NotYet(_) => "Not yet",
        }
    }

    /// The note column.
    #[must_use]
    pub const fn note(&self) -> &'static str {
        match self {
            Self::Implemented => "",
            Self::Partial(n) | Self::NotYet(n) => n,
        }
    }
}

const NO_REPLAY: &str = "no replay service yet (runtime wave)";
const NO_TRACE: &str = "no trace store yet";
const NO_CATALOG: &str = "backed by a later crate (provider/tool/skill/workflow catalog)";

/// The status of `method`.
#[must_use]
pub const fn method_status(method: Method) -> Status {
    use Method::*;
    use Status::{Implemented, NotYet, Partial};
    match method {
        // system, auth, client
        SystemHealth | SystemInfo | SystemVersion | SystemCapabilities | AuthAuthenticate
        | AuthTokenCreate | AuthTokenRevoke | ClientHello | ClientBye | ClientList
        | ClientUpdatePresence => Implemented,
        SystemShutdown => Partial("stops accepting and drains; process exit is the daemon's job"),
        // project / workspace
        ProjectCreate | ProjectGet | ProjectList | ProjectUpdate | ProjectDelete
        | WorkspaceCreate | WorkspaceGet | WorkspaceList | WorkspaceDelete => Implemented,
        WorkspaceListFiles | WorkspaceStatus | WorkspaceDiff => Implemented,
        WorkspaceUpdate => NotYet("WorkspaceService has no update operation"),
        WorkspaceSnapshot | WorkspaceRestore => {
            NotYet("workspace snapshots arrive with the runtime wave")
        }
        // session
        SessionCreate
        | SessionGet
        | SessionList
        | SessionUpdate
        | SessionArchive
        | SessionUnarchive
        | SessionDelete
        | SessionFork
        | SessionClone
        | SessionAttach
        | SessionDetach
        | SessionResume
        | SessionInterrupt
        | SessionCancel
        | SessionTerminate
        | SessionSetExecutionMode
        | SessionTree
        | SessionSetModel
        | SessionCompact
        | SessionContext
        | SessionUsage => Implemented,
        SessionSubscribe | SessionUnsubscribe => Partial(
            "bidirectional transports only (WebSocket, unix socket); use GET /sse/... over HTTP",
        ),
        // turn / item
        TurnStart | TurnGet | TurnList | TurnInterrupt | TurnCancel | TurnSteer | ItemGet
        | ItemList => Implemented,
        // permission
        PermissionList | PermissionGet | PermissionApprove | PermissionReject => Implemented,
        PermissionUpdatePolicy => NotYet("no policy store service yet"),
        // runtime
        RuntimeGet | RuntimeList | RuntimeInspect | RuntimeStop => Implemented,
        RuntimeRestart => {
            Partial("stop followed by resume; generation fencing is the runtime wave's job")
        }
        // agent
        AgentList | AgentGet | AgentSpawn | AgentCancel => Implemented,
        AgentInspect => Partial("recent_items and pending_approvals are not filled"),
        AgentDelegate => {
            NotYet("OrchestrationService cannot delegate to an existing child session")
        }
        // process
        ProcessList | ProcessGet => Implemented,
        ProcessLogs => NotYet("no process log store yet"),
        ProcessStart | ProcessStop | ProcessRestart | ProcessSignal => {
            Partial("needs a ProcessControl backend; answers unsupported_capability until attached")
        }
        // catalogs
        ProviderList | ModelList => Implemented,
        ToolList | SkillList | WorkflowList => NotYet(NO_CATALOG),
        // artifacts
        ArtifactGet | ArtifactList | ArtifactRead => {
            NotYet("no artifact service in the application layer yet")
        }
        // events
        EventReplay | EventList | EventAck | EventSnapshot => Implemented,
        // agent hub (feed, attention, preferences): needs the daemon's hub store
        SessionMarkSeen | FeedReplay | HubPreferencesGet | HubPreferencesSet => Implemented,
        FeedSubscribe | FeedUnsubscribe => Partial(
            "bidirectional transports only (WebSocket, unix socket); poll feed.replay over HTTP",
        ),
        // diagnostics
        DiagnosticsRun | DiagnosticsSession => Implemented,
        DiagnosticsExport => NotYet("no export service yet"),
        // debugging
        TranscriptGet
        | TranscriptGetMessage
        | ExecutionList
        | ExecutionGet
        | ProviderInvocationList
        | ProviderInvocationGet
        | ToolInvocationList
        | ToolInvocationGet
        | CheckpointList
        | CheckpointGet => Implemented,
        ExecutionTimeline => NotYet("no timeline projection yet"),
        CheckpointCreate => NotYet("checkpoint creation needs the runtime wave"),
        TraceGet | SpanGet => NotYet(NO_TRACE),
        ReplayCreate | ReplayGet | ReplayTimeline | ReplayStart | ReplayCancel | ReplayCompare => {
            NotYet(NO_REPLAY)
        }
        RetentionGet | RetentionSet | RedactionRequest => {
            NotYet("no retention/redaction service yet")
        }
    }
}

/// Markdown table of every method, in registry order. The checked-in
/// `docs/api/implementation-status.md` embeds exactly this table.
#[must_use]
pub fn status_table_markdown() -> String {
    let mut out =
        String::from("| Method | Status | Idempotency | Access | Notes |\n|---|---|---|---|---|\n");
    for m in Method::ALL {
        let spec = m.spec();
        let st = method_status(*m);
        out.push_str(&format!(
            "| `{}` | {} | `{}` | {}{} | {} |\n",
            m.as_str(),
            st.label(),
            spec.idempotency.as_str(),
            spec.access.as_str(),
            spec.capability
                .map(|c| format!(" + `{c}`"))
                .unwrap_or_default(),
            st.note()
        ));
    }
    out
}

/// Counts of (implemented, partial, not yet).
#[must_use]
pub fn status_counts() -> (usize, usize, usize) {
    let mut c = (0, 0, 0);
    for m in Method::ALL {
        match method_status(*m) {
            Status::Implemented => c.0 += 1,
            Status::Partial(_) => c.1 += 1,
            Status::NotYet(_) => c.2 += 1,
        }
    }
    c
}
