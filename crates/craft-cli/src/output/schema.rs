//! The stable `--json` schemas (documented in `docs/api/cli-output.md`).
//!
//! * One-shot commands print one [`Envelope`] on stdout.
//! * Streaming commands print one [`StreamLine`] per line (NDJSON).
//! * Failures print one [`ErrorEnvelope`] on stderr.
//!
//! For commands that are a protocol call, `data` is exactly the result of the
//! protocol method named in the documentation (`docs/api/requests.md`); the
//! structs below describe the output of the commands that have no protocol
//! equivalent. Timestamps are RFC 3339 UTC. Fields are only ever added.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Schema identifier carried by every JSON document the CLI prints.
pub const SCHEMA: &str = "craft.cli/v1";

/// A one-shot command result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope<T> {
    /// Always [`SCHEMA`].
    pub schema: String,
    /// Dotted command name, e.g. `session.list`.
    pub command: String,
    /// The command-specific result.
    pub data: T,
}

/// One line of a streaming command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamLine<T> {
    /// Line kind, e.g. `event`, `live`, `chunk`, `approval`, `end`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The line payload.
    pub data: T,
}

/// A failure, printed on stderr.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    /// Always [`SCHEMA`].
    pub schema: String,
    /// The failure.
    pub error: ErrorBody,
}

/// The body of an [`ErrorEnvelope`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    /// Stable name of the exit code (`connection`, `not_found`, ...).
    pub code: String,
    /// The process exit status.
    pub exit_code: u8,
    /// Human-readable message.
    pub message: String,
    /// The server's error kind, when the daemon produced the error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Correlation id of the failed request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    /// What to do about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// The server's structured error details, when the daemon sent any
    /// (`docs/api/errors.md`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

/// A protocol version range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolRange {
    /// Lowest supported version.
    pub min: u32,
    /// Highest supported version.
    pub max: u32,
}

/// `craft version`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionOutput {
    /// This executable.
    pub client: ClientVersion,
    /// The daemon, when reachable.
    pub server: Option<ServerVersion>,
    /// Why `server` is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_unreachable: Option<String>,
}

/// The client half of [`VersionOutput`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientVersion {
    /// Executable name.
    pub name: String,
    /// Package version.
    pub version: String,
    /// Protocol versions this client speaks.
    pub protocol: ProtocolRange,
}

/// The server half of [`VersionOutput`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerVersion {
    /// Daemon version.
    pub version: String,
    /// Protocol versions the daemon speaks.
    pub protocol: ProtocolRange,
    /// The version negotiated for this connection.
    pub negotiated_protocol_version: u32,
    /// Where the client connected.
    pub endpoint: String,
}

/// `craft init`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InitOutput {
    /// True when nothing was written (`--dry-run`).
    pub dry_run: bool,
    /// The user configuration file.
    pub config_file: String,
    /// One entry per directory or file considered.
    pub items: Vec<InitItem>,
}

/// One directory or file handled by `craft init`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InitItem {
    /// What it is for: `config_dir`, `data_dir`, `state_dir`, `log_dir`,
    /// `runtime_dir`, `config_file`.
    pub role: String,
    /// Absolute path.
    pub path: String,
    /// `created`, `exists` or `would_create`.
    pub status: String,
}

/// One configuration layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigLayer {
    /// Layer name (`defaults`, `system`, `user`, `project`, `workspace`,
    /// `session`, `env`, `cli`).
    pub layer: String,
    /// File path or logical source name.
    pub source: String,
    /// Whether the source existed and was merged.
    pub loaded: bool,
}

/// One configuration finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigDiagnostic {
    /// `info`, `warning` or `error`.
    pub severity: String,
    /// Dotted key path.
    pub path: String,
    /// What is wrong.
    pub message: String,
    /// How to fix it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// Where one configuration key got its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigProvenance {
    /// Dotted key path.
    pub path: String,
    /// The winning layer.
    pub layer: String,
    /// The winning source.
    pub source: String,
    /// Lower-precedence sources that also set the key.
    pub shadowed: Vec<String>,
}

/// `craft config show`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigShowOutput {
    /// The resolved configuration. Credentials appear as references
    /// (`{"env": "NAME"}`); literal secrets are replaced by `[REDACTED]`.
    pub config: Value,
    /// The layers that were considered, lowest precedence first.
    pub layers: Vec<ConfigLayer>,
    /// Present with `--provenance`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Vec<ConfigProvenance>>,
    /// Warnings found while loading.
    pub diagnostics: Vec<ConfigDiagnostic>,
}

/// `craft config validate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigValidateOutput {
    /// True when there is no error.
    pub valid: bool,
    /// Number of errors.
    pub errors: usize,
    /// Number of warnings.
    pub warnings: usize,
    /// Every finding.
    pub diagnostics: Vec<ConfigDiagnostic>,
    /// The layers that were considered.
    pub layers: Vec<ConfigLayer>,
}

/// `craft config migrate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigMigrateOutput {
    /// The migrated file.
    pub file: String,
    /// Schema version found.
    pub from_version: u32,
    /// Schema version after migration.
    pub to_version: u32,
    /// Whether any step applied.
    pub migrated: bool,
    /// Descriptions of the applied steps.
    pub steps: Vec<String>,
    /// Whether the file was rewritten (`--write`).
    pub written: bool,
    /// The backup saved before rewriting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
    /// The migrated text (dry run only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

/// One `craft doctor` check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorCheck {
    /// Stable identifier, e.g. `paths.runtime_dir`.
    pub id: String,
    /// `ok`, `warn`, `fail` or `skip`.
    pub status: String,
    /// One-line result.
    pub summary: String,
    /// How to fix it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// `craft doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorOutput {
    /// True when no check failed (and, with `--strict`, none warned).
    pub ok: bool,
    /// Number of checks per status.
    pub counts: DoctorCounts,
    /// Every check, in execution order.
    pub checks: Vec<DoctorCheck>,
}

/// Check totals of [`DoctorOutput`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorCounts {
    /// Passed.
    pub ok: usize,
    /// Warnings.
    pub warn: usize,
    /// Failures.
    pub fail: usize,
    /// Not applicable.
    pub skip: usize,
}

/// `craft daemon status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonStatusOutput {
    /// `running`, `stopped`, `starting` (a daemon process exists but does
    /// not answer) or `stale` (leftover files of a dead daemon).
    pub state: String,
    /// True when the daemon's pid file identifies a live process.
    pub managed: bool,
    /// Process id from the daemon's pid file, only when that process is
    /// alive and did not start after the file was written.
    pub pid: Option<u32>,
    /// Seconds since the daemon started, as reported by `system.health`.
    pub uptime_secs: Option<u64>,
    /// Daemon version.
    pub server_version: Option<String>,
    /// Protocol versions the daemon speaks.
    pub protocol: Option<ProtocolRange>,
    /// Health reported by `system.health`.
    pub health: Option<String>,
    /// Number of sessions that are not in a final state. `None` when it could
    /// not be determined.
    pub active_sessions: Option<u64>,
    /// True when `active_sessions` is a lower bound (more pages exist).
    pub active_sessions_truncated: bool,
    /// The unix socket.
    pub socket: String,
    /// The pid file.
    pub pid_file: String,
    /// The log file written in background mode.
    pub log_file: String,
    /// Explanations (stale files, unmanaged daemon, ...).
    pub notes: Vec<String>,
}

/// `craft daemon start`, `stop` and `restart`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonActionOutput {
    /// `start`, `stop` or `restart`.
    pub action: String,
    /// `started`, `stopped`, `not_running` or `exited` (foreground).
    pub result: String,
    /// Process id of the daemon that was started or stopped.
    pub pid: Option<u32>,
    /// How it was stopped: `graceful`, `sigterm` or `sigkill`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_method: Option<String>,
    /// The unix socket.
    pub socket: String,
    /// The log file.
    pub log_file: String,
    /// Stale files that were removed, each with the reason.
    pub cleaned: Vec<String>,
}

/// `craft daemon install` and `uninstall`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonServiceOutput {
    /// `install` or `uninstall`.
    pub action: String,
    /// `systemd`, `launchd` or `unsupported`.
    pub manager: String,
    /// Where the service definition lives.
    pub path: Option<String>,
    /// The service definition (install only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition: Option<String>,
    /// Whether a file was written or removed.
    pub changed: bool,
    /// True for `--dry-run`.
    pub dry_run: bool,
    /// Commands the user runs next; the CLI never runs them.
    pub next_steps: Vec<String>,
}

/// `craft session inspect` (AC-024). Each member is the protocol DTO of the
/// same name; a part the daemon could not provide is `null` and named in
/// `unavailable`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionInspectOutput {
    /// `Session` (`session.get`).
    pub session: Value,
    /// `Turn` of `session.current_turn_id` (`turn.get`).
    pub current_turn: Option<Value>,
    /// `Runtime` of `session.current_runtime_id` (`runtime.get`).
    pub runtime: Option<Value>,
    /// `AgentNode[]` (`agent.list`).
    pub agents: Vec<Value>,
    /// Pending `ApprovalRequest[]` (`permission.list`).
    pub pending_approvals: Vec<Value>,
    /// The newest `EventEnvelope[]`, newest first (`event.list`).
    pub recent_events: Vec<Value>,
    /// Parts that could not be fetched, as `part: reason`.
    pub unavailable: Vec<String>,
}

/// `craft session send` / `craft turn start`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SendOutput {
    /// The started `Turn` (final state when `--wait` completed).
    pub turn: Value,
    /// The user input `Item`.
    pub input_item: Value,
    /// The idempotency key that was sent; repeat the command with it to retry safely.
    pub idempotency_key: String,
    /// True when the server answered from its idempotency record.
    pub idempotent_replay: bool,
    /// True when `--wait` saw the turn reach a final state.
    pub completed: bool,
}

/// `craft diagnostics export`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportOutput {
    /// `DiagnosticBundleInfo` (`diagnostics.export`).
    pub bundle: Value,
    /// The file the bundle was written to (`--out`).
    pub written_to: Option<String>,
    /// Bytes written.
    pub bytes: Option<u64>,
}

/// `craft memory show`: the result of `memory.get`, plus with `--history`
/// the revisions of `memory.revisions`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryShowOutput {
    /// `Memory` (`memory.get`).
    pub memory: Value,
    /// `MemoryRevisionInfo[]`, oldest first (`memory.revisions`; `--history` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revisions: Option<Value>,
}

/// One file written by `craft memory export`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryExportedFile {
    /// File name inside the directory (as named by the daemon, validated).
    pub path: String,
    /// Bytes written.
    pub bytes: u64,
}

/// `craft memory export`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryExportOutput {
    /// The directory the files were written to.
    pub directory: String,
    /// The exported scope kind.
    pub scope: String,
    /// The files, in the order of `memory.export` (`MEMORY.md` first).
    pub files: Vec<MemoryExportedFile>,
}

/// A `*.md` entry `craft memory import` did not read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryIgnoredFile {
    /// File name.
    pub path: String,
    /// Why (`symbolic link`, `not a regular file`).
    pub reason: String,
}

/// `craft memory import`: the result of `memory.import` plus the local
/// directory and the entries that were not read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryImportOutput {
    /// The directory the files were read from.
    pub directory: String,
    /// `*.md` entries that were not sent.
    pub ignored: Vec<MemoryIgnoredFile>,
    /// `MemoryImportItem[]` (`memory.import`), one per sent file.
    pub items: Vec<craft_protocol::methods::MemoryImportItem>,
    /// Entries created.
    pub created: u32,
    /// Entries updated.
    pub updated: u32,
    /// Files skipped or unchanged.
    pub skipped: u32,
    /// Files refused.
    pub failed: u32,
}
