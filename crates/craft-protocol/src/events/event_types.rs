//! Event type name constants (PRD §8.3).
//!
//! Event types are plain dotted strings, not a closed Rust enum: new types are
//! additive and consumers MUST tolerate (skip) types they do not know.
//!
//! ```
//! use craft_protocol::events::event_types;
//!
//! assert_eq!(event_types::TURN_STARTED, "turn.started");
//! assert!(event_types::is_known("item.delta"));
//! assert_eq!(event_types::category("tool.execution.output"), Some("tool"));
//! ```

macro_rules! event_types {
    ($( $(#[$m:meta])* $name:ident = $value:literal ),+ $(,)?) => {
        $( $(#[$m])* pub const $name: &str = $value; )+

        /// Every event type of this protocol revision, in catalog order.
        pub const ALL: &[&str] = &[ $( $name ),+ ];
    };
}

event_types! {
    // --- session ---
    /// A session was created.
    SESSION_CREATED = "session.created",
    /// Session metadata or configuration changed.
    SESSION_UPDATED = "session.updated",
    /// A session was archived.
    SESSION_ARCHIVED = "session.archived",
    /// A session was deleted (tombstone event).
    SESSION_DELETED = "session.deleted",
    /// A session was forked; emitted on the new session and the source.
    SESSION_FORKED = "session.forked",
    /// Session status changed.
    SESSION_STATUS_CHANGED = "session.status.changed",
    /// Execution mode changed.
    SESSION_EXECUTION_MODE_CHANGED = "session.execution_mode.changed",
    /// A client attached.
    SESSION_ATTACHED = "session.attached",
    /// A client detached.
    SESSION_DETACHED = "session.detached",
    // --- turn ---
    /// A turn was created.
    TURN_CREATED = "turn.created",
    /// A turn was queued.
    TURN_QUEUED = "turn.queued",
    /// A turn started executing.
    TURN_STARTED = "turn.started",
    /// A turn completed.
    TURN_COMPLETED = "turn.completed",
    /// A turn failed.
    TURN_FAILED = "turn.failed",
    /// A turn was interrupted.
    TURN_INTERRUPTED = "turn.interrupted",
    /// A turn was cancelled.
    TURN_CANCELLED = "turn.cancelled",
    // --- item ---
    /// An item was created.
    ITEM_CREATED = "item.created",
    /// An item started being produced.
    ITEM_STARTED = "item.started",
    /// An item's non-streaming content changed.
    ITEM_UPDATED = "item.updated",
    /// An item is final; carries the authoritative full item.
    ITEM_COMPLETED = "item.completed",
    /// An item failed.
    ITEM_FAILED = "item.failed",
    /// An item was cancelled.
    ITEM_CANCELLED = "item.cancelled",
    /// Partial (streaming) content of an in-progress item.
    ITEM_DELTA = "item.delta",
    // --- runtime ---
    /// A runtime record was created.
    RUNTIME_CREATED = "runtime.created",
    /// A runtime started.
    RUNTIME_STARTED = "runtime.started",
    /// A runtime heartbeat (high frequency; requires `runtime.inspect`).
    RUNTIME_HEARTBEAT = "runtime.heartbeat",
    /// A runtime stopped heartbeating.
    RUNTIME_STALLED = "runtime.stalled",
    /// Runtime recovery began.
    RUNTIME_RECOVERING = "runtime.recovering",
    /// A runtime was replaced by a new generation.
    RUNTIME_RESTARTED = "runtime.restarted",
    /// A runtime terminated normally.
    RUNTIME_TERMINATED = "runtime.terminated",
    /// A runtime failed.
    RUNTIME_FAILED = "runtime.failed",
    // --- tool ---
    /// A tool execution started.
    TOOL_EXECUTION_STARTED = "tool.execution.started",
    /// Incremental tool output.
    TOOL_EXECUTION_OUTPUT = "tool.execution.output",
    /// A tool execution completed.
    TOOL_EXECUTION_COMPLETED = "tool.execution.completed",
    /// A tool execution failed.
    TOOL_EXECUTION_FAILED = "tool.execution.failed",
    // --- permission ---
    /// A permission request was created.
    PERMISSION_REQUESTED = "permission.requested",
    /// A permission request was approved.
    PERMISSION_APPROVED = "permission.approved",
    /// A permission request was rejected.
    PERMISSION_REJECTED = "permission.rejected",
    /// A permission request expired (never implies approval).
    PERMISSION_EXPIRED = "permission.expired",
    // --- agent ---
    /// A child agent session was spawned.
    AGENT_SPAWNED = "agent.spawned",
    /// A task was delegated to an agent.
    AGENT_DELEGATED = "agent.delegated",
    /// An agent started working.
    AGENT_STARTED = "agent.started",
    /// An agent reported progress.
    AGENT_PROGRESS = "agent.progress",
    /// An agent completed.
    AGENT_COMPLETED = "agent.completed",
    /// An agent failed.
    AGENT_FAILED = "agent.failed",
    // --- process ---
    /// A managed process started.
    PROCESS_STARTED = "process.started",
    /// Incremental process output.
    PROCESS_OUTPUT = "process.output",
    /// A process exited.
    PROCESS_EXITED = "process.exited",
    /// A process was terminated.
    PROCESS_TERMINATED = "process.terminated",
    /// A process failed.
    PROCESS_FAILED = "process.failed",
}

/// Whether `event_type` is defined by this protocol revision.
#[must_use]
pub fn is_known(event_type: &str) -> bool {
    ALL.contains(&event_type)
}

/// The category (first dotted segment), for example `item` for `item.delta`.
/// Returns `None` for malformed types.
#[must_use]
pub fn category(event_type: &str) -> Option<&str> {
    let (first, rest) = event_type.split_once('.')?;
    (!first.is_empty() && !rest.is_empty()).then_some(first)
}

/// Whether the type denotes partial content that a later `item.completed`
/// supersedes.
#[must_use]
pub fn is_partial_content(event_type: &str) -> bool {
    matches!(
        event_type,
        ITEM_DELTA | TOOL_EXECUTION_OUTPUT | PROCESS_OUTPUT
    )
}

/// Whether the type represents a terminal outcome of its subject (turn, item,
/// process, agent, runtime).
#[must_use]
pub fn is_terminal(event_type: &str) -> bool {
    matches!(
        event_type,
        TURN_COMPLETED
            | TURN_FAILED
            | TURN_INTERRUPTED
            | TURN_CANCELLED
            | ITEM_COMPLETED
            | ITEM_FAILED
            | ITEM_CANCELLED
            | RUNTIME_TERMINATED
            | RUNTIME_FAILED
            | TOOL_EXECUTION_COMPLETED
            | TOOL_EXECUTION_FAILED
            | PROCESS_EXITED
            | PROCESS_TERMINATED
            | PROCESS_FAILED
            | AGENT_COMPLETED
            | AGENT_FAILED
    )
}
