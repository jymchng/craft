//! The event catalog: [`EventType`], [`EventCategory`] and [`EventPayload`],
//! all generated from a single table so they cannot drift apart.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::kind::UnknownEventType;
use super::payloads::*;
use super::upcast::UpcasterRegistry;
use crate::errors::ValidationError;

/// The schema version produced by this build for every event type.
///
/// See `docs/architecture/event-model.md` for the versioning rules.
pub const CURRENT_SCHEMA_VERSION: u32 = 1;

/// Coarse grouping of event types (PRD §8.3 headings).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventCategory {
    /// `session.*`
    Session,
    /// `turn.*`
    Turn,
    /// `item.*`
    Item,
    /// `runtime.*`
    Runtime,
    /// `tool.*`
    Tool,
    /// `permission.*`
    Permission,
    /// `agent.*`
    Agent,
    /// `process.*`
    Process,
    /// `execution.*` (PRD 04)
    Execution,
    /// `message.*` (PRD 04)
    Message,
    /// `provider.*` (PRD 04)
    Provider,
    /// `worker.*` (PRD 04)
    Worker,
    /// `checkpoint.*` (PRD 04)
    Checkpoint,
    /// `replay.*` (PRD 04)
    Replay,
    /// `files.*`: workspace files restored by a rewind (ADR 0021).
    Files,
    /// `snapshot.*`: file snapshot retention (ADR 0021).
    Snapshot,
    /// `memory.*`: agentic memory writes and recalls (WP12).
    Memory,
}

/// How an event type is persisted and delivered (PRD 04 §4.3).
///
/// This is the explicit boundary between *durable event publication*,
/// *ephemeral streaming updates* and *best-effort operational telemetry*.
/// A runtime component must never assume an event is durable merely because
/// it was broadcast; conversely it must not write high-frequency chunks as
/// individual durable events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventDurability {
    /// Persisted in the session event log, sequenced, replayable, never
    /// dropped. A runtime action is complete only after the event commits.
    Durable,
    /// Per-chunk stream updates (`item.delta`, `tool.execution.output`,
    /// `process.output`, `agent.progress`). Delivered **live only** through the
    /// ephemeral sink (`stream.notify` on the wire, ADR 0015); never appended
    /// to the event log and never assigned a session sequence: the event
    /// store rejects them. The durable truth is the item snapshot and the
    /// finalizing durable event, from which consumers must be able to
    /// reconstruct state alone. Historical logs written before ADR 0015 may
    /// still contain rows of these types; they stay readable.
    EphemeralStream,
    /// Best-effort operational telemetry (`runtime.heartbeat`). Never written
    /// to the event log: the event store rejects it. Durable liveness lives
    /// on the worker/runtime rows and in `worker.lease.*` events.
    TelemetryOnly,
}

impl EventDurability {
    /// Whether stored history may contain events of this class: everything
    /// but [`TelemetryOnly`](Self::TelemetryOnly). Historical logs may hold
    /// [`EphemeralStream`](Self::EphemeralStream) rows and they stay readable,
    /// but new appends accept [`Durable`](Self::Durable) types only (the event
    /// store contract in `craft-application`).
    #[must_use]
    pub const fn is_persistable(self) -> bool {
        !matches!(self, Self::TelemetryOnly)
    }
}

macro_rules! define_events {
    ( $( $variant:ident => ($name:literal, $payload:ty, $cat:ident) ),+ $(,)? ) => {
        /// Every event type the platform defines (PRD §8.3).
        ///
        /// The string form is the dotted wire name, e.g. `turn.started`.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum EventType {
            $(
                #[doc = concat!("`", $name, "`")]
                $variant,
            )+
        }

        impl EventType {
            /// Every event type, in catalog order.
            pub const ALL: &'static [EventType] = &[$(EventType::$variant),+];

            /// The dotted wire name.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(EventType::$variant => $name,)+
                }
            }

            /// Category of the event.
            #[must_use]
            pub const fn category(self) -> EventCategory {
                match self {
                    $(EventType::$variant => EventCategory::$cat,)+
                }
            }

            /// Schema version this build produces for the type.
            #[must_use]
            pub const fn current_schema_version(self) -> u32 {
                CURRENT_SCHEMA_VERSION
            }
        }

        impl fmt::Display for EventType {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for EventType {
            type Err = UnknownEventType;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                match s {
                    $($name => Ok(EventType::$variant),)+
                    other => Err(UnknownEventType(other.to_owned())),
                }
            }
        }

        impl Serialize for EventType {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for EventType {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let s = <std::borrow::Cow<'de, str> as Deserialize>::deserialize(deserializer)?;
                s.parse().map_err(serde::de::Error::custom)
            }
        }

        /// Typed event payload.
        ///
        /// [`EventPayload::Unknown`] is the forward-compatibility escape hatch:
        /// it holds the raw JSON of an event whose type or schema version this
        /// build does not understand. Consumers must pass such events through
        /// (persist, replay, forward) without interpreting them.
        #[derive(Debug, Clone, PartialEq)]
        pub enum EventPayload {
            $(
                #[doc = concat!("Payload of `", $name, "`.")]
                $variant($payload),
            )+
            /// Raw payload of an unknown event type or future schema version.
            Unknown(serde_json::Value),
        }

        impl EventPayload {
            /// The event type of a typed payload; `None` for [`EventPayload::Unknown`].
            #[must_use]
            pub const fn event_type(&self) -> Option<EventType> {
                match self {
                    $(EventPayload::$variant(_) => Some(EventType::$variant),)+
                    EventPayload::Unknown(_) => None,
                }
            }

            /// Serialize the payload body to JSON.
            pub fn to_value(&self) -> Result<serde_json::Value, serde_json::Error> {
                match self {
                    $(EventPayload::$variant(p) => serde_json::to_value(p),)+
                    EventPayload::Unknown(v) => Ok(v.clone()),
                }
            }

            /// Decode a payload body for `event_type` using the build's
            /// [`UpcasterRegistry::builtin`].
            ///
            /// Returns the typed payload when the type is known and
            /// `schema_version` is within `1..=current` (older versions are
            /// upcast first); otherwise the raw JSON as
            /// [`EventPayload::Unknown`]. A *known type at a supported
            /// version* whose body does not parse is an error (the record is
            /// corrupt or violates the schema), not silently downgraded.
            pub fn decode_typed(
                event_type: EventType,
                schema_version: u32,
                value: serde_json::Value,
            ) -> Result<EventPayload, ValidationError> {
                Self::decode_with(&UpcasterRegistry::builtin(), event_type, schema_version, value)
            }

            /// Like [`decode_typed`](Self::decode_typed) with an explicit
            /// upcaster registry.
            pub fn decode_with(
                registry: &UpcasterRegistry,
                event_type: EventType,
                schema_version: u32,
                value: serde_json::Value,
            ) -> Result<EventPayload, ValidationError> {
                if schema_version == 0 {
                    return Err(ValidationError::new("schema_version", "must be >= 1"));
                }
                let current = event_type.current_schema_version();
                if schema_version > current {
                    return Ok(EventPayload::Unknown(value));
                }
                let value = if schema_version < current {
                    registry
                        .upcast(event_type, schema_version, current, value)
                        .map_err(|e| ValidationError::new("payload", e.to_string()))?
                } else {
                    value
                };
                match event_type {
                    $(
                        EventType::$variant => serde_json::from_value::<$payload>(value)
                            .map(EventPayload::$variant)
                            .map_err(|e| ValidationError::new(
                                "payload",
                                format!("{}: {e}", $name),
                            )),
                    )+
                }
            }
        }
    };
}

define_events! {
    // Session events
    SessionCreated => ("session.created", SessionCreatedPayload, Session),
    SessionUpdated => ("session.updated", SessionUpdatedPayload, Session),
    SessionArchived => ("session.archived", SessionArchivedPayload, Session),
    SessionDeleted => ("session.deleted", SessionDeletedPayload, Session),
    SessionForked => ("session.forked", SessionForkedPayload, Session),
    SessionStatusChanged => ("session.status.changed", SessionStatusChangedPayload, Session),
    SessionExecutionModeChanged => (
        "session.execution_mode.changed", SessionExecutionModeChangedPayload, Session
    ),
    SessionAttached => ("session.attached", SessionAttachedPayload, Session),
    SessionDetached => ("session.detached", SessionDetachedPayload, Session),
    // Turn events
    TurnCreated => ("turn.created", TurnCreatedPayload, Turn),
    TurnQueued => ("turn.queued", EmptyPayload, Turn),
    TurnStarted => ("turn.started", EmptyPayload, Turn),
    TurnCompleted => ("turn.completed", TurnCompletedPayload, Turn),
    TurnFailed => ("turn.failed", ErrorPayload, Turn),
    TurnInterrupted => ("turn.interrupted", ReasonPayload, Turn),
    TurnCancelled => ("turn.cancelled", ReasonPayload, Turn),
    // Item events
    ItemCreated => ("item.created", ItemCreatedPayload, Item),
    ItemStarted => ("item.started", ItemRefPayload, Item),
    ItemUpdated => ("item.updated", ItemUpdatedPayload, Item),
    ItemCompleted => ("item.completed", ItemCompletedPayload, Item),
    ItemFailed => ("item.failed", ItemFailedPayload, Item),
    ItemCancelled => ("item.cancelled", ItemCancelledPayload, Item),
    ItemDelta => ("item.delta", ItemDeltaPayload, Item),
    // Runtime events
    RuntimeCreated => ("runtime.created", RuntimeCreatedPayload, Runtime),
    RuntimeStarted => ("runtime.started", RuntimeStartedPayload, Runtime),
    RuntimeHeartbeat => ("runtime.heartbeat", RuntimeHeartbeatPayload, Runtime),
    RuntimeStalled => ("runtime.stalled", RuntimeStalledPayload, Runtime),
    RuntimeRecovering => ("runtime.recovering", RuntimeRecoveringPayload, Runtime),
    RuntimeRestarted => ("runtime.restarted", RuntimeRestartedPayload, Runtime),
    RuntimeTerminated => ("runtime.terminated", ReasonPayload, Runtime),
    RuntimeFailed => ("runtime.failed", ErrorPayload, Runtime),
    // Tool events
    ToolExecutionStarted => ("tool.execution.started", ToolExecutionStartedPayload, Tool),
    ToolExecutionOutput => ("tool.execution.output", ToolExecutionOutputPayload, Tool),
    ToolExecutionCompleted => ("tool.execution.completed", ToolExecutionCompletedPayload, Tool),
    ToolExecutionFailed => ("tool.execution.failed", ToolExecutionFailedPayload, Tool),
    // Permission events
    PermissionRequested => ("permission.requested", PermissionRequestedPayload, Permission),
    PermissionApproved => ("permission.approved", PermissionResolvedPayload, Permission),
    PermissionRejected => ("permission.rejected", PermissionResolvedPayload, Permission),
    PermissionExpired => ("permission.expired", PermissionExpiredPayload, Permission),
    // Agent events
    AgentSpawned => ("agent.spawned", AgentSpawnedPayload, Agent),
    AgentDelegated => ("agent.delegated", AgentDelegatedPayload, Agent),
    AgentStarted => ("agent.started", AgentStartedPayload, Agent),
    AgentProgress => ("agent.progress", AgentProgressPayload, Agent),
    AgentCompleted => ("agent.completed", AgentCompletedPayload, Agent),
    AgentFailed => ("agent.failed", AgentFailedPayload, Agent),
    // Process events
    ProcessStarted => ("process.started", ProcessStartedPayload, Process),
    ProcessOutput => ("process.output", ProcessOutputPayload, Process),
    ProcessExited => ("process.exited", ProcessExitedPayload, Process),
    ProcessTerminated => ("process.terminated", ProcessTerminatedPayload, Process),
    ProcessFailed => ("process.failed", ProcessFailedPayload, Process),
    // ---- PRD 04 additions (see event-model.md section 2.1) ----
    // Execution events
    ExecutionCreated => ("execution.created", ExecutionCreatedPayload, Execution),
    ExecutionStarted => ("execution.started", ExecutionRefPayload, Execution),
    ExecutionCompleted => ("execution.completed", ExecutionRefPayload, Execution),
    ExecutionFailed => ("execution.failed", ExecutionFailedPayload, Execution),
    ExecutionInterrupted => ("execution.interrupted", ExecutionInterruptedPayload, Execution),
    ExecutionRetried => ("execution.retried", ExecutionRetriedPayload, Execution),
    ExecutionRecovered => ("execution.recovered", ExecutionRecoveredPayload, Execution),
    ExecutionBranched => ("execution.branched", ExecutionBranchedPayload, Execution),
    // Message (transcript projection) events
    MessageCreated => ("message.created", MessageCreatedPayload, Message),
    MessageUpdated => ("message.updated", MessageUpdatedPayload, Message),
    MessageFinalized => ("message.finalized", MessageFinalizedPayload, Message),
    MessageRedacted => ("message.redacted", MessageRedactedPayload, Message),
    // Provider events
    ProviderInvocationStarted => (
        "provider.invocation.started", ProviderInvocationStartedPayload, Provider
    ),
    ProviderInvocationCompleted => (
        "provider.invocation.completed", ProviderInvocationCompletedPayload, Provider
    ),
    ProviderInvocationFailed => (
        "provider.invocation.failed", ProviderInvocationFailedPayload, Provider
    ),
    ProviderInvocationCancelled => (
        "provider.invocation.cancelled", ProviderInvocationCancelledPayload, Provider
    ),
    ProviderRequestPrepared => (
        "provider.request.prepared", ProviderRequestPreparedPayload, Provider
    ),
    ProviderRequestSent => ("provider.request.sent", ProviderRequestSentPayload, Provider),
    ProviderFirstToken => ("provider.first_token", ProviderFirstTokenPayload, Provider),
    ProviderRetryScheduled => (
        "provider.retry.scheduled", ProviderRetryScheduledPayload, Provider
    ),
    // Tool / permission additions
    ToolExecutionCancelled => (
        "tool.execution.cancelled", ToolExecutionCancelledPayload, Tool
    ),
    PermissionEvaluated => ("permission.evaluated", PermissionEvaluatedPayload, Permission),
    // Worker events
    WorkerAssigned => ("worker.assigned", WorkerAssignedPayload, Worker),
    WorkerLeaseAcquired => ("worker.lease.acquired", WorkerLeasePayload, Worker),
    WorkerLeaseRenewed => ("worker.lease.renewed", WorkerLeasePayload, Worker),
    WorkerLeaseExpired => ("worker.lease.expired", WorkerLeasePayload, Worker),
    WorkerLost => ("worker.lost", WorkerLostPayload, Worker),
    WorkerRecovered => ("worker.recovered", WorkerRecoveredPayload, Worker),
    // Checkpoint events
    CheckpointCreated => ("checkpoint.created", CheckpointCreatedPayload, Checkpoint),
    CheckpointRestored => ("checkpoint.restored", CheckpointRestoredPayload, Checkpoint),
    // Replay events
    ReplayCreated => ("replay.created", ReplayCreatedPayload, Replay),
    ReplayStarted => ("replay.started", ReplayStartedPayload, Replay),
    ReplayCompleted => ("replay.completed", ReplayCompletedPayload, Replay),
    ReplayFailed => ("replay.failed", ReplayFailedPayload, Replay),
    ReplayDiverged => ("replay.diverged", ReplayDivergedPayload, Replay),
    // craft additions (after PRD 01 / PRD 04)
    SessionPermissionModeChanged => (
        "session.permission_mode.changed", SessionPermissionModeChangedPayload, Session
    ),
    // Checkpoints and rewind (ADR 0021)
    SessionRewound => ("session.rewound", SessionRewoundPayload, Session),
    FilesRestored => ("files.restored", FilesRestoredPayload, Files),
    SnapshotPruned => ("snapshot.pruned", SnapshotPrunedPayload, Snapshot),
    // ---- background work (WP5, see background-work.md) ----
    ProcessBackgrounded => ("process.backgrounded", ProcessBackgroundedPayload, Process),
    MonitorStarted => ("monitor.started", MonitorStartedPayload, Process),
    MonitorOutput => ("monitor.output", MonitorOutputPayload, Process),
    MonitorEnded => ("monitor.ended", MonitorEndedPayload, Process),
    // Agent and session messaging (WP11, docs/architecture/messaging.md)
    MessageSent => ("message.sent", MessageSentPayload, Message),
    MessageDelivered => ("message.delivered", MessageDeliveredPayload, Message),
    MessageIdleWatchSubscribed => (
        "message.idle_watch.subscribed", IdleWatchSubscribedPayload, Message
    ),
    MessageIdleWatchFired => ("message.idle_watch.fired", IdleWatchFiredPayload, Message),
    // Agentic memory (WP12, docs/architecture/memory.md)
    MemorySaved => ("memory.saved", MemoryChangedPayload, Memory),
    MemoryUpdated => ("memory.updated", MemoryChangedPayload, Memory),
    MemoryDeleted => ("memory.deleted", MemoryChangedPayload, Memory),
    MemoryRestored => ("memory.restored", MemoryChangedPayload, Memory),
    MemoryLinked => ("memory.linked", MemoryLinkedPayload, Memory),
    MemoryRecalled => ("memory.recalled", MemoryRecalledPayload, Memory),
    MemoryClaimFailed => ("memory.claim_failed", MemoryClaimFailedPayload, Memory),
}

impl EventType {
    /// Persistence/delivery class of the type (PRD 04 §4.3).
    #[must_use]
    pub const fn durability(self) -> EventDurability {
        match self {
            Self::ItemDelta
            | Self::ToolExecutionOutput
            | Self::ProcessOutput
            | Self::AgentProgress => EventDurability::EphemeralStream,
            Self::RuntimeHeartbeat => EventDurability::TelemetryOnly,
            _ => EventDurability::Durable,
        }
    }

    /// Whether events of this type are high-volume and eligible for
    /// compaction after the entity they describe is finalized.
    #[must_use]
    pub const fn is_compactable(self) -> bool {
        matches!(
            self,
            Self::ItemDelta
                | Self::ToolExecutionOutput
                | Self::ProcessOutput
                | Self::RuntimeHeartbeat
                | Self::AgentProgress
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Every event name listed in PRD §8.3. If this list and the catalog
    /// disagree, the PRD and the implementation have drifted.
    const PRD_EVENT_NAMES: &[&str] = &[
        "session.created",
        "session.updated",
        "session.archived",
        "session.deleted",
        "session.forked",
        "session.status.changed",
        "session.execution_mode.changed",
        "session.attached",
        "session.detached",
        "turn.created",
        "turn.queued",
        "turn.started",
        "turn.completed",
        "turn.failed",
        "turn.interrupted",
        "turn.cancelled",
        "item.created",
        "item.started",
        "item.updated",
        "item.completed",
        "item.failed",
        "item.cancelled",
        "item.delta",
        "runtime.created",
        "runtime.started",
        "runtime.heartbeat",
        "runtime.stalled",
        "runtime.recovering",
        "runtime.restarted",
        "runtime.terminated",
        "runtime.failed",
        "tool.execution.started",
        "tool.execution.output",
        "tool.execution.completed",
        "tool.execution.failed",
        "permission.requested",
        "permission.approved",
        "permission.rejected",
        "permission.expired",
        "agent.spawned",
        "agent.delegated",
        "agent.started",
        "agent.progress",
        "agent.completed",
        "agent.failed",
        "process.started",
        "process.output",
        "process.exited",
        "process.terminated",
        "process.failed",
    ];

    /// The PRD 04 §4.1 additions (dotted wire names). Exactly these, in this
    /// order, follow the original 50 in the catalog.
    const PRD04_EVENT_NAMES: &[&str] = &[
        "execution.created",
        "execution.started",
        "execution.completed",
        "execution.failed",
        "execution.interrupted",
        "execution.retried",
        "execution.recovered",
        "execution.branched",
        "message.created",
        "message.updated",
        "message.finalized",
        "message.redacted",
        "provider.invocation.started",
        "provider.invocation.completed",
        "provider.invocation.failed",
        "provider.invocation.cancelled",
        "provider.request.prepared",
        "provider.request.sent",
        "provider.first_token",
        "provider.retry.scheduled",
        "tool.execution.cancelled",
        "permission.evaluated",
        "worker.assigned",
        "worker.lease.acquired",
        "worker.lease.renewed",
        "worker.lease.expired",
        "worker.lost",
        "worker.recovered",
        "checkpoint.created",
        "checkpoint.restored",
        "replay.created",
        "replay.started",
        "replay.completed",
        "replay.failed",
        "replay.diverged",
    ];

    /// Event types craft added after the PRD catalogs (documented in
    /// `docs/architecture/event-model.md` and `docs/api/events.md`).
    const CRAFT_EVENT_NAMES: &[&str] = &["session.permission_mode.changed"];
    /// The checkpoint-and-rewind additions (ADR 0021), after the PRD 04 set.
    const REWIND_EVENT_NAMES: &[&str] = &["session.rewound", "files.restored", "snapshot.pruned"];
    /// Background-work additions (WP5), after the rewind set.
    const BACKGROUND_EVENT_NAMES: &[&str] = &[
        "process.backgrounded",
        "monitor.started",
        "monitor.output",
        "monitor.ended",
    ];

    /// The messaging additions (WP11), after the rewind set.
    const MESSAGING_EVENT_NAMES: &[&str] = &[
        "message.sent",
        "message.delivered",
        "message.idle_watch.subscribed",
        "message.idle_watch.fired",
    ];

    /// The agentic-memory additions (WP12), after the rewind set.
    const MEMORY_EVENT_NAMES: &[&str] = &[
        "memory.saved",
        "memory.updated",
        "memory.deleted",
        "memory.restored",
        "memory.linked",
        "memory.recalled",
        "memory.claim_failed",
    ];

    #[test]
    fn catalog_matches_prd_exactly() {
        let catalog: Vec<&str> = EventType::ALL.iter().map(|t| t.as_str()).collect();
        let expected: Vec<&str> = PRD_EVENT_NAMES
            .iter()
            .chain(PRD04_EVENT_NAMES)
            .chain(CRAFT_EVENT_NAMES)
            .chain(REWIND_EVENT_NAMES)
            .chain(BACKGROUND_EVENT_NAMES)
            .chain(MESSAGING_EVENT_NAMES)
            .chain(MEMORY_EVENT_NAMES)
            .copied()
            .collect();
        assert_eq!(catalog, expected);
        assert_eq!(PRD_EVENT_NAMES.len(), 50);
        assert_eq!(PRD04_EVENT_NAMES.len(), 35);
        assert_eq!(
            EventType::ALL.len(),
            85 + CRAFT_EVENT_NAMES.len()
                + REWIND_EVENT_NAMES.len()
                + BACKGROUND_EVENT_NAMES.len()
                + MESSAGING_EVENT_NAMES.len()
                + MEMORY_EVENT_NAMES.len()
        );
    }

    #[test]
    fn durability_classification() {
        use EventDurability::*;
        for t in [
            EventType::ItemDelta,
            EventType::ToolExecutionOutput,
            EventType::ProcessOutput,
            EventType::AgentProgress,
        ] {
            assert_eq!(t.durability(), EphemeralStream, "{t}");
            assert!(t.is_compactable());
        }
        assert_eq!(EventType::RuntimeHeartbeat.durability(), TelemetryOnly);
        assert!(!TelemetryOnly.is_persistable());
        assert!(EphemeralStream.is_persistable());
        // Everything else is durable; in particular every state transition.
        let non_durable = [
            EventType::ItemDelta,
            EventType::ToolExecutionOutput,
            EventType::ProcessOutput,
            EventType::AgentProgress,
            EventType::RuntimeHeartbeat,
        ];
        for t in EventType::ALL.iter().filter(|t| !non_durable.contains(t)) {
            assert_eq!(t.durability(), Durable, "{t}");
        }
        // Compactable types are exactly the non-durable ones.
        for t in EventType::ALL {
            assert_eq!(t.is_compactable(), t.durability() != Durable, "{t}");
        }
    }

    #[test]
    fn decoding_without_upcasters_at_current_version_is_plain() {
        let reg = UpcasterRegistry::new();
        let p = EventPayload::decode_with(
            &reg,
            EventType::TurnQueued,
            CURRENT_SCHEMA_VERSION,
            serde_json::json!({}),
        )
        .unwrap();
        assert_eq!(p.event_type(), Some(EventType::TurnQueued));
    }

    #[test]
    fn names_are_unique_and_well_formed() {
        let names: HashSet<_> = EventType::ALL.iter().map(|t| t.as_str()).collect();
        assert_eq!(names.len(), EventType::ALL.len());
        for t in EventType::ALL {
            assert!(
                t.as_str().split('.').all(|seg| !seg.is_empty()
                    && seg.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')),
                "{t}"
            );
            // Monitors are background processes: `monitor.*` is in the
            // process category (WP5).
            if t.as_str().starts_with("monitor.") {
                assert_eq!(t.category(), EventCategory::Process, "{t}");
                continue;
            }
            assert!(t.as_str().starts_with(match t.category() {
                EventCategory::Session => "session.",
                EventCategory::Turn => "turn.",
                EventCategory::Item => "item.",
                EventCategory::Runtime => "runtime.",
                EventCategory::Tool => "tool.",
                EventCategory::Permission => "permission.",
                EventCategory::Agent => "agent.",
                EventCategory::Process => "process.",
                EventCategory::Execution => "execution.",
                EventCategory::Message => "message.",
                EventCategory::Provider => "provider.",
                EventCategory::Worker => "worker.",
                EventCategory::Checkpoint => "checkpoint.",
                EventCategory::Replay => "replay.",
                EventCategory::Files => "files.",
                EventCategory::Snapshot => "snapshot.",
                EventCategory::Memory => "memory.",
            }));
        }
    }

    #[test]
    fn no_raw_reasoning_event_exists() {
        for t in EventType::ALL {
            assert!(!t.as_str().contains("reasoning"), "{t}");
            assert!(!t.as_str().contains("thought"), "{t}");
        }
    }

    #[test]
    fn parse_unknown_fails() {
        assert!("turn.exploded".parse::<EventType>().is_err());
        assert!("".parse::<EventType>().is_err());
        assert!("TURN.STARTED".parse::<EventType>().is_err());
    }

    #[test]
    fn serde_is_the_dotted_string() {
        let j = serde_json::to_string(&EventType::SessionStatusChanged).unwrap();
        assert_eq!(j, "\"session.status.changed\"");
        let t: EventType = serde_json::from_str(&j).unwrap();
        assert_eq!(t, EventType::SessionStatusChanged);
    }

    #[test]
    fn compactable_types_are_high_volume_ones() {
        assert!(EventType::ItemDelta.is_compactable());
        assert!(!EventType::SessionCreated.is_compactable());
        assert!(!EventType::PermissionRequested.is_compactable());
    }
}
