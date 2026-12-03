//! Typed configuration model (PRD section 23).
//!
//! Every struct uses `#[serde(default)]` so a layer only needs to specify the
//! keys it wants to override. Secrets never appear here: credentials are
//! expressed as [`CredentialRef`] values that point at an environment
//! variable, an OS keyring entry, or a file.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The configuration schema version understood by this build.
pub const CURRENT_CONFIG_VERSION: u32 = 1;

/// Root configuration object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CraftConfig {
    /// Schema version of the configuration (see [`crate::migrate`]).
    pub config_version: u32,
    /// Name of the configuration profile (`[profiles.<name>]`) used when
    /// neither `--profile` nor `CRAFT_PROFILE` selects one (ADR 0031).
    /// Ignored in project and workspace files.
    pub default_profile: Option<String>,
    /// Daemon / server settings.
    pub server: ServerConfig,
    /// Persistence settings.
    pub database: DatabaseConfig,
    /// Session defaults.
    pub session: SessionConfig,
    /// Agent defaults.
    pub agent: AgentConfig,
    /// Execution backend defaults.
    pub execution: ExecutionConfig,
    /// Event store settings.
    pub events: EventsConfig,
    /// Permission defaults.
    pub permissions: PermissionsConfig,
    /// Logging, tracing and metrics settings.
    pub observability: ObservabilityConfig,
    /// Configured model providers (`[[providers]]`).
    pub providers: Vec<ProviderConfig>,
    /// MCP client settings.
    pub mcp: McpConfig,
    /// Default retry policy.
    pub retry: RetryConfig,
    /// Default circuit-breaker settings.
    pub circuit_breaker: CircuitBreakerConfig,
    /// Shutdown deadlines.
    pub shutdown: ShutdownConfig,
    /// Terminal UI preferences (`[tui]`). Read by the `craft` client only;
    /// the daemon ignores them.
    pub tui: TuiSettings,
    /// File snapshots for checkpoints and rewind (`[checkpoints]`, ADR 0021).
    pub checkpoints: CheckpointsConfig,
    /// Agent and session messaging guards (`[messaging]`, WP11).
    pub messaging: MessagingConfig,
    /// Instruction memory: `CLAUDE.md` / `AGENTS.md` loading
    /// (`[instructions]`, docs/architecture/memory.md). Not settable from
    /// project or workspace layers.
    pub instructions: InstructionsConfig,
}

impl Default for CraftConfig {
    fn default() -> Self {
        Self {
            config_version: CURRENT_CONFIG_VERSION,
            default_profile: None,
            server: ServerConfig::default(),
            database: DatabaseConfig::default(),
            session: SessionConfig::default(),
            agent: AgentConfig::default(),
            execution: ExecutionConfig::default(),
            events: EventsConfig::default(),
            permissions: PermissionsConfig::default(),
            observability: ObservabilityConfig::default(),
            providers: Vec::new(),
            mcp: McpConfig::default(),
            retry: RetryConfig::default(),
            circuit_breaker: CircuitBreakerConfig::default(),
            shutdown: ShutdownConfig::default(),
            tui: TuiSettings::default(),
            checkpoints: CheckpointsConfig::default(),
            messaging: MessagingConfig::default(),
            instructions: InstructionsConfig::default(),
        }
    }
}

/// A reference to a credential. The secret value itself is never stored in
/// configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialRef {
    /// Read from the named environment variable: `{ env = "NAME" }`.
    Env(String),
    /// Read from the OS credential store: `{ keyring = "service/account" }`.
    Keyring(String),
    /// Read from a file: `{ file = "/path/to/secret" }`.
    File(PathBuf),
}

/// Server authentication mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    /// No authentication. Only acceptable on loopback / unix sockets.
    #[default]
    None,
    /// Static bearer token (see `server.auth.token`).
    Token,
}

/// Server authentication settings.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthConfig {
    /// Authentication mode.
    pub mode: AuthMode,
    /// Reference to the bearer token (required for `mode = "token"`).
    pub token: Option<CredentialRef>,
}

/// Background-execution supervision settings (`[server.background]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackgroundConfig {
    /// Whether sessions may keep running with no client attached.
    pub enabled: bool,
    /// Worker heartbeat period.
    pub heartbeat_interval_seconds: u64,
    /// Time a worker is given to stop gracefully.
    pub worker_shutdown_timeout_seconds: u64,
    /// Runtime lease time-to-live; must exceed the heartbeat interval.
    pub lease_ttl_seconds: u64,
    /// Consecutive missed heartbeats before a worker is declared unhealthy.
    pub missed_heartbeat_threshold: u32,
}

impl Default for BackgroundConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            heartbeat_interval_seconds: 10,
            worker_shutdown_timeout_seconds: 30,
            lease_ttl_seconds: 45,
            missed_heartbeat_threshold: 3,
        }
    }
}

impl BackgroundConfig {
    /// Heartbeat period as a [`Duration`].
    pub fn heartbeat_interval(&self) -> Duration {
        Duration::from_secs(self.heartbeat_interval_seconds)
    }
    /// Worker shutdown timeout as a [`Duration`].
    pub fn worker_shutdown_timeout(&self) -> Duration {
        Duration::from_secs(self.worker_shutdown_timeout_seconds)
    }
    /// Lease TTL as a [`Duration`].
    pub fn lease_ttl(&self) -> Duration {
        Duration::from_secs(self.lease_ttl_seconds)
    }
}

/// Server settings (`[server]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Bind address for the TCP listener. Loopback by default.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// Optional unix-domain-socket path. When unset the daemon uses
    /// `CraftPaths::socket_path()`.
    pub unix_socket: Option<PathBuf>,
    /// Explicit opt-in required to bind a non-loopback address.
    pub allow_remote: bool,
    /// Authentication.
    pub auth: AuthConfig,
    /// Background execution supervision.
    pub background: BackgroundConfig,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_owned(),
            port: 8787,
            unix_socket: None,
            allow_remote: false,
            auth: AuthConfig::default(),
            background: BackgroundConfig::default(),
        }
    }
}

/// Database backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DatabaseBackend {
    /// Embedded SQLite (local / single-user).
    #[default]
    Sqlite,
    /// PostgreSQL (multi-user / server).
    Postgres,
}

/// Persistence settings (`[database]`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DatabaseConfig {
    /// Backend.
    pub backend: DatabaseBackend,
    /// SQLite file path. Defaults to `<data dir>/craft.db` when unset.
    pub path: Option<PathBuf>,
    /// PostgreSQL connection URL **without** a password.
    pub url: Option<String>,
    /// Reference to the PostgreSQL password.
    pub password: Option<CredentialRef>,
}

/// Default session execution mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    /// Runs while a client is attached.
    #[default]
    Foreground,
    /// Keeps running with no client attached.
    Background,
}

/// Session defaults (`[session]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionConfig {
    /// Default execution mode for new sessions.
    pub default_execution_mode: ExecutionMode,
    /// Whether several clients may attach to one session.
    pub allow_multiple_attachments: bool,
    /// Maximum simultaneously running turns per session.
    pub max_concurrent_turns_per_session: u32,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            default_execution_mode: ExecutionMode::Foreground,
            allow_multiple_attachments: true,
            max_concurrent_turns_per_session: 1,
        }
    }
}

/// Agent defaults (`[agent]`). No provider or model name is hardcoded.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentConfig {
    /// Name of a configured provider (`providers[].name`).
    pub default_provider: Option<String>,
    /// Model identifier understood by the default provider.
    pub default_model: Option<String>,
    /// Reasoning effort of new sessions that do not set one. Unset leaves
    /// the choice to the agent profile and the provider.
    pub default_reasoning_effort: Option<ReasoningEffortSetting>,
    /// Child-agent limits (`[agent.delegation]`).
    pub delegation: DelegationConfig,
    /// Custom agent definitions (`[agent.definitions]`).
    pub definitions: AgentDefinitionsConfig,
}

/// Reasoning effort names accepted by `agent.default_reasoning_effort`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffortSetting {
    /// Minimal reasoning.
    Minimal,
    /// Low effort.
    Low,
    /// Medium effort.
    Medium,
    /// High effort.
    High,
}

impl ReasoningEffortSetting {
    /// Stable `snake_case` name (the protocol's spelling).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// Limits of delegation to child agents (`[agent.delegation]`). The
/// defaults follow Claude Code: three layers of children below the root and
/// 20 concurrently running delegated agents per session tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DelegationConfig {
    /// Deepest child below the root session (root = 0), 1..=16.
    pub max_depth: u8,
    /// Most non-terminal direct children of one session.
    pub max_children: u32,
    /// Most non-terminal descendants of one root session.
    pub max_live_descendants: u32,
    /// Wall-clock limit of a delegation that names none, in seconds
    /// (0 = no limit).
    pub default_timeout_seconds: u64,
    /// Largest accepted per-delegation timeout, in seconds (0 = no cap).
    pub max_timeout_seconds: u64,
    /// How often overdue delegations are timed out, in seconds.
    pub sweep_interval_seconds: u64,
}

impl Default for DelegationConfig {
    fn default() -> Self {
        Self {
            max_depth: 3,
            max_children: 20,
            max_live_descendants: 20,
            default_timeout_seconds: 0,
            max_timeout_seconds: 0,
            sweep_interval_seconds: 5,
        }
    }
}

/// Where custom agent definitions (`<name>.md` with YAML front matter) are
/// loaded from (`[agent.definitions]`). Project directories are
/// `.agents/agents/` and `.claude/agents/` of the session's workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentDefinitionsConfig {
    /// Load custom definitions at all (built-in types are always present).
    pub enabled: bool,
    /// User directories, highest precedence first. Empty means
    /// `~/.agents/agents` and `~/.claude/agents`.
    pub user_dirs: Vec<PathBuf>,
    /// Trust the project definitions of every workspace (they may then
    /// shadow user and built-in agents and keep their full tool lists).
    pub trust_projects: bool,
    /// Trust the project definitions of exactly these workspace roots.
    pub trusted_workspaces: Vec<PathBuf>,
}

impl Default for AgentDefinitionsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            user_dirs: Vec::new(),
            trust_projects: false,
            trusted_workspaces: Vec::new(),
        }
    }
}

/// Executor kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutorKind {
    /// Local process execution.
    #[default]
    Local,
    /// Container execution.
    Container,
    /// Remote execution.
    Remote,
}

/// Execution defaults (`[execution]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExecutionConfig {
    /// Default executor.
    pub default_executor: ExecutorKind,
    /// Default timeout for shell commands.
    pub command_timeout_seconds: u64,
    /// Names of environment variables passed through to executed commands.
    /// Everything else is withheld to avoid credential leakage.
    pub env_passthrough: Vec<String>,
    /// Where turns execute (`[execution.workers]`).
    pub workers: WorkersConfig,
    /// Background shells and monitors (`[execution.background]`).
    pub background: BackgroundWorkConfig,
}

impl Default for ExecutionConfig {
    fn default() -> Self {
        Self {
            default_executor: ExecutorKind::Local,
            command_timeout_seconds: 3600,
            env_passthrough: Vec::new(),
            workers: WorkersConfig::default(),
            background: BackgroundWorkConfig::default(),
        }
    }
}

/// How workers are run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WorkerMode {
    /// One worker inside the daemon process (the default).
    #[default]
    #[serde(rename = "in-process")]
    InProcess,
    /// `count` supervised `craft-worker` processes, connected to the daemon
    /// over a private unix socket (ADR 0018).
    #[serde(rename = "process")]
    Process,
}

/// Worker settings (`[execution.workers]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkersConfig {
    /// In-process (default) or separate worker processes.
    pub mode: WorkerMode,
    /// Worker processes to keep running (`mode = "process"`).
    pub count: u32,
    /// Concurrent turns per worker process (`mode = "process"`).
    pub capacity: u32,
    /// Pause before a crashed worker process is restarted, in milliseconds.
    /// Doubles for each consecutive crash, up to 30 seconds.
    pub restart_backoff_ms: u64,
    /// How long a worker that lost its channel keeps trying to reconnect
    /// before it stops its turns and exits, in seconds.
    pub reconnect_window_seconds: u64,
    /// Path of the `craft-worker` executable. Unset: next to the daemon
    /// executable.
    pub binary: Option<PathBuf>,
}

impl Default for WorkersConfig {
    fn default() -> Self {
        Self {
            mode: WorkerMode::InProcess,
            count: 2,
            capacity: 4,
            restart_backoff_ms: 1000,
            reconnect_window_seconds: 10,
            binary: None,
        }
    }
}

/// Limits of background work: shells started with `run_in_background`,
/// promoted tool calls and monitors (`[execution.background]`). See
/// `docs/architecture/background-work.md`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackgroundWorkConfig {
    /// Concurrently running background tasks (shells and monitors) per
    /// session.
    pub max_tasks_per_session: u32,
    /// Concurrently running background tasks across all sessions.
    pub max_tasks_global: u32,
    /// Bytes of output kept on disk per managed process (a two-segment ring:
    /// the oldest half is discarded when the log is full).
    pub max_log_bytes: u64,
    /// Hours a finished process's log file is kept. `0` keeps logs until the
    /// next daemon start.
    pub log_retention_hours: u64,
    /// Background notices (exit notices, monitor batches) recorded per
    /// session per minute; batches over the limit are merged into the next
    /// allowed one.
    pub max_notices_per_minute: u32,
    /// Wake-up turns started per session per minute; notices beyond it wait
    /// and are delivered together.
    pub max_wakes_per_minute: u32,
    /// Lines of output quoted in an exit notice.
    pub notice_tail_lines: u32,
    /// Most lines delivered in one monitor event (a burst); the rest is cut
    /// with a truncation note.
    pub monitor_max_lines_per_event: u32,
    /// A burst ends after this much quiet time.
    pub monitor_batch_window_ms: u64,
    /// Default monitor deadline when the model gives none.
    pub monitor_default_timeout_ms: u64,
    /// Largest monitor deadline the model may request.
    pub monitor_max_timeout_ms: u64,
    /// Wake the session with a new turn when a background shell finishes.
    pub wake_on_exit: bool,
}

impl Default for BackgroundWorkConfig {
    fn default() -> Self {
        Self {
            max_tasks_per_session: 8,
            max_tasks_global: 32,
            max_log_bytes: 8 * 1024 * 1024,
            log_retention_hours: 72,
            max_notices_per_minute: 30,
            max_wakes_per_minute: 6,
            notice_tail_lines: 20,
            monitor_max_lines_per_event: 200,
            monitor_batch_window_ms: 200,
            monitor_default_timeout_ms: 300_000,
            monitor_max_timeout_ms: 1_800_000,
            wake_on_exit: true,
        }
    }
}

/// Event store settings (`[events]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EventsConfig {
    /// Days of event history to retain. `0` retains events forever.
    pub retention_days: u32,
    /// Number of events between session snapshots.
    pub snapshot_interval: u32,
}

impl Default for EventsConfig {
    fn default() -> Self {
        Self {
            retention_days: 90,
            snapshot_interval: 100,
        }
    }
}

/// Default permission policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionPolicy {
    /// Ask the user.
    #[default]
    Ask,
    /// Allow without asking.
    Allow,
    /// Deny.
    Deny,
}

/// Permission settings (`[permissions]`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PermissionsConfig {
    /// Policy applied when no rule matches.
    pub default_policy: PermissionPolicy,
    /// Explicit rules (`[[permissions.rules]]`), installation-wide. The most
    /// restrictive matching rule wins (deny over ask over allow).
    pub rules: Vec<PermissionRuleConfig>,
    /// Allow sessions to select the `bypass` permission mode, which approves
    /// every action policy would ask about (policy `deny` still wins). Off by
    /// default: only the daemon owner can enable it, never a client.
    pub allow_bypass_mode: bool,
    /// Permission mode of new sessions. Unset means `default`. `bypass`
    /// needs `allow_bypass_mode`. Not settable from project or workspace
    /// files (the whole section is not).
    pub default_mode: Option<PermissionModeSetting>,
}

/// Permission mode names accepted by `permissions.default_mode`: the
/// session permission modes of the domain model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionModeSetting {
    /// Policy alone decides.
    Default,
    /// File writes inside the workspace are approved automatically.
    AcceptEdits,
    /// Read-only planning.
    Plan,
    /// Everything policy would ask about is approved automatically.
    Bypass,
}

impl PermissionModeSetting {
    /// Stable `snake_case` name (the protocol's spelling).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::AcceptEdits => "accept_edits",
            Self::Plan => "plan",
            Self::Bypass => "bypass",
        }
    }
}

/// Names accepted by [`PermissionRuleConfig::category`]: the permission
/// categories of the domain model, in `snake_case`.
pub const PERMISSION_CATEGORIES: &[&str] = &[
    "filesystem_read",
    "filesystem_write",
    "shell_execution",
    "network_access",
    "git_mutation",
    "package_installation",
    "process_management",
    "container_management",
    "remote_execution",
    "credential_access",
    "agent_delegation",
];

/// One explicit permission rule (`[[permissions.rules]]`).
///
/// A rule matches a permission request when every filter it sets matches:
/// `category` (one of [`PERMISSION_CATEGORIES`]) and/or `tool` (a registered
/// tool name such as `fs_read`). At least one filter is required.
///
/// ```toml
/// [[permissions.rules]]
/// tool = "fs_read"
/// effect = "allow"
///
/// [[permissions.rules]]
/// category = "shell_execution"
/// effect = "ask"
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PermissionRuleConfig {
    /// Permission category the rule applies to; `None` means any.
    pub category: Option<String>,
    /// Tool name the rule applies to; `None` means any tool.
    pub tool: Option<String>,
    /// What to do when the rule matches.
    pub effect: PermissionPolicy,
}

/// Log output format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogFormat {
    /// Human-readable multi-line output.
    Pretty,
    /// Human-readable single-line output.
    #[default]
    Compact,
    /// One JSON object per line.
    Json,
}

/// Log file rotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogRotation {
    /// Rotate every day.
    #[default]
    Daily,
    /// Rotate every hour.
    Hourly,
    /// Never rotate.
    Never,
}

/// Redaction settings (`[observability.redaction]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RedactionConfig {
    /// Master switch. Disabling redaction is strongly discouraged.
    pub enabled: bool,
    /// Additional regular expressions; every match is replaced.
    pub extra_patterns: Vec<String>,
}

impl Default for RedactionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            extra_patterns: Vec::new(),
        }
    }
}

/// Observability settings (`[observability]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ObservabilityConfig {
    /// `tracing-subscriber` env-filter directives, e.g. `info,craft_runtime=debug`.
    pub log_level: String,
    /// Log format.
    pub log_format: LogFormat,
    /// Also write logs to a rotating file.
    pub log_to_file: bool,
    /// Directory for log files. Defaults to `CraftPaths::log_dir()`.
    pub log_dir: Option<PathBuf>,
    /// Log file rotation.
    pub log_rotation: LogRotation,
    /// Reserved switch for distributed-trace export (no exporter yet).
    pub tracing_enabled: bool,
    /// Whether the in-process metrics registry is exposed.
    pub metrics_enabled: bool,
    /// Redaction settings.
    pub redaction: RedactionConfig,
}

impl Default for ObservabilityConfig {
    fn default() -> Self {
        Self {
            log_level: "info".to_owned(),
            log_format: LogFormat::Compact,
            log_to_file: false,
            log_dir: None,
            log_rotation: LogRotation::Daily,
            tracing_enabled: true,
            metrics_enabled: true,
            redaction: RedactionConfig::default(),
        }
    }
}

/// A configured model provider (`[[providers]]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderConfig {
    /// Unique provider name referenced by `agent.default_provider`.
    pub name: String,
    /// Provider kind / protocol family (free-form, interpreted by `craft-provider`).
    pub kind: String,
    /// API base URL override.
    pub base_url: Option<String>,
    /// Reference to the API key.
    pub api_key: Option<CredentialRef>,
    /// Default model for this provider.
    pub default_model: Option<String>,
    /// Request timeout.
    pub request_timeout_seconds: u64,
    /// Whether the provider may be used.
    pub enabled: bool,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            kind: String::new(),
            base_url: None,
            api_key: None,
            default_model: None,
            request_timeout_seconds: 120,
            enabled: true,
        }
    }
}

/// MCP server transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpTransport {
    /// Spawned child process speaking over stdio.
    #[default]
    Stdio,
    /// Remote HTTP endpoint.
    Http,
}

/// When a configured MCP server is connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpConnect {
    /// Connect in the background when the daemon starts.
    #[default]
    Eager,
    /// Connect only when the server is first used through the MCP manager
    /// (an explicit start, or a resource/prompt request).
    Lazy,
}

/// A configured MCP server (`[[mcp.servers]]`).
///
/// MCP servers are only ever read from configuration the user controls: the
/// repository (project/workspace) layers cannot set the `mcp` section unless
/// the repository is explicitly trusted (see
/// [`UNTRUSTED_LAYER_ALLOWED_SECTIONS`](crate::UNTRUSTED_LAYER_ALLOWED_SECTIONS)).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpServerConfig {
    /// Unique server name.
    pub name: String,
    /// Transport.
    pub transport: McpTransport,
    /// Program to spawn (stdio). Executed directly (argv), never by a shell.
    pub command: Option<String>,
    /// Command arguments (stdio).
    pub args: Vec<String>,
    /// Working directory of the server process (stdio).
    pub cwd: Option<PathBuf>,
    /// Endpoint URL (http).
    pub url: Option<String>,
    /// Non-secret environment variables for the server process.
    pub env: BTreeMap<String, String>,
    /// Secret environment variables, by reference.
    pub env_refs: BTreeMap<String, CredentialRef>,
    /// Names of daemon environment variables passed through to the server
    /// process in addition to the built-in allow-list (`PATH`, `HOME`, ...).
    /// Everything else in the daemon's environment is withheld.
    pub env_passthrough: Vec<String>,
    /// Non-secret HTTP headers (http).
    pub headers: BTreeMap<String, String>,
    /// Secret HTTP headers, by reference; the resolved value is sent verbatim
    /// (http).
    pub header_refs: BTreeMap<String, CredentialRef>,
    /// Bearer token sent as `Authorization: Bearer <token>` (http).
    pub bearer_token: Option<CredentialRef>,
    /// Whether the server is started.
    pub enabled: bool,
    /// When the server is connected.
    pub connect: McpConnect,
    /// Startup (connect + initialize + first tool listing) timeout.
    pub startup_timeout_seconds: u64,
    /// Timeout of protocol requests other than tool calls.
    pub request_timeout_seconds: u64,
    /// Upper bound of one tool call.
    pub tool_timeout_seconds: u64,
    /// Reconnect attempts after a connection failure before the server is
    /// marked failed (0 disables reconnecting).
    pub max_restarts: u32,
    /// Only tools whose MCP name matches one of these globs are offered
    /// (empty: every tool).
    pub allow_tools: Vec<String>,
    /// Tools whose MCP name matches one of these globs are never offered
    /// (wins over `allow_tools`).
    pub deny_tools: Vec<String>,
    /// Tools (globs over the MCP name) the user declares read-only: they are
    /// recorded as `recordable` instead of `unknown` side effects. Approval
    /// policy is unaffected.
    pub read_only_tools: Vec<String>,
    /// Trust the server's self-description: its `readOnlyHint` tool
    /// annotations are honoured like `read_only_tools`. Never affects
    /// permissions.
    pub trust: bool,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            transport: McpTransport::Stdio,
            command: None,
            args: Vec::new(),
            cwd: None,
            url: None,
            env: BTreeMap::new(),
            env_refs: BTreeMap::new(),
            env_passthrough: Vec::new(),
            headers: BTreeMap::new(),
            header_refs: BTreeMap::new(),
            bearer_token: None,
            enabled: true,
            connect: McpConnect::Eager,
            startup_timeout_seconds: 30,
            request_timeout_seconds: 60,
            tool_timeout_seconds: 300,
            max_restarts: 5,
            allow_tools: Vec::new(),
            deny_tools: Vec::new(),
            read_only_tools: Vec::new(),
            trust: false,
        }
    }
}

/// MCP client settings (`[mcp]`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct McpConfig {
    /// Configured servers.
    pub servers: Vec<McpServerConfig>,
}

/// Jitter strategy applied to retry backoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JitterMode {
    /// Deterministic delays.
    None,
    /// Uniform in `[0, backoff]`.
    #[default]
    Full,
    /// Uniform in `[backoff/2, backoff]`.
    Equal,
}

/// Default retry policy (`[retry]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RetryConfig {
    /// Total attempts including the first one.
    pub max_attempts: u32,
    /// Backoff before the second attempt.
    pub initial_backoff_ms: u64,
    /// Upper bound on any single backoff.
    pub max_backoff_ms: u64,
    /// Exponential multiplier.
    pub multiplier: f64,
    /// Jitter strategy.
    pub jitter: JitterMode,
    /// Maximum retry tokens in the shared retry budget. `0` disables the budget.
    pub budget_max_tokens: u32,
    /// Retry tokens earned per successful call.
    pub budget_token_ratio: f64,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            initial_backoff_ms: 500,
            max_backoff_ms: 30_000,
            multiplier: 2.0,
            jitter: JitterMode::Full,
            budget_max_tokens: 10,
            budget_token_ratio: 0.1,
        }
    }
}

/// Default circuit-breaker settings (`[circuit_breaker]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CircuitBreakerConfig {
    /// Consecutive failures that open the circuit.
    pub failure_threshold: u32,
    /// Consecutive half-open successes that close the circuit.
    pub success_threshold: u32,
    /// Time the circuit stays open before probing.
    pub open_duration_seconds: u64,
    /// Maximum concurrent probe calls while half-open.
    pub half_open_max_calls: u32,
}

impl Default for CircuitBreakerConfig {
    fn default() -> Self {
        Self {
            failure_threshold: 5,
            success_threshold: 2,
            open_duration_seconds: 30,
            half_open_max_calls: 1,
        }
    }
}

/// What to do with still-running execution processes at shutdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessShutdownPolicy {
    /// Terminate processes.
    #[default]
    Terminate,
    /// Detach and leave them running, where the backend supports it.
    Detach,
}

/// Shutdown deadlines (`[shutdown]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShutdownConfig {
    /// Hard upper bound for the whole daemon shutdown.
    pub deadline_seconds: u64,
    /// Time allowed for client connections and subscriptions to drain.
    pub connection_drain_seconds: u64,
    /// Policy for processes still running when the deadline is reached.
    pub process_policy: ProcessShutdownPolicy,
}

impl Default for ShutdownConfig {
    fn default() -> Self {
        Self {
            deadline_seconds: 60,
            connection_drain_seconds: 10,
            process_policy: ProcessShutdownPolicy::Terminate,
        }
    }
}

/// Terminal UI preferences (`[tui]`).
///
/// Every value is optional: an unset key keeps the TUI's own default. Ranges
/// and identifiers (theme ids, segment ids, command ids, chords) are checked
/// by the TUI, which reports a problem and falls back to the default instead
/// of refusing to start; `craft` prints those problems before it opens the
/// interface. The meaning of each key is documented in
/// `docs/tui/configuration.md`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TuiSettings {
    /// Theme id: `dark`, `light`, `high-contrast`, `monochrome` or the id of
    /// one of `themes`.
    pub theme: Option<String>,
    /// Motion: `full`, `reduced` or `off`.
    pub animations: Option<String>,
    /// At most `reduced` motion.
    pub reduced_motion: Option<bool>,
    /// Mouse reporting (wheel scrolling).
    pub mouse: Option<bool>,
    /// Ring the bell on warnings and errors.
    pub bell: Option<bool>,
    /// Status-line segment ids, in order of priority.
    pub status_line: Option<Vec<String>>,
    /// Route shown at start-up.
    pub default_screen: Option<String>,
    /// Force ASCII (`true`) or Unicode (`false`) glyphs.
    pub ascii: Option<bool>,
    /// Force colour on or off.
    pub color: Option<bool>,
    /// Seconds an information notification stays visible (1 to 60).
    pub toast_secs: Option<u32>,
    /// Seconds between background refreshes (1 to 3600).
    pub refresh_secs: Option<u32>,
    /// Render assistant messages as Markdown.
    pub markdown: Option<bool>,
    /// Highlight fenced code blocks.
    pub syntax_highlighting: Option<bool>,
    /// Show tool output expanded.
    pub expand_tool_output: Option<bool>,
    /// Output lines of a collapsed tool result (1 to 50).
    pub tool_preview_lines: Option<u16>,
    /// Widest text column of the transcript (40 to 400).
    pub text_measure: Option<u16>,
    /// Most rows the composer may take (1 to 50).
    pub composer_max_rows: Option<u16>,
    /// Pastes with more lines than this are collapsed (1 to 1000).
    pub paste_collapse_lines: Option<u16>,
    /// Use the alternate screen.
    pub alternate_screen: Option<bool>,
    /// Ask the terminal for distinct modified keys (kitty protocol).
    pub keyboard_enhancement: Option<bool>,
    /// Composer editing: `normal` (readline keys) or `vim`.
    pub editor_mode: Option<String>,
    /// `Left` twice on an empty composer leaves to the agent hub.
    pub left_opens_hub: Option<bool>,
    /// Seconds between two polls of the agent hub while it is visible
    /// (1 to 60).
    pub hub_refresh_secs: Option<u32>,
    /// Session ids pinned in the agent hub at start-up.
    pub hub_pins: Vec<String>,
    /// Keybinding overrides (`[[tui.keybindings]]`).
    pub keybindings: Vec<TuiKeybinding>,
    /// Custom themes (`[[tui.themes]]`).
    pub themes: Vec<TuiTheme>,
}

/// One keybinding override (`[[tui.keybindings]]`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TuiKeybinding {
    /// `global`, `screen:<route>` or `component:<name>`.
    pub scope: String,
    /// Key chord, for example `ctrl+enter`.
    pub chord: String,
    /// Command id, or `none` to remove the binding.
    pub command: String,
}

/// One custom theme (`[[tui.themes]]`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TuiTheme {
    /// Id of the new theme.
    pub id: String,
    /// Built-in theme to start from (default `dark`).
    pub base: Option<String>,
    /// Token overrides, for example `accent = "fg=#ff8800 bold"`.
    pub tokens: BTreeMap<String, String>,
}

/// File snapshots for checkpoints and rewind (`[checkpoints]`, ADR 0021).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CheckpointsConfig {
    /// Record pre-images before file-mutating tool calls.
    pub enabled: bool,
    /// Files larger than this are recorded as not restorable.
    pub max_file_bytes: u64,
    /// Keep the snapshots of at most this many turns per session.
    pub keep_turns: u32,
    /// Keep at most this many pre-image bytes per session.
    pub max_session_bytes: u64,
    /// Record binary files as not restorable instead of storing them.
    pub skip_binary: bool,
    /// Directory names whose contents are never snapshotted.
    pub ignored_dirs: Vec<String>,
}

impl Default for CheckpointsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_file_bytes: 4 * 1024 * 1024,
            keep_turns: 100,
            max_session_bytes: 256 * 1024 * 1024,
            skip_binary: false,
            ignored_dirs: vec![".git".to_owned()],
        }
    }
}

/// Agent and session messaging guards (`[messaging]`, WP11). Resource
/// guards only: they apply equally to every session and never narrow what a
/// session may do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MessagingConfig {
    /// Largest message body in bytes (at most 262144).
    pub max_body_bytes: u64,
    /// Messages one sender may send per `rate_window_secs` (0 = no limit).
    pub rate_limit: u32,
    /// Window of the rate limit, in seconds.
    pub rate_window_secs: u64,
    /// The same body from one sender to one recipient within this many
    /// seconds is refused as a duplicate (0 = off).
    pub duplicate_window_secs: u64,
    /// Longest agent-to-agent chain without user input.
    pub max_hops: u32,
    /// Most unread messages one recipient holds.
    pub queue_cap: u32,
    /// Lifetime of a `notify_when_idle` subscription, in seconds.
    pub idle_watch_ttl_secs: u64,
    /// Most pending idle subscriptions on one watched session.
    pub max_idle_watches: u32,
}

impl Default for MessagingConfig {
    fn default() -> Self {
        Self {
            max_body_bytes: 64 * 1024,
            rate_limit: 30,
            rate_window_secs: 60,
            duplicate_window_secs: 10,
            max_hops: 20,
            queue_cap: 50,
            idle_watch_ttl_secs: 12 * 60 * 60,
            max_idle_watches: 32,
        }
    }
}

/// Which project instruction file names are read (`instructions.sources`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstructionSources {
    /// `AGENTS.md`, `CLAUDE.md`, `.claude/CLAUDE.md` and
    /// `.craft/instructions.md`, every one that exists. Default.
    #[default]
    All,
    /// Claude Code's default: `AGENTS.md` only when no `CLAUDE.md`,
    /// `.claude/CLAUDE.md` or `CLAUDE.local.md` exists.
    ClaudeMdOrAgentsMd,
    /// Never `AGENTS.md`.
    ClaudeMd,
    /// Managed files only.
    ManagedOnly,
}

/// Instruction memory (`[instructions]`, docs/architecture/memory.md).
///
/// Operator settings only: the loader refuses this section in project and
/// workspace layers, so a repository cannot widen what is loaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InstructionsConfig {
    /// Load instruction files into the model context at all.
    pub enabled: bool,
    /// Which project file names are read.
    pub sources: InstructionSources,
    /// Glob patterns over absolute paths of files never to load (managed
    /// files cannot be excluded).
    pub exclude: Vec<String>,
    /// A file above this size is skipped (`too_large`).
    pub max_file_bytes: u64,
    /// On-demand files (nested instruction files, path rules) are cut to
    /// this many characters.
    pub on_demand_max_chars: u64,
    /// Byte budget of all instruction text of one request.
    pub max_total_bytes: u64,
    /// Managed (administrator) instruction files, absolute. Empty: the
    /// platform defaults (`/etc/craft/instructions.md`,
    /// `/etc/claude-code/CLAUDE.md`; on macOS
    /// `/Library/Application Support/ClaudeCode/CLAUDE.md`).
    pub managed_files: Vec<String>,
}

impl Default for InstructionsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            sources: InstructionSources::All,
            exclude: Vec::new(),
            max_file_bytes: 4 * 1024 * 1024,
            on_demand_max_chars: 40_000,
            max_total_bytes: 192 * 1024,
            managed_files: Vec::new(),
        }
    }
}

impl CraftConfig {
    /// Serialises the configuration to TOML. Unset optional values are omitted.
    pub fn to_toml_string(&self) -> Result<String, toml::ser::Error> {
        toml::to_string_pretty(self)
    }
}
