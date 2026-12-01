//! The event catalog: [`EventType`], [`EventCategory`] and [`EventPayload`],
//! all generated from a single table so they cannot drift apart.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::kind::UnknownEventType;
use super::payloads::*;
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

            /// Decode a payload body for `event_type`.
            ///
            /// Returns the typed payload when the type is known and
            /// `schema_version` is within `1..=current`; otherwise the raw
            /// JSON as [`EventPayload::Unknown`]. A *known type at a
            /// supported version* whose body does not parse is an error (the
            /// record is corrupt or violates the schema), not silently
            /// downgraded.
            pub fn decode_typed(
                event_type: EventType,
                schema_version: u32,
                value: serde_json::Value,
            ) -> Result<EventPayload, ValidationError> {
                if schema_version == 0 {
                    return Err(ValidationError::new("schema_version", "must be >= 1"));
                }
                if schema_version > event_type.current_schema_version() {
                    return Ok(EventPayload::Unknown(value));
                }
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
}

impl EventType {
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

    #[test]
    fn catalog_matches_prd_exactly() {
        let catalog: Vec<&str> = EventType::ALL.iter().map(|t| t.as_str()).collect();
        assert_eq!(catalog, PRD_EVENT_NAMES);
        assert_eq!(EventType::ALL.len(), 50);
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
            assert!(t.as_str().starts_with(match t.category() {
                EventCategory::Session => "session.",
                EventCategory::Turn => "turn.",
                EventCategory::Item => "item.",
                EventCategory::Runtime => "runtime.",
                EventCategory::Tool => "tool.",
                EventCategory::Permission => "permission.",
                EventCategory::Agent => "agent.",
                EventCategory::Process => "process.",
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
