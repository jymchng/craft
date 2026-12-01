//! Data-governance DTOs: capture policy, retention, redaction and diagnostic
//! bundles (PRD 04 sections 14 and 17).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{ArtifactRef, default_schema_version};
use crate::ids::{ArtifactId, ProjectId, SessionId};

wire_enum!(
    /// How much content the server captures (PRD 04 section 14.2). Ordered from
    /// least to most; see [`CaptureLevel::rank`].
    CaptureLevel {
        /// Operational metadata, timing, status, counts and correlation ids. No
        /// prompt or response content.
        Minimal => "minimal",
        /// Normalized transcript, tool invocation metadata, structured errors and
        /// provider usage. No raw HTTP payloads.
        Standard => "standard",
        /// Additionally provider request/response payloads, detailed tool inputs
        /// and outputs and fuller execution context. Stricter access and
        /// retention.
        Diagnostic => "diagnostic",
    }
);

impl CaptureLevel {
    /// Ordering rank: `Minimal` < `Standard` < `Diagnostic`. `Unknown` ranks as
    /// the most sensitive level (fail closed).
    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Self::Minimal => 0,
            Self::Standard => 1,
            Self::Diagnostic | Self::Unknown => 2,
        }
    }

    /// Whether data captured at `self` includes content that needs the elevated
    /// `raw_payload.read` grant to export or read.
    #[must_use]
    pub const fn is_elevated(self) -> bool {
        self.rank() >= Self::Diagnostic.rank()
    }
}

wire_enum!(
    /// Scope at which a policy applies. Narrower scopes override wider ones.
    GovernanceScope {
        /// Server-wide default.
        Global => "global",
        /// One project.
        Project => "project",
        /// One session.
        Session => "session",
    }
);

fn default_policy_scope() -> GovernanceScope {
    GovernanceScope::Global
}

/// The capture policy in force for a scope; explicit and visible to clients
/// (PRD 04 section 14.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturePolicy {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Capture level.
    pub level: CaptureLevel,
    /// Retain raw provider request/response bodies (only meaningful at
    /// `diagnostic`; subject to the `raw_provider_payloads` retention rule).
    #[serde(default)]
    pub raw_provider_payloads: bool,
    /// Retain the raw provider stream representation in addition to the
    /// reconstructed logical response.
    #[serde(default)]
    pub raw_provider_streams: bool,
    /// Retain tool inputs and outputs inline or as artifacts (at `standard` only
    /// metadata and bounded summaries are kept).
    #[serde(default)]
    pub tool_io: bool,
    /// Additional field names (case-insensitive) to redact before anything is
    /// stored, exported or sent to external telemetry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redact_fields: Vec<String>,
    /// Scope this policy was defined at.
    #[serde(default = "default_policy_scope")]
    pub source_scope: GovernanceScope,
}

impl CapturePolicy {
    /// The default policy: `standard`, no raw payloads.
    #[must_use]
    pub fn standard() -> Self {
        Self {
            schema_version: default_schema_version(),
            level: CaptureLevel::Standard,
            raw_provider_payloads: false,
            raw_provider_streams: false,
            tool_io: false,
            redact_fields: Vec::new(),
            source_scope: GovernanceScope::Global,
        }
    }
}

wire_enum!(
    /// How long data of one category is kept.
    RetentionMode {
        /// Never expires through retention (explicit deletion still applies).
        KeepForever => "keep_forever",
        /// Expires `days` after creation.
        ExpireAfterDays => "expire_after_days",
        /// Not retained beyond immediate use.
        DoNotRetain => "do_not_retain",
    }
);

/// Retention rule of one data category.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionRule {
    /// Mode.
    pub mode: RetentionMode,
    /// Days to keep; required (and `> 0`) for `expire_after_days`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days: Option<u32>,
}

impl RetentionRule {
    /// Keep for `days` days.
    #[must_use]
    pub const fn days(days: u32) -> Self {
        Self {
            mode: RetentionMode::ExpireAfterDays,
            days: Some(days),
        }
    }

    /// Keep forever.
    #[must_use]
    pub const fn forever() -> Self {
        Self {
            mode: RetentionMode::KeepForever,
            days: None,
        }
    }

    /// Whether the rule is internally consistent (`days` present and positive
    /// exactly for `expire_after_days`; known mode).
    #[must_use]
    pub fn is_valid(&self) -> bool {
        match self.mode {
            RetentionMode::ExpireAfterDays => self.days.is_some_and(|d| d > 0),
            RetentionMode::KeepForever | RetentionMode::DoNotRetain => self.days.is_none(),
            RetentionMode::Unknown => false,
        }
    }
}

/// Retention rules per data category (PRD 04 section 14.4). Used as a patch in
/// `retention.set`: an absent category is unchanged (inherited when never set).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionPolicy {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Transcript entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<RetentionRule>,
    /// Durable events. Compaction surfaces as `cursor_expired` to stale cursors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<RetentionRule>,
    /// Logs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logs: Option<RetentionRule>,
    /// Traces and spans.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traces: Option<RetentionRule>,
    /// Metrics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<RetentionRule>,
    /// Raw provider payloads (normally much shorter than the rest).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_provider_payloads: Option<RetentionRule>,
    /// Tool outputs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_outputs: Option<RetentionRule>,
    /// Checkpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoints: Option<RetentionRule>,
    /// Replay artifacts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_artifacts: Option<RetentionRule>,
    /// Days an artifact with no remaining reference is kept before cleanup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orphan_artifact_grace_days: Option<u32>,
}

impl RetentionPolicy {
    /// The rules that are set, with their category names.
    #[must_use]
    pub fn rules(&self) -> Vec<(&'static str, &RetentionRule)> {
        [
            ("transcript", self.transcript.as_ref()),
            ("events", self.events.as_ref()),
            ("logs", self.logs.as_ref()),
            ("traces", self.traces.as_ref()),
            ("metrics", self.metrics.as_ref()),
            ("raw_provider_payloads", self.raw_provider_payloads.as_ref()),
            ("tool_outputs", self.tool_outputs.as_ref()),
            ("checkpoints", self.checkpoints.as_ref()),
            ("replay_artifacts", self.replay_artifacts.as_ref()),
        ]
        .into_iter()
        .filter_map(|(name, rule)| rule.map(|r| (name, r)))
        .collect()
    }

    /// Categories whose rule is internally inconsistent.
    #[must_use]
    pub fn invalid_categories(&self) -> Vec<&'static str> {
        self.rules()
            .into_iter()
            .filter(|(_, rule)| !rule.is_valid())
            .map(|(name, _)| name)
            .collect()
    }
}

wire_enum!(
    /// What a redaction request acts on.
    RedactionTargetKind {
        /// One transcript entry (`msg_...`).
        Message => "message",
        /// The whole transcript of a session (id = session id).
        Transcript => "transcript",
        /// One artifact (`art_...`).
        Artifact => "artifact",
        /// A provider invocation's raw request/response payloads (`pvi_...`).
        RawProviderPayload => "raw_provider_payload",
        /// A tool invocation's inputs and outputs (`tli_...`).
        ToolOutput => "tool_output",
        /// The payload of one durable event (`evt_...`); the event envelope and
        /// its sequence number are kept so history stays gap-free.
        EventPayload => "event_payload",
    }
);

/// One target of a redaction request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactionTarget {
    /// Kind of target.
    pub kind: RedactionTargetKind,
    /// Identifier of the target (prefixed id, or the session id for a whole
    /// transcript).
    pub id: String,
}

wire_enum!(
    /// How redacted data is treated.
    RedactionMode {
        /// Replace content with a redaction marker; structure, ids, timing and
        /// sequence numbers remain.
        Redact => "redact",
        /// Delete the content (artifact bytes) and leave a tombstone.
        Delete => "delete",
        /// Delete by destroying the encryption key of the content (cryptographic
        /// erasure) where the storage backend supports it.
        CryptoErase => "crypto_erase",
    }
);

wire_enum!(
    /// Outcome state of a redaction request.
    RedactionStatus {
        /// Accepted; will be applied asynchronously.
        Pending => "pending",
        /// Applied to every target.
        Completed => "completed",
        /// Applied to some targets only; see `not_applied`.
        Partial => "partial",
        /// Nothing was applied.
        Failed => "failed",
    }
);

/// Why a redaction target was not applied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactionSkip {
    /// The target.
    pub target: RedactionTarget,
    /// Machine-readable reason, for example `not_found`, `already_redacted`,
    /// `unsupported_mode`.
    pub reason: String,
}

/// Result of a redaction request (`redaction.request`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RedactionOutcome {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Session the request applied to.
    pub session_id: SessionId,
    /// Mode that was applied.
    pub mode: RedactionMode,
    /// Status.
    pub status: RedactionStatus,
    /// Number of targets the redaction was applied to.
    #[serde(default)]
    pub applied: u32,
    /// Targets that were not applied, with reasons.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_applied: Vec<RedactionSkip>,
    /// Sequence of the durable event that records the request (`message.redacted`
    /// for transcript entries), for audit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_sequence: Option<u64>,
    /// Honest limits: copies the server cannot reach (backups, earlier
    /// diagnostic exports, external telemetry systems). The server MUST NOT
    /// claim data is inaccessible while such copies may exist.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub caveats: Vec<String>,
    /// Completion time.
    pub processed_at: DateTime<Utc>,
}

wire_enum!(
    /// Section of a diagnostic bundle.
    ExportSection {
        /// Session metadata and configuration (secrets removed).
        Session => "session",
        /// Executions.
        Executions => "executions",
        /// The transcript.
        Transcript => "transcript",
        /// Durable events.
        Events => "events",
        /// Provider invocations.
        ProviderInvocations => "provider_invocations",
        /// Tool invocations.
        ToolInvocations => "tool_invocations",
        /// Traces and spans.
        Traces => "traces",
        /// Checkpoint metadata.
        Checkpoints => "checkpoints",
        /// Replays and comparisons.
        Replays => "replays",
        /// Server logs correlated to the session.
        Logs => "logs",
    }
);

wire_enum!(
    /// Serialization of a diagnostic bundle.
    ExportFormat {
        /// One JSON document.
        Json => "json",
        /// Newline-delimited JSON, one record per line.
        Ndjson => "ndjson",
    }
);

/// What redaction did to a bundle.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactionSummary {
    /// Number of redaction rules applied.
    #[serde(default)]
    pub rules_applied: u32,
    /// Number of values replaced by redaction markers.
    #[serde(default)]
    pub values_redacted: u64,
}

/// Metadata of a produced diagnostic bundle (`diagnostics.export`). The bundle
/// itself is an artifact read with bounded `artifact.read` calls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticBundleInfo {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// The artifact holding the bundle.
    pub artifact: ArtifactRef,
    /// Session exported.
    pub session_id: SessionId,
    /// Highest capture level of any content in the bundle.
    pub capture_level: CaptureLevel,
    /// True when sanitization was applied (always true unless raw content was
    /// explicitly authorized and requested).
    pub sanitized: bool,
    /// True when raw provider payloads are included.
    #[serde(default)]
    pub includes_raw: bool,
    /// Sections included.
    pub sections: Vec<ExportSection>,
    /// Format.
    pub format: ExportFormat,
    /// First event sequence included, when events are exported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_sequence: Option<u64>,
    /// Last event sequence included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through_sequence: Option<u64>,
    /// Redaction applied.
    #[serde(default)]
    pub redaction: RedactionSummary,
    /// Warnings, for example sections skipped because of capture policy or
    /// retention.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Server version that produced the bundle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generator_version: Option<String>,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// When the bundle artifact is removed by retention.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
}

impl DiagnosticBundleInfo {
    /// Id of the bundle artifact.
    #[must_use]
    pub fn artifact_id(&self) -> &ArtifactId {
        &self.artifact.artifact_id
    }
}

/// Scope reference used by retention and capture-policy methods.
///
/// Exactly the id matching `scope` must be present: `project_id` for
/// `project`, `session_id` for `session`, neither for `global`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GovernanceScopeRef {
    /// Scope level.
    pub scope: GovernanceScope,
    /// Project, for `project` scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
    /// Session, for `session` scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
}

impl GovernanceScopeRef {
    /// Whether exactly the ids required by `scope` are present.
    #[must_use]
    pub fn is_consistent(&self) -> bool {
        match self.scope {
            GovernanceScope::Global => self.project_id.is_none() && self.session_id.is_none(),
            GovernanceScope::Project => self.project_id.is_some() && self.session_id.is_none(),
            GovernanceScope::Session => self.session_id.is_some() && self.project_id.is_none(),
            GovernanceScope::Unknown => false,
        }
    }
}
