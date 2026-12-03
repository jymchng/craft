//! Opaque, prefixed identifier types.
//!
//! Every resource exposed by the protocol is identified by an **opaque string**
//! of the form `<prefix>_<body>`, for example `ses_01JABCDEF...`. Clients MUST
//! treat the body as opaque: it may be a ULID, a UUID or anything else that
//! matches the character set below, and the format may change between server
//! versions without a protocol version bump.
//!
//! The prefix identifies the *kind* of resource and is validated on both
//! construction and deserialization, so passing a project id where a session id
//! is expected is rejected at the protocol boundary instead of surfacing as a
//! confusing "not found" later.
//!
//! | Type | Prefix | Resource |
//! |---|---|---|
//! | [`ProjectId`] | `prj_` | project |
//! | [`WorkspaceId`] | `wks_` | workspace |
//! | [`WorkspaceSnapshotId`] | `wsn_` | workspace snapshot |
//! | [`SessionId`] | `ses_` | session |
//! | [`TurnId`] | `trn_` | turn |
//! | [`ItemId`] | `itm_` | item |
//! | [`RuntimeId`] | `rtm_` | runtime |
//! | [`AttachmentId`] | `att_` | client attachment to a session |
//! | [`ClientId`] | `cli_` | registered client |
//! | [`ConnectionId`] | `con_` | transport connection |
//! | [`SubscriptionId`] | `sub_` | event subscription |
//! | [`ProcessId`] | `prc_` | managed process |
//! | [`ApprovalId`] | `apr_` | approval request |
//! | [`EventId`] | `evt_` | event |
//! | [`DelegationId`] | `dlg_` | agent delegation |
//! | [`AgentId`] | `agt_` | agent profile / execution |
//! | [`ArtifactId`] | `art_` | artifact |
//! | [`CheckpointId`] | `chk_` | checkpoint |
//! | [`ToolExecutionId`] | `tex_` | tool execution |
//! | [`UserId`] | `usr_` | user |
//! | [`TokenId`] | `tok_` | API token record (not the secret) |
//! | [`PolicyId`] | `pol_` | permission policy |
//! | [`ExecutorId`] | `exe_` | execution backend instance |
//! | [`WorkerId`] | `wrk_` | worker |
//! | [`ExecutionId`] | `exn_` | execution (a logical attempt to perform work) |
//! | [`MessageId`] | `msg_` | transcript entry |
//! | [`ProviderInvocationId`] | `pvi_` | one request (attempt) to a model provider |
//! | [`ToolInvocationId`] | `tli_` | one invocation of a tool |
//! | [`ReplayId`] | `rpl_` | replay manifest |
//! | [`MemoryId`] | `mem_` | agentic memory entry |
//!
//! [`TraceId`] and [`SpanId`] are unprefixed tokens so that W3C Trace Context /
//! OpenTelemetry identifiers (32 and 16 lowercase hex characters) can be carried
//! verbatim.
//!
//! [`CorrelationId`] and [`IdempotencyKey`] are client- or server-chosen tokens
//! without a prefix.
//!
//! ```
//! use craft_protocol::ids::SessionId;
//!
//! let id: SessionId = "ses_01JABC".parse().unwrap();
//! assert_eq!(id.as_str(), "ses_01JABC");
//! assert!("prj_01JABC".parse::<SessionId>().is_err());
//! ```

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Maximum length of the whole identifier string (prefix included).
pub const MAX_ID_LEN: usize = 128;

/// Error returned when an identifier fails validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdError {
    /// The identifier body (or token) is empty.
    #[error("{kind} must not be empty")]
    Empty {
        /// Human-readable identifier kind, e.g. `session id`.
        kind: &'static str,
    },
    /// The identifier does not start with the expected prefix.
    #[error("{kind} must start with `{prefix}`, got `{value}`")]
    WrongPrefix {
        /// Human-readable identifier kind.
        kind: &'static str,
        /// Expected prefix, including the trailing underscore.
        prefix: &'static str,
        /// The offending value (truncated to 64 chars).
        value: String,
    },
    /// The identifier is longer than [`MAX_ID_LEN`].
    #[error("{kind} is too long ({len} > {max} bytes)")]
    TooLong {
        /// Human-readable identifier kind.
        kind: &'static str,
        /// Actual length in bytes.
        len: usize,
        /// Maximum permitted length in bytes.
        max: usize,
    },
    /// The identifier contains a character outside the permitted set.
    #[error("{kind} contains invalid character {ch:?}")]
    InvalidCharacter {
        /// Human-readable identifier kind.
        kind: &'static str,
        /// The offending character.
        ch: char,
    },
}

fn truncate(value: &str) -> String {
    value.chars().take(64).collect()
}

fn validate_prefixed(kind: &'static str, prefix: &'static str, value: &str) -> Result<(), IdError> {
    if value.len() > MAX_ID_LEN {
        return Err(IdError::TooLong {
            kind,
            len: value.len(),
            max: MAX_ID_LEN,
        });
    }
    let Some(body) = value.strip_prefix(prefix) else {
        return Err(IdError::WrongPrefix {
            kind,
            prefix,
            value: truncate(value),
        });
    };
    if body.is_empty() {
        return Err(IdError::Empty { kind });
    }
    if let Some(ch) = body
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || *c == '_' || *c == '-'))
    {
        return Err(IdError::InvalidCharacter { kind, ch });
    }
    Ok(())
}

fn validate_token(kind: &'static str, value: &str) -> Result<(), IdError> {
    if value.is_empty() {
        return Err(IdError::Empty { kind });
    }
    if value.len() > MAX_ID_LEN {
        return Err(IdError::TooLong {
            kind,
            len: value.len(),
            max: MAX_ID_LEN,
        });
    }
    if let Some(ch) = value.chars().find(|c| !c.is_ascii_graphic()) {
        return Err(IdError::InvalidCharacter { kind, ch });
    }
    Ok(())
}

macro_rules! impl_string_newtype {
    ($name:ident) => {
        impl $name {
            /// Returns the identifier as a string slice.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }

            /// Consumes the identifier and returns the underlying string.
            #[must_use]
            pub fn into_string(self) -> String {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl FromStr for $name {
            type Err = IdError;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::new(s)
            }
        }

        impl TryFrom<String> for $name {
            type Error = IdError;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let raw = String::deserialize(deserializer)?;
                Self::new(raw).map_err(serde::de::Error::custom)
            }
        }
    };
}

macro_rules! define_id {
    ($(#[$meta:meta])* $name:ident, $prefix:literal, $kind:literal) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(String);

        impl $name {
            /// Required prefix of this identifier kind.
            pub const PREFIX: &'static str = $prefix;

            /// Validates and wraps `value`.
            ///
            /// # Errors
            ///
            /// Returns [`IdError`] if the prefix is wrong, the body is empty or too
            /// long, or it contains characters outside `[A-Za-z0-9_-]`.
            pub fn new(value: impl Into<String>) -> Result<Self, IdError> {
                let value = value.into();
                validate_prefixed($kind, $prefix, &value)?;
                Ok(Self(value))
            }

            /// Generates a fresh random identifier (UUIDv7, 32 hex chars).
            #[cfg(feature = "uuid")]
            #[must_use]
            pub fn generate() -> Self {
                Self(format!("{}{}", $prefix, uuid::Uuid::now_v7().simple()))
            }
        }

        impl_string_newtype!($name);
    };
}

macro_rules! define_token {
    ($(#[$meta:meta])* $name:ident, $kind:literal) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(String);

        impl $name {
            /// Validates and wraps `value` (1..=128 printable ASCII characters,
            /// no whitespace).
            ///
            /// # Errors
            ///
            /// Returns [`IdError`] for empty, over-long or non-printable input.
            pub fn new(value: impl Into<String>) -> Result<Self, IdError> {
                let value = value.into();
                validate_token($kind, &value)?;
                Ok(Self(value))
            }

            /// Generates a fresh random token (UUIDv7, 32 hex chars).
            #[cfg(feature = "uuid")]
            #[must_use]
            pub fn generate() -> Self {
                Self(uuid::Uuid::now_v7().simple().to_string())
            }
        }

        impl_string_newtype!($name);
    };
}

define_id!(
    /// Identifier of a project (`prj_...`).
    ProjectId, "prj_", "project id"
);
define_id!(
    /// Identifier of a workspace (`wks_...`).
    WorkspaceId, "wks_", "workspace id"
);
define_id!(
    /// Identifier of a workspace snapshot (`wsn_...`).
    WorkspaceSnapshotId, "wsn_", "workspace snapshot id"
);
define_id!(
    /// Identifier of a session (`ses_...`). Sessions are the primary durable resource.
    SessionId, "ses_", "session id"
);
define_id!(
    /// Identifier of a turn (`trn_...`).
    TurnId, "trn_", "turn id"
);
define_id!(
    /// Identifier of a conversation/execution item (`itm_...`).
    ItemId, "itm_", "item id"
);
define_id!(
    /// Identifier of a runtime (`rtm_...`). Distinct from the session id.
    RuntimeId, "rtm_", "runtime id"
);
define_id!(
    /// Identifier of a client attachment to a session (`att_...`).
    AttachmentId, "att_", "attachment id"
);
define_id!(
    /// Identifier of a registered client (`cli_...`).
    ClientId, "cli_", "client id"
);
define_id!(
    /// Identifier of a transport connection (`con_...`).
    ConnectionId, "con_", "connection id"
);
define_id!(
    /// Identifier of an event subscription (`sub_...`).
    SubscriptionId, "sub_", "subscription id"
);
define_id!(
    /// Identifier of a managed process (`prc_...`).
    ProcessId, "prc_", "process id"
);
define_id!(
    /// Identifier of an approval request (`apr_...`).
    ApprovalId, "apr_", "approval id"
);
define_id!(
    /// Identifier of an event (`evt_...`).
    EventId, "evt_", "event id"
);
define_id!(
    /// Identifier of an agent delegation (`dlg_...`).
    DelegationId, "dlg_", "delegation id"
);
define_id!(
    /// Identifier of an agent profile or agent execution (`agt_...`).
    AgentId, "agt_", "agent id"
);
define_id!(
    /// Identifier of an artifact (`art_...`).
    ArtifactId, "art_", "artifact id"
);
define_id!(
    /// Identifier of a checkpoint (`chk_...`).
    CheckpointId, "chk_", "checkpoint id"
);
define_id!(
    /// Identifier of a tool execution (`tex_...`).
    ToolExecutionId, "tex_", "tool execution id"
);
define_id!(
    /// Identifier of a user (`usr_...`).
    UserId, "usr_", "user id"
);
define_id!(
    /// Identifier of an API token record (`tok_...`); never the secret itself.
    TokenId, "tok_", "token id"
);
define_id!(
    /// Identifier of a permission policy rule (`pol_...`).
    PolicyId, "pol_", "policy id"
);
define_id!(
    /// Identifier of an execution backend instance (`exe_...`).
    ExecutorId, "exe_", "executor id"
);
define_id!(
    /// Identifier of a worker (`wrk_...`).
    WorkerId, "wrk_", "worker id"
);

define_id!(
    /// Identifier of an execution (`exn_...`): a logical attempt to perform work
    /// within a session (initial, continuation, retry, replay or branch).
    ExecutionId, "exn_", "execution id"
);
define_id!(
    /// Identifier of a transcript entry (`msg_...`), stable across streaming
    /// updates, finalization and redaction.
    MessageId, "msg_", "message id"
);
define_id!(
    /// Identifier of one provider invocation attempt (`pvi_...`). Retries are
    /// separate invocations.
    ProviderInvocationId, "pvi_", "provider invocation id"
);
define_id!(
    /// Identifier of one tool invocation (`tli_...`).
    ToolInvocationId, "tli_", "tool invocation id"
);
define_id!(
    /// Identifier of a replay manifest (`rpl_...`).
    ReplayId, "rpl_", "replay id"
);
define_id!(
    /// Identifier of an agentic memory entry (`mem_...`).
    MemoryId, "mem_", "memory id"
);

define_token!(
    /// Correlation identifier that ties a request, its resulting events and its
    /// logs together. Chosen by the client (echoed by the server) or generated by
    /// the server when absent.
    CorrelationId, "correlation id"
);
define_token!(
    /// Distributed trace identifier. Opaque; servers using OpenTelemetry send the
    /// W3C trace id (32 lowercase hex characters).
    TraceId, "trace id"
);
define_token!(
    /// Span identifier within a trace. Opaque; servers using OpenTelemetry send
    /// the W3C span id (16 lowercase hex characters).
    SpanId, "span id"
);
define_token!(
    /// Identifier of whatever caused an event: typically the `event_id` of a
    /// preceding event or the correlation id of the command that triggered it.
    CausationId, "causation id"
);
define_token!(
    /// Client-chosen key that makes a mutating request safe to retry: the server
    /// executes the first request carrying a given key and replays its recorded
    /// outcome for later duplicates (PRD AC-019).
    IdempotencyKey, "idempotency key"
);

#[cfg(all(test, feature = "uuid"))]
mod tests {
    use super::*;

    #[test]
    fn generated_ids_are_valid_and_unique() {
        let a = SessionId::generate();
        let b = SessionId::generate();
        assert_ne!(a, b);
        assert!(SessionId::new(a.as_str()).is_ok());
        assert!(CorrelationId::new(CorrelationId::generate().as_str()).is_ok());
        assert!(IdempotencyKey::new(IdempotencyKey::generate().as_str()).is_ok());
    }
}
