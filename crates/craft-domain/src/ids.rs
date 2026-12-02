//! Typed UUIDv7 identifiers.
//!
//! Every durable entity has its own identifier type so that a `SessionId` can
//! never be passed where a `TurnId` is expected. The string form is
//! `<prefix>_<hyphenated lowercase uuid>`, e.g.
//! `ses_01926f1c-3b7a-7d2e-8c11-5a4b9e0f7d21`. The prefix is checked on parse,
//! so identifiers of the wrong kind are rejected at the boundary.
//!
//! UUIDv7 values are time-ordered, which keeps B-tree indexes append-friendly
//! and makes identifiers roughly sortable by creation time. Ordering is
//! nevertheless **not** a substitute for event [`Sequence`](crate::Sequence)
//! numbers.
//!
//! Serde representation is always the prefixed string.

use std::fmt;
use std::str::FromStr;

use thiserror::Error;
use uuid::Uuid;

/// Error returned when parsing a prefixed identifier fails.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IdParseError {
    /// The string did not start with the expected prefix and underscore.
    #[error("expected prefix `{expected}_`, got `{input}`")]
    WrongPrefix {
        /// Prefix that was expected.
        expected: &'static str,
        /// Offending input.
        input: String,
    },
    /// The UUID part was malformed or not in canonical hyphenated lowercase form.
    #[error("invalid uuid in identifier `{input}`")]
    InvalidUuid {
        /// Offending input.
        input: String,
    },
}

fn parse_prefixed(prefix: &'static str, s: &str) -> Result<Uuid, IdParseError> {
    let rest = s
        .strip_prefix(prefix)
        .and_then(|r| r.strip_prefix('_'))
        .ok_or_else(|| IdParseError::WrongPrefix {
            expected: prefix,
            input: s.to_owned(),
        })?;
    let uuid = Uuid::parse_str(rest).map_err(|_| IdParseError::InvalidUuid {
        input: s.to_owned(),
    })?;
    // Enforce a single canonical spelling so that parse/format roundtrips are exact.
    if uuid.hyphenated().to_string() != rest {
        return Err(IdParseError::InvalidUuid {
            input: s.to_owned(),
        });
    }
    Ok(uuid)
}

macro_rules! define_id {
    ($(#[$meta:meta])* $name:ident, $prefix:literal) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(Uuid);

        impl $name {
            /// String prefix used in the external representation.
            pub const PREFIX: &'static str = $prefix;

            /// Generate a fresh time-ordered (UUIDv7) identifier.
            #[must_use]
            pub fn new() -> Self {
                Self(Uuid::now_v7())
            }

            /// Wrap an existing UUID.
            #[must_use]
            pub const fn from_uuid(uuid: Uuid) -> Self {
                Self(uuid)
            }

            /// The underlying UUID.
            #[must_use]
            pub const fn as_uuid(&self) -> Uuid {
                self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}_{}", $prefix, self.0.hyphenated())
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", stringify!($name), self)
            }
        }

        impl FromStr for $name {
            type Err = IdParseError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                parse_prefixed($prefix, s).map(Self)
            }
        }

        impl TryFrom<String> for $name {
            type Error = IdParseError;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                value.parse()
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> String {
                id.to_string()
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let s = <std::borrow::Cow<'de, str> as serde::Deserialize>::deserialize(deserializer)?;
                s.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}

define_id!(
    /// Identifies an [`Organization`](crate::entities::Organization).
    OrganizationId,
    "org"
);
define_id!(
    /// Identifies a [`User`](crate::entities::User).
    UserId,
    "usr"
);
define_id!(
    /// Identifies a [`Project`](crate::entities::Project).
    ProjectId,
    "prj"
);
define_id!(
    /// Identifies a [`Workspace`](crate::entities::Workspace).
    WorkspaceId,
    "wks"
);
define_id!(
    /// Identifies a [`Session`](crate::entities::Session) (the durable conversation).
    SessionId,
    "ses"
);
define_id!(
    /// Identifies a [`Turn`](crate::entities::Turn).
    TurnId,
    "trn"
);
define_id!(
    /// Identifies an [`Item`](crate::entities::Item).
    ItemId,
    "itm"
);
define_id!(
    /// Identifies a [`Runtime`](crate::entities::Runtime) (execution machinery for a session).
    RuntimeId,
    "rtm"
);
define_id!(
    /// Identifies a [`Worker`](crate::entities::Worker).
    WorkerId,
    "wrk"
);
define_id!(
    /// Identifies an [`Attachment`](crate::entities::Attachment) (client-to-session association).
    AttachmentId,
    "att"
);
define_id!(
    /// Identifies a [`Client`](crate::entities::Client) installation or instance.
    ClientId,
    "cli"
);
define_id!(
    /// Identifies one transport connection of a client.
    ConnectionId,
    "con"
);
define_id!(
    /// Identifies a persisted [`Event`](crate::events::Event).
    EventId,
    "evt"
);
define_id!(
    /// Identifies an [`ApprovalRequest`](crate::entities::ApprovalRequest).
    ApprovalId,
    "apr"
);
define_id!(
    /// Identifies a [`ToolExecution`](crate::entities::ToolExecution).
    ToolExecutionId,
    "tex"
);
define_id!(
    /// Identifies a managed [`ProcessRecord`](crate::entities::ProcessRecord).
    ProcessId,
    "prc"
);
define_id!(
    /// Identifies a [`Checkpoint`](crate::entities::Checkpoint).
    CheckpointId,
    "ckp"
);
define_id!(
    /// Identifies a [`Snapshot`](crate::entities::Snapshot).
    SnapshotId,
    "snp"
);
define_id!(
    /// Identifies an [`Artifact`](crate::entities::Artifact).
    ArtifactId,
    "art"
);
define_id!(
    /// Identifies an [`AgentDelegation`](crate::entities::AgentDelegation).
    DelegationId,
    "dlg"
);
define_id!(
    /// Identifies an [`AgentExecution`](crate::entities::AgentExecution).
    AgentExecutionId,
    "aex"
);
define_id!(
    /// Identifies an execution backend instance (local, container, remote, ...).
    ExecutorId,
    "exe"
);
define_id!(
    /// Correlates all events caused by one originating request or workflow.
    CorrelationId,
    "cor"
);
define_id!(
    /// Identifies the command or event that directly caused another event.
    CausationId,
    "cau"
);
define_id!(
    /// Identifies a [`PermissionPolicy`](crate::entities::PermissionPolicy).
    PolicyId,
    "pol"
);

define_id!(
    /// Identifies an [`Execution`](crate::entities::Execution): one logical
    /// attempt at doing work within a session (PRD 04 §3.3).
    ExecutionId,
    "exn"
);
define_id!(
    /// Identifies one [`ProviderInvocation`](crate::entities::ProviderInvocation)
    /// **attempt** (a retry gets a new id).
    ProviderInvocationId,
    "pvi"
);
define_id!(
    /// Identifies a [`ReplayManifest`](crate::entities::ReplayManifest).
    ReplayId,
    "rpl"
);
define_id!(
    /// Identifies a [`RedactionRecord`](crate::entities::RedactionRecord).
    RedactionId,
    "rdc"
);
define_id!(
    /// Identifies a [`MemoryEntry`](crate::entities::MemoryEntry): one durable,
    /// revisioned agentic-memory note (WP12, `docs/architecture/memory.md`).
    MemoryId,
    "mem"
);

/// PRD 04 calls a transcript entry a *message*. In this domain a message **is**
/// an [`Item`](crate::entities::Item); there is one concept and one identifier.
/// See ADR 0010.
pub type MessageId = ItemId;

/// PRD 04 calls one execution of a tool a *tool invocation*. In this domain it
/// is a [`ToolExecution`](crate::entities::ToolExecution). See ADR 0010.
pub type ToolInvocationId = ToolExecutionId;

impl From<EventId> for CausationId {
    /// An event caused by another event uses that event's identity as its
    /// causation id.
    fn from(id: EventId) -> Self {
        Self::from_uuid(id.as_uuid())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn display_has_prefix() {
        let id = SessionId::new();
        assert!(id.to_string().starts_with("ses_"));
        assert_eq!(id.to_string().len(), 4 + 36);
    }

    #[test]
    fn wrong_prefix_is_rejected() {
        let id = SessionId::new().to_string();
        assert!(matches!(
            id.parse::<TurnId>(),
            Err(IdParseError::WrongPrefix { .. })
        ));
    }

    #[test]
    fn non_canonical_uuid_is_rejected() {
        let id = SessionId::new();
        let upper = format!(
            "ses_{}",
            id.as_uuid().hyphenated().to_string().to_uppercase()
        );
        // Upper-case spelling would not roundtrip byte-for-byte.
        if upper != id.to_string() {
            assert!(upper.parse::<SessionId>().is_err());
        }
        let simple = format!("ses_{}", id.as_uuid().simple());
        assert!(simple.parse::<SessionId>().is_err());
        assert!("ses_".parse::<SessionId>().is_err());
        assert!("ses".parse::<SessionId>().is_err());
        assert!("".parse::<SessionId>().is_err());
    }

    #[test]
    fn v7_ids_are_time_ordered_by_prefix_bits() {
        let a = EventId::new();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let b = EventId::new();
        assert!(a < b);
    }

    #[test]
    fn debug_includes_type_name() {
        let id = UserId::new();
        assert!(format!("{id:?}").starts_with("UserId(usr_"));
    }

    proptest! {
        #[test]
        fn id_roundtrips(bits in any::<u128>()) {
            let id = SessionId::from_uuid(Uuid::from_u128(bits));
            let s = id.to_string();
            prop_assert_eq!(s.parse::<SessionId>().unwrap(), id);
            let json = serde_json::to_string(&id).unwrap();
            prop_assert_eq!(&json, &format!("\"{s}\""));
            prop_assert_eq!(serde_json::from_str::<SessionId>(&json).unwrap(), id);
        }

        #[test]
        fn ids_of_other_kinds_never_parse(bits in any::<u128>()) {
            let s = TurnId::from_uuid(Uuid::from_u128(bits)).to_string();
            prop_assert!(s.parse::<SessionId>().is_err());
            prop_assert!(s.parse::<ItemId>().is_err());
        }

        #[test]
        fn arbitrary_strings_never_panic(s in ".{0,80}") {
            let _ = s.parse::<RuntimeId>();
            let _ = serde_json::from_str::<RuntimeId>(&serde_json::to_string(&s).unwrap());
        }
    }
}
