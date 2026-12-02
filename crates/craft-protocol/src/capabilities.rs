//! Capability negotiation (PRD §10.6, §19.3).
//!
//! A [`Capability`] is an open-ended, validated, lowercase dotted string such as
//! `session.attach` or `rich_diff`. Clients declare the capabilities they
//! support in `client.hello`; the server answers with the *negotiated*
//! intersection and its own [`ServerCapabilities`]. The server MUST NOT send
//! rich content or interaction requests that the negotiated set does not cover.
//!
//! Unknown (but well-formed) capability strings are preserved and ignored, so
//! new capabilities never break old peers. Malformed strings are rejected.
//!
//! ```
//! use craft_protocol::capabilities::{names, CapabilitySet};
//!
//! let client =
//!     CapabilitySet::try_from_names([names::SESSION_ATTACH, names::STREAMING, "x.future"]).unwrap();
//! let server =
//!     CapabilitySet::try_from_names([names::SESSION_ATTACH, names::STREAMING, names::RICH_DIFF])
//!         .unwrap();
//! let negotiated = client.intersection(&server);
//! assert!(negotiated.contains(names::STREAMING));
//! assert!(!negotiated.contains(names::RICH_DIFF));
//! ```

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::dto::ItemKind;
use crate::error::{ErrorData, ErrorKind};
use crate::events::{EventEnvelope, event_types};
use crate::jsonrpc::RpcError;
use crate::methods::Method;
use crate::version::VersionRange;

/// Well-known capability names.
pub mod names {
    /// Client can attach to sessions (`session.attach`).
    pub const SESSION_ATTACH: &str = "session.attach";
    /// Client can subscribe to session event streams (`session.subscribe`).
    pub const SESSION_SUBSCRIBE: &str = "session.subscribe";
    /// Client can create sessions.
    pub const SESSION_CREATE: &str = "session.create";
    /// Client can approve or reject permission requests.
    pub const PERMISSION_APPROVE: &str = "permission.approve";
    /// Client can send user messages (text input).
    pub const MESSAGE_INPUT: &str = "message.input";
    /// Client can surface notifications (push or in-app).
    pub const NOTIFICATIONS: &str = "notifications";
    /// Client renders incremental output (`item.delta`, `process.output`, ...).
    pub const STREAMING: &str = "streaming";
    /// Client renders structured, rich diffs.
    pub const RICH_DIFF: &str = "rich_diff";
    /// Client renders images.
    pub const IMAGES: &str = "images";
    /// Client renders terminal output (ANSI) for commands and processes.
    pub const TERMINAL: &str = "terminal";
    /// Client accepts audio input.
    pub const AUDIO_INPUT: &str = "audio_input";
    /// Client can upload files.
    pub const FILE_UPLOAD: &str = "file_upload";
    /// Client integrates with an editor (open file at line, apply edits).
    pub const EDITOR_INTEGRATION: &str = "editor_integration";
    /// Client answers server-initiated `permission.request` calls interactively.
    pub const INTERACTIVE_APPROVAL: &str = "interactive_approval";
    /// Client wants runtime-level telemetry events such as heartbeats.
    pub const RUNTIME_INSPECT: &str = "runtime.inspect";
    /// Client renders Markdown in messages.
    pub const MARKDOWN: &str = "markdown";
    /// Client reads the durable transcript (`transcript.*`, `execution.list`,
    /// `execution.get`, `message.*` events). Also a server-side grant.
    pub const TRANSCRIPT_READ: &str = "transcript.read";
    /// Client inspects debugging data: timelines, provider and tool
    /// invocations, checkpoints, replay results and fine-grained
    /// debugging events (`provider.request.*`, `worker.*`, ...).
    pub const DEBUG_INSPECT: &str = "debug.inspect";
    /// Client may create replays (`replay.create`).
    pub const REPLAY_CREATE: &str = "replay.create";
    /// Client may start and cancel replays (`replay.start`, `replay.cancel`).
    pub const REPLAY_RUN: &str = "replay.run";
    /// Client may read artifact content (`artifact.read`).
    pub const ARTIFACT_READ: &str = "artifact.read";
    /// Client may export sanitized diagnostic bundles (`diagnostics.export`).
    pub const DIAGNOSTICS_EXPORT: &str = "diagnostics.export";
    /// Client may inspect traces and spans (`trace.get`, `span.get`).
    pub const TRACE_READ: &str = "trace.read";

    /// Every well-known capability name.
    pub const ALL: &[&str] = &[
        SESSION_ATTACH,
        SESSION_SUBSCRIBE,
        SESSION_CREATE,
        PERMISSION_APPROVE,
        MESSAGE_INPUT,
        NOTIFICATIONS,
        STREAMING,
        RICH_DIFF,
        IMAGES,
        TERMINAL,
        AUDIO_INPUT,
        FILE_UPLOAD,
        EDITOR_INTEGRATION,
        INTERACTIVE_APPROVAL,
        RUNTIME_INSPECT,
        MARKDOWN,
        TRANSCRIPT_READ,
        DEBUG_INSPECT,
        REPLAY_CREATE,
        REPLAY_RUN,
        ARTIFACT_READ,
        DIAGNOSTICS_EXPORT,
        TRACE_READ,
    ];
}

/// Principal-level grants that are **not** negotiated capabilities.
///
/// A capability says "this client and server speak this feature"; a grant says
/// "this principal may use it". The seven debugging capabilities double as
/// grants of the same name. Raw payload access is stricter and has its own
/// grant: access to a session never implies it (PRD 04 section 14.3).
pub mod grants {
    /// Needed in addition to `artifact.read` to read artifacts whose
    /// [`ArtifactSensitivity`](crate::dto::ArtifactSensitivity) is `diagnostic`
    /// or `raw`, and to export raw payloads with `diagnostics.export`. Denial is
    /// reported as `raw_payload_access_denied` (`-32029`).
    pub const RAW_PAYLOAD_READ: &str = "raw_payload.read";
}

/// Maximum length of a capability string.
pub const MAX_CAPABILITY_LEN: usize = 64;

/// Error for a malformed capability string.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "invalid capability `{0}`: expected 1..=64 chars of [a-z0-9_.-], starting with a letter or digit, with no empty dotted segments"
)]
pub struct InvalidCapability(pub String);

/// A validated capability string.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Capability(String);

impl Capability {
    /// Validates and wraps a capability string.
    ///
    /// # Errors
    ///
    /// [`InvalidCapability`] if the string is empty, longer than
    /// [`MAX_CAPABILITY_LEN`], contains characters outside `[a-z0-9_.-]`,
    /// does not start with a letter or digit, or has empty dotted segments.
    pub fn new(value: impl Into<String>) -> Result<Self, InvalidCapability> {
        let value = value.into();
        let ok = !value.is_empty()
            && value.len() <= MAX_CAPABILITY_LEN
            && value.chars().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-')
            })
            && value
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            && value.split('.').all(|seg| !seg.is_empty());
        if ok {
            Ok(Self(value))
        } else {
            Err(InvalidCapability(value))
        }
    }

    /// The capability string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for Capability {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Capability {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::new(raw).map_err(serde::de::Error::custom)
    }
}

/// A set of capabilities, serialized as a sorted JSON array of strings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapabilitySet(BTreeSet<Capability>);

impl CapabilitySet {
    /// Empty set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a set from capability strings, validating each.
    ///
    /// # Errors
    ///
    /// [`InvalidCapability`] for the first malformed string.
    pub fn try_from_names<I, S>(names: I) -> Result<Self, InvalidCapability>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        names
            .into_iter()
            .map(Capability::new)
            .collect::<Result<BTreeSet<_>, _>>()
            .map(Self)
    }

    /// Inserts a validated capability.
    pub fn insert(&mut self, capability: Capability) -> bool {
        self.0.insert(capability)
    }

    /// Whether the set contains `name`.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.0.iter().any(|c| c.as_str() == name)
    }

    /// Number of capabilities.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the set is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Iterates in sorted order.
    pub fn iter(&self) -> impl Iterator<Item = &Capability> {
        self.0.iter()
    }

    /// Capabilities present in both sets (the *negotiated* set).
    #[must_use]
    pub fn intersection(&self, other: &Self) -> Self {
        Self(self.0.intersection(&other.0).cloned().collect())
    }

    /// Whether a client or server with this set may use `method`: true unless
    /// the method needs a capability (see [`Method::required_capability`]) that
    /// is missing.
    #[must_use]
    pub fn allows_method(&self, method: Method) -> bool {
        method
            .required_capability()
            .is_none_or(|capability| self.contains(capability))
    }

    /// Wire names of the registry methods this set allows, in registry order.
    /// Servers can use it to fill [`ServerCapabilities::methods`] from their
    /// feature set.
    #[must_use]
    pub fn available_methods(&self) -> Vec<&'static str> {
        Method::ALL
            .iter()
            .copied()
            .filter(|method| self.allows_method(*method))
            .map(Method::as_str)
            .collect()
    }

    /// Capabilities in `required` that this set lacks.
    #[must_use]
    pub fn missing(&self, required: &Self) -> Vec<Capability> {
        required.0.difference(&self.0).cloned().collect()
    }

    /// How a client with this capability set should present an item of `kind`.
    #[must_use]
    pub fn item_renderability(&self, kind: &ItemKind) -> Renderability {
        if matches!(kind, ItemKind::Other(_)) {
            return Renderability::RawFallback;
        }
        match item_kind_requirement(kind) {
            None => Renderability::Native,
            Some(cap) if self.contains(cap) => Renderability::Native,
            Some(_) => Renderability::RawFallback,
        }
    }

    /// Whether the server should deliver events of `event_type` to a client
    /// with this capability set.
    #[must_use]
    pub fn accepts_event_type(&self, event_type: &str) -> bool {
        event_type_requirement(event_type).is_none_or(|cap| self.contains(cap))
    }

    /// Event types from the catalog that a client with this set cannot use.
    /// Suitable for the `exclude_types` subscription filter.
    #[must_use]
    pub fn excluded_event_types(&self) -> Vec<&'static str> {
        event_types::ALL
            .iter()
            .copied()
            .filter(|t| !self.accepts_event_type(t))
            .collect()
    }

    /// Filters `events` down to those this client can use.
    ///
    /// Dropping events creates sequence holes, so servers MUST report coverage
    /// through [`crate::events::EventBatch::through_sequence`] and clients MUST
    /// use [`crate::events::GapDetector::observe_coverage`] for filtered
    /// subscriptions.
    pub fn filter_events<'a>(
        &'a self,
        events: &'a [EventEnvelope],
    ) -> impl Iterator<Item = &'a EventEnvelope> {
        events
            .iter()
            .filter(|e| self.accepts_event_type(&e.event_type))
    }
}

impl FromIterator<Capability> for CapabilitySet {
    fn from_iter<T: IntoIterator<Item = Capability>>(iter: T) -> Self {
        Self(iter.into_iter().collect())
    }
}

impl Serialize for CapabilitySet {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter())
    }
}

impl<'de> Deserialize<'de> for CapabilitySet {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::<Capability>::deserialize(deserializer).map(|v| Self(v.into_iter().collect()))
    }
}

/// Checks that the negotiated capability set covers `method`.
///
/// This is the *feature* check. It says nothing about whether the principal is
/// *allowed* to use the feature: that is a separate grant of the same name,
/// enforced by the server (`-32002 authorization`; `-32029
/// raw_payload_access_denied` for raw payloads).
///
/// # Errors
///
/// `-32009 unsupported_capability` with `details` `{capability, missing,
/// method}` when the capability was not negotiated.
pub fn require_capability(method: Method, negotiated: &CapabilitySet) -> Result<(), RpcError> {
    match method.required_capability() {
        Some(capability) if !negotiated.contains(capability) => Err(RpcError::from_kind(
            ErrorKind::UnsupportedCapability,
            format!("`{method}` needs the `{capability}` capability, which was not negotiated"),
        )
        .with_error_data(
            &ErrorData::new(ErrorKind::UnsupportedCapability).with_details(serde_json::json!({
                "capability": capability,
                "missing": [capability],
                "method": method.as_str(),
            })),
        )),
        _ => Ok(()),
    }
}

/// How a client should present something given its capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renderability {
    /// The client can render the typed payload natively.
    Native,
    /// The client lacks a needed capability: show the item's `raw` serialized
    /// representation instead.
    RawFallback,
}

/// The capability a client needs to render `kind` natively, if any.
///
/// [`ItemKind::Other`] has no requirement but is never renderable natively;
/// see [`CapabilitySet::item_renderability`].
#[must_use]
pub fn item_kind_requirement(kind: &ItemKind) -> Option<&'static str> {
    match kind {
        ItemKind::FileChange => Some(names::RICH_DIFF),
        ItemKind::ImageInput => Some(names::IMAGES),
        ItemKind::CommandExecution => Some(names::TERMINAL),
        _ => None,
    }
}

/// The capability a client needs to receive events of `event_type`, if any.
///
/// Durable state events need none. That includes the background-work events
/// (`process.backgrounded`, `monitor.*`): `monitor.output` is a durable,
/// rate-limited batch delivered to the session, not a live stream chunk, so
/// unlike `process.output` it does not require `streaming`.
#[must_use]
pub fn event_type_requirement(event_type: &str) -> Option<&'static str> {
    match event_type {
        event_types::ITEM_DELTA
        | event_types::TOOL_EXECUTION_OUTPUT
        | event_types::PROCESS_OUTPUT => Some(names::STREAMING),
        event_types::RUNTIME_HEARTBEAT => Some(names::RUNTIME_INSPECT),
        event_types::MESSAGE_CREATED
        | event_types::MESSAGE_UPDATED
        | event_types::MESSAGE_FINALIZED
        | event_types::MESSAGE_REDACTED => Some(names::TRANSCRIPT_READ),
        event_types::PROVIDER_REQUEST_PREPARED
        | event_types::PROVIDER_REQUEST_SENT
        | event_types::PROVIDER_FIRST_TOKEN
        | event_types::PROVIDER_RETRY_SCHEDULED
        | event_types::PERMISSION_EVALUATED
        | event_types::WORKER_ASSIGNED
        | event_types::WORKER_LEASE_ACQUIRED
        | event_types::WORKER_LEASE_RENEWED
        | event_types::WORKER_LEASE_EXPIRED
        | event_types::WORKER_LOST
        | event_types::WORKER_RECOVERED
        | event_types::CHECKPOINT_CREATED
        | event_types::CHECKPOINT_RESTORED
        | event_types::REPLAY_CREATED
        | event_types::REPLAY_STARTED
        | event_types::REPLAY_COMPLETED
        | event_types::REPLAY_FAILED
        | event_types::REPLAY_DIVERGED => Some(names::DEBUG_INSPECT),
        _ => None,
    }
}

/// Transport a server offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    /// HTTP request/response.
    Http,
    /// WebSocket (bidirectional, streaming).
    Websocket,
    /// Server-Sent Events (server to client streaming).
    Sse,
    /// Local unix domain socket.
    UnixSocket,
    /// Windows named pipe.
    NamedPipe,
    /// A transport this client does not know about.
    #[serde(other)]
    Unknown,
}

/// Server-advertised limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerLimits {
    /// Maximum `limit` accepted by list methods.
    pub max_page_size: u32,
    /// Maximum events per `event.notify` batch or `event.replay` page.
    pub max_event_batch: u32,
    /// Maximum size in bytes of one inbound frame.
    pub max_frame_bytes: u64,
}

impl Default for ServerLimits {
    fn default() -> Self {
        Self {
            max_page_size: crate::pagination::MAX_PAGE_LIMIT,
            max_event_batch: 500,
            max_frame_bytes: 4 * 1024 * 1024,
        }
    }
}

/// A deprecated feature and its removal schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deprecation {
    /// Method name, field path, capability or event type that is deprecated.
    pub feature: String,
    /// What to use instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement: Option<String>,
    /// Earliest protocol version in which the feature may be removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removal_protocol_version: Option<crate::version::ProtocolVersion>,
    /// Free-form explanation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl ServerCapabilities {
    /// Whether the server offers `method`: it is enumerated in `methods` (an
    /// empty list means "not enumerated": every registry method the features
    /// allow) and the server advertises the capability the method needs.
    #[must_use]
    pub fn offers_method(&self, method: Method) -> bool {
        let enumerated =
            self.methods.is_empty() || self.methods.iter().any(|m| m == method.as_str());
        enumerated && self.features.allows_method(method)
    }

    /// Whether the server offers the debugging surface at all
    /// (`debug.inspect`).
    #[must_use]
    pub fn offers_debugging(&self) -> bool {
        self.features.contains(names::DEBUG_INSPECT)
    }
}

/// Capabilities and limits advertised by the server (`system.capabilities`,
/// and embedded in the `client.hello` result).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerCapabilities {
    /// Protocol versions the server supports.
    pub protocol: VersionRange,
    /// Server software version (informational).
    pub server_version: String,
    /// Feature flags the server offers.
    pub features: CapabilitySet,
    /// Method names the server implements (a subset of the registry may be
    /// unavailable on a given server).
    #[serde(default)]
    pub methods: Vec<String>,
    /// Event types the server may emit.
    #[serde(default)]
    pub event_types: Vec<String>,
    /// Transports offered.
    #[serde(default)]
    pub transports: Vec<Transport>,
    /// Limits.
    pub limits: ServerLimits,
    /// Deprecated features still available.
    #[serde(default)]
    pub deprecations: Vec<Deprecation>,
}
