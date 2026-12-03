//! Event type name constants (PRD §8.3 and PRD 04 §4.1).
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
    // --- execution (PRD 04 section 4.1) ---
    /// An execution (logical attempt to perform work) was created.
    EXECUTION_CREATED = "execution.created",
    /// An execution started.
    EXECUTION_STARTED = "execution.started",
    /// An execution completed.
    EXECUTION_COMPLETED = "execution.completed",
    /// An execution failed; it stays inspectable even if a later one succeeds.
    EXECUTION_FAILED = "execution.failed",
    /// An execution was interrupted.
    EXECUTION_INTERRUPTED = "execution.interrupted",
    /// A new execution was created to retry a failed one.
    EXECUTION_RETRIED = "execution.retried",
    /// An execution was recovered after a worker or daemon restart.
    EXECUTION_RECOVERED = "execution.recovered",
    /// A new execution branched from a checkpoint or turn.
    EXECUTION_BRANCHED = "execution.branched",
    // --- message (transcript lifecycle) ---
    /// A transcript entry was created.
    MESSAGE_CREATED = "message.created",
    /// A transcript entry was updated (for example a streaming checkpoint).
    MESSAGE_UPDATED = "message.updated",
    /// A transcript entry reached its final content; authoritative.
    MESSAGE_FINALIZED = "message.finalized",
    /// A transcript entry's content was redacted.
    MESSAGE_REDACTED = "message.redacted",
    // --- provider invocation observability ---
    /// A provider invocation (attempt) started.
    PROVIDER_INVOCATION_STARTED = "provider.invocation.started",
    /// A provider invocation completed.
    PROVIDER_INVOCATION_COMPLETED = "provider.invocation.completed",
    /// A provider invocation failed.
    PROVIDER_INVOCATION_FAILED = "provider.invocation.failed",
    /// A provider invocation was cancelled.
    PROVIDER_INVOCATION_CANCELLED = "provider.invocation.cancelled",
    /// The provider request was prepared (needs `debug.inspect`).
    PROVIDER_REQUEST_PREPARED = "provider.request.prepared",
    /// The provider request was sent (needs `debug.inspect`).
    PROVIDER_REQUEST_SENT = "provider.request.sent",
    /// The first response token arrived (needs `debug.inspect`).
    PROVIDER_FIRST_TOKEN = "provider.first_token",
    /// A retry of a failed provider invocation was scheduled (needs `debug.inspect`).
    PROVIDER_RETRY_SCHEDULED = "provider.retry.scheduled",
    // --- tool (additional) ---
    /// A tool execution was cancelled.
    TOOL_EXECUTION_CANCELLED = "tool.execution.cancelled",
    // --- permission (additional) ---
    /// A permission policy was evaluated for a tool invocation (needs `debug.inspect`).
    PERMISSION_EVALUATED = "permission.evaluated",
    // --- worker ---
    /// An execution was assigned to a worker (needs `debug.inspect`).
    WORKER_ASSIGNED = "worker.assigned",
    /// A worker acquired a lease (needs `debug.inspect`).
    WORKER_LEASE_ACQUIRED = "worker.lease.acquired",
    /// A worker renewed a lease (high frequency; needs `debug.inspect`).
    WORKER_LEASE_RENEWED = "worker.lease.renewed",
    /// A worker lease expired (needs `debug.inspect`).
    WORKER_LEASE_EXPIRED = "worker.lease.expired",
    /// A worker was declared lost (needs `debug.inspect`).
    WORKER_LOST = "worker.lost",
    /// A lost worker's work was recovered (needs `debug.inspect`).
    WORKER_RECOVERED = "worker.recovered",
    // --- checkpoint ---
    /// A checkpoint was created (needs `debug.inspect`).
    CHECKPOINT_CREATED = "checkpoint.created",
    /// A checkpoint was restored (needs `debug.inspect`).
    CHECKPOINT_RESTORED = "checkpoint.restored",
    // --- replay ---
    /// A replay manifest was created (needs `debug.inspect`).
    REPLAY_CREATED = "replay.created",
    /// A replay started (needs `debug.inspect`).
    REPLAY_STARTED = "replay.started",
    /// A replay completed (needs `debug.inspect`).
    REPLAY_COMPLETED = "replay.completed",
    /// A replay failed (needs `debug.inspect`).
    REPLAY_FAILED = "replay.failed",
    /// A replay diverged from the original history (needs `debug.inspect`).
    REPLAY_DIVERGED = "replay.diverged",
    // --- craft additions ---
    /// The session's daemon-enforced permission mode changed.
    SESSION_PERMISSION_MODE_CHANGED = "session.permission_mode.changed",
    // --- checkpoints and rewind (ADR 0021) ---
    /// A session was rewound (code, conversation or both).
    SESSION_REWOUND = "session.rewound",
    /// Workspace files were restored by a rewind.
    FILES_RESTORED = "files.restored",
    /// File snapshots of the oldest turns were pruned by retention.
    SNAPSHOT_PRUNED = "snapshot.pruned",
    // --- background work (WP5) ---
    /// A managed process became background work of its session (started with
    /// `run_in_background` or promoted by `tool.background`).
    PROCESS_BACKGROUNDED = "process.backgrounded",
    /// A monitor started.
    MONITOR_STARTED = "monitor.started",
    /// A monitor delivered a batch of output lines (durable, rate-limited).
    MONITOR_OUTPUT = "monitor.output",
    /// A monitor ended (expired, exited, failed, stopped or lost).
    MONITOR_ENDED = "monitor.ended",
    // --- agent and session messaging (WP11) ---
    /// A message was accepted into a recipient's transcript.
    MESSAGE_SENT = "message.sent",
    /// A message reached the recipient's model.
    MESSAGE_DELIVERED = "message.delivered",
    /// A session asked for one notice when another is next idle.
    MESSAGE_IDLE_WATCH_SUBSCRIBED = "message.idle_watch.subscribed",
    /// An idle watch fired, lapsed or was dropped.
    MESSAGE_IDLE_WATCH_FIRED = "message.idle_watch.fired",
    // --- agentic memory (WP12): metadata only, never a body ---
    /// This session saved a memory.
    MEMORY_SAVED = "memory.saved",
    /// This session updated a memory.
    MEMORY_UPDATED = "memory.updated",
    /// This session deleted (tombstoned) a memory.
    MEMORY_DELETED = "memory.deleted",
    /// This session restored an older revision of a memory.
    MEMORY_RESTORED = "memory.restored",
    /// This session added or removed an explicit memory link.
    MEMORY_LINKED = "memory.linked",
    /// Memory bodies were placed into this session's model request.
    MEMORY_RECALLED = "memory.recalled",
    /// A path or symbol a recalled memory asserts was not found.
    MEMORY_CLAIM_FAILED = "memory.claim_failed",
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
/// process, agent, runtime, execution, message, provider invocation, replay).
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
            | MONITOR_ENDED
            | AGENT_COMPLETED
            | AGENT_FAILED
            | EXECUTION_COMPLETED
            | EXECUTION_FAILED
            | EXECUTION_INTERRUPTED
            | MESSAGE_FINALIZED
            | PROVIDER_INVOCATION_COMPLETED
            | PROVIDER_INVOCATION_FAILED
            | PROVIDER_INVOCATION_CANCELLED
            | TOOL_EXECUTION_CANCELLED
            | REPLAY_COMPLETED
            | REPLAY_FAILED
    )
}
