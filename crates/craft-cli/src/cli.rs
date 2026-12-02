//! The command-line argument model (clap derive).
//!
//! This module only *describes* the interface; nothing here performs I/O.
//! Every command and argument carries help text (checked by a test), and the
//! tree is the single source for `craft completions`.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

/// `craft`: command-line client of the craft coding-agent daemon.
#[derive(Debug, Parser)]
#[command(
    name = "craft",
    version,
    about = "Command-line client of the craft coding-agent daemon",
    long_about = "craft talks to the craft daemon over its public protocol (the same one every \
                  other client uses). Run without a command to open the terminal UI; \
                  `craft -p \"<prompt>\"` runs one headless turn and prints the answer.\n\n\
                  Exit codes: 0 ok, 1 error, 2 usage, 3 daemon unreachable, 4 authentication, \
                  5 not found, 6 conflict, 7 unsupported, 8 timeout, 10 turn failed, \
                  11 approval required, 12 max turns reached, 130 interrupted.",
    propagate_version = true,
    arg_required_else_help = false
)]
pub struct Cli {
    /// Flags accepted by every command.
    #[command(flatten)]
    pub global: GlobalArgs,
    /// Launch flags: headless print mode and opening a session at start-up.
    #[command(flatten)]
    pub launch: LaunchArgs,
    /// The command; none opens the terminal UI (or, with `-p`, runs one headless turn).
    #[command(subcommand)]
    pub command: Option<Command>,
}

/// Output formats of `craft -p`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum OutputFormatArg {
    /// The final assistant text only
    #[default]
    Text,
    /// One JSON result object
    Json,
    /// Newline-delimited JSON events, ending with the result object
    StreamJson,
}

/// Input formats of `craft -p`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum InputFormatArg {
    /// The prompt argument and/or standard input as one message
    #[default]
    Text,
    /// Newline-delimited JSON user messages on standard input, one turn each
    StreamJson,
}

/// Permission modes of `craft -p` (Claude Code names).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum PermissionModeArg {
    /// Requests that need a person fail the run (exit 11)
    #[default]
    #[value(name = "default")]
    Default,
    /// File reads and writes are approved; anything else fails the run
    #[value(name = "acceptEdits", alias = "accept-edits")]
    AcceptEdits,
    /// Every approval request is approved
    #[value(name = "bypassPermissions", alias = "bypass-permissions")]
    BypassPermissions,
    /// Requests that need a person are rejected and the turn continues
    #[value(name = "dontAsk", alias = "dont-ask")]
    DontAsk,
    /// Read-only planning (needs daemon approval modes; not available yet)
    #[value(name = "plan")]
    Plan,
}

impl PermissionModeArg {
    /// The name used on the command line and in `craft -p` output.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::AcceptEdits => "acceptEdits",
            Self::BypassPermissions => "bypassPermissions",
            Self::DontAsk => "dontAsk",
            Self::Plan => "plan",
        }
    }
}

/// Flags of the bare `craft` invocation: headless print mode (`-p`) and
/// opening a session at start-up (`--continue`, `--resume`). They are not
/// accepted after a subcommand.
#[derive(Debug, Clone, Default, Args)]
pub struct LaunchArgs {
    /// Run one headless turn: send the prompt, print the answer, exit
    #[arg(short = 'p', long = "print")]
    pub print: bool,
    /// The prompt (with -p). Piped standard input is prepended to it
    #[arg(value_name = "PROMPT", requires = "print")]
    pub prompt: Option<String>,
    /// Output format of -p
    #[arg(long, value_enum, value_name = "FORMAT", requires = "print")]
    pub output_format: Option<OutputFormatArg>,
    /// Input format of -p (stream-json: one user message per stdin line)
    #[arg(long, value_enum, value_name = "FORMAT", requires = "print")]
    pub input_format: Option<InputFormatArg>,
    /// With --output-format stream-json: also emit partial text deltas
    #[arg(long, requires = "print")]
    pub include_partial_messages: bool,
    /// Continue the most recent session of the current directory's workspace
    #[arg(short = 'c', long = "continue", conflicts_with = "resume")]
    pub continue_session: bool,
    /// Resume a session by id; without an id the TUI opens its session picker
    #[arg(short = 'r', long, value_name = "SESSION_ID", num_args = 0..=1, default_missing_value = "")]
    pub resume: Option<String>,
    /// Model for the session (new sessions; a resumed session is switched to it)
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,
    /// How -p answers approval requests
    #[arg(long, value_enum, value_name = "MODE", requires = "print")]
    pub permission_mode: Option<PermissionModeArg>,
    /// Tools approved without asking during -p (repeatable or comma separated)
    #[arg(
        long = "allowedTools",
        alias = "allowed-tools",
        value_name = "TOOLS",
        requires = "print"
    )]
    pub allowed_tools: Vec<String>,
    /// Tools removed from the session (repeatable or comma separated)
    #[arg(
        long = "disallowedTools",
        alias = "disallowed-tools",
        value_name = "TOOLS"
    )]
    pub disallowed_tools: Vec<String>,
    /// Only these tools are available to the session (repeatable or comma separated)
    #[arg(long = "tools", value_name = "TOOLS")]
    pub tools: Vec<String>,
    /// Stop -p after this many model round trips (exit 12)
    #[arg(long, value_name = "N", requires = "print")]
    pub max_turns: Option<u32>,
    /// Extra system instructions for a new session (needs daemon support)
    #[arg(long, value_name = "TEXT", requires = "print")]
    pub append_system_prompt: Option<String>,
    /// Use this workspace (wks_...) instead of the current directory's
    #[arg(long, value_name = "ID")]
    pub workspace: Option<String>,
    /// Never start the daemon automatically for -p
    #[arg(long, requires = "print")]
    pub no_autostart: bool,
}

impl LaunchArgs {
    /// True when any launch flag was given (a subcommand then is an error).
    #[must_use]
    pub fn any(&self) -> bool {
        self.print
            || self.prompt.is_some()
            || self.continue_session
            || self.resume.is_some()
            || self.model.is_some()
            || !self.disallowed_tools.is_empty()
            || !self.tools.is_empty()
            || self.workspace.is_some()
    }

    /// The `--resume` id, `None` when the flag was given without one.
    #[must_use]
    pub fn resume_id(&self) -> Option<&str> {
        self.resume.as_deref().filter(|id| !id.is_empty())
    }
}

/// Flags accepted by every command.
#[derive(Debug, Clone, Default, Args)]
pub struct GlobalArgs {
    /// Use this configuration file instead of the user configuration file
    #[arg(long, global = true, value_name = "FILE")]
    pub config: Option<PathBuf>,
    /// Log filter for the client's own diagnostics on stderr (e.g. `debug`)
    #[arg(long, global = true, value_name = "LEVEL")]
    pub log_level: Option<String>,
    /// Machine-readable output: one JSON document, or NDJSON for streams
    #[arg(long, global = true)]
    pub json: bool,
    /// Suppress informational messages (results and errors are still printed)
    #[arg(long, short = 'q', global = true)]
    pub quiet: bool,
    /// Never use ANSI colors (also honoured: the NO_COLOR environment variable)
    #[arg(long, global = true)]
    pub no_color: bool,
    /// Deadline of each request to the daemon, in seconds
    #[arg(long, global = true, value_name = "SECONDS")]
    pub timeout: Option<u64>,
    /// Daemon unix socket to connect to (default: config, then the runtime directory)
    #[arg(long, global = true, value_name = "PATH", conflicts_with = "url")]
    pub socket: Option<PathBuf>,
    /// Daemon URL to connect to (ws://, wss://, http://, unix://)
    #[arg(long, global = true, value_name = "URL")]
    pub url: Option<String>,
    /// File holding the API token (the token itself is never a command-line argument)
    #[arg(long, global = true, value_name = "FILE")]
    pub token_file: Option<PathBuf>,
}

/// Top-level commands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Show the client version and, if a daemon is reachable, the server version
    Version,
    /// Open the terminal UI on the agent hub: every session at a glance
    Agents,
    /// Create the configuration, data and runtime directories and a default config file
    Init(InitArgs),
    /// Check the local installation and the daemon; exits non-zero on failures
    Doctor(DoctorArgs),
    /// Run the daemon's diagnostics, or export a diagnostic bundle
    Diagnostics(DiagnosticsArgs),
    /// Start, stop and inspect the local daemon process
    Daemon {
        /// Daemon management command.
        #[command(subcommand)]
        command: DaemonCommand,
    },
    /// Manage projects
    Project {
        /// Project command.
        #[command(subcommand)]
        command: ProjectCommand,
    },
    /// Manage workspaces
    Workspace {
        /// Workspace command.
        #[command(subcommand)]
        command: WorkspaceCommand,
    },
    /// Create, inspect, follow and control sessions
    Session {
        /// Session command.
        #[command(subcommand)]
        command: SessionCommand,
    },
    /// Start, inspect and control turns
    Turn {
        /// Turn command.
        #[command(subcommand)]
        command: TurnCommand,
    },
    /// Inspect delegated (child) agents
    Agent {
        /// Agent command.
        #[command(subcommand)]
        command: AgentCommand,
    },
    /// Inspect managed processes and their logs
    Process {
        /// Process command.
        #[command(subcommand)]
        command: ProcessCommand,
    },
    /// List and decide approval requests
    Permission {
        /// Permission command.
        #[command(subcommand)]
        command: PermissionCommand,
    },
    /// List model providers known to the daemon
    Provider {
        /// Provider command.
        #[command(subcommand)]
        command: ProviderCommand,
    },
    /// List models offered by the configured providers
    Model {
        /// Model command.
        #[command(subcommand)]
        command: ModelCommand,
    },
    /// List, show, save, edit and transfer agentic memory, and show resolved instruction files
    Memory {
        /// Memory command.
        #[command(subcommand)]
        command: MemoryCommand,
    },
    /// Show, validate and migrate configuration (works without a daemon)
    Config {
        /// Config command.
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Inspect executions and their timelines
    Execution {
        /// Execution command.
        #[command(subcommand)]
        command: ExecutionCommand,
    },
    /// Create and run replays of recorded executions
    Replay {
        /// Replay command.
        #[command(subcommand)]
        command: ReplayCommand,
    },
    /// Print a shell completion script to stdout
    Completions {
        /// Shell to generate the script for
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
}

/// `craft init`.
#[derive(Debug, Clone, Default, Args)]
pub struct InitArgs {
    /// Only report what would be created
    #[arg(long)]
    pub dry_run: bool,
}

/// `craft doctor`.
#[derive(Debug, Clone, Default, Args)]
pub struct DoctorArgs {
    /// Skip the checks that need a running daemon
    #[arg(long)]
    pub local: bool,
    /// Treat warnings as failures
    #[arg(long)]
    pub strict: bool,
}

/// `craft diagnostics`.
#[derive(Debug, Args)]
pub struct DiagnosticsArgs {
    /// Area to diagnose; none runs every area.
    #[command(subcommand)]
    pub command: Option<DiagnosticsCommand>,
}

/// `craft diagnostics <area>`.
#[derive(Debug, Subcommand)]
pub enum DiagnosticsCommand {
    /// Session state consistency
    Sessions,
    /// Workers, leases and heartbeats
    Workers,
    /// Database and migrations
    Database,
    /// Event store and delivery backlog
    Events,
    /// Managed and orphaned processes
    Processes,
    /// Provider configuration and reachability
    Providers,
    /// MCP servers
    Mcp,
    /// Diagnose one session
    Session {
        /// Session id (ses_...)
        session_id: String,
    },
    /// Export a diagnostic bundle of a session (sanitized unless --include-raw)
    Export(DiagnosticsExportArgs),
}

/// `craft diagnostics export`.
#[derive(Debug, Clone, Args)]
pub struct DiagnosticsExportArgs {
    /// Session id (ses_...)
    pub session_id: String,
    /// Write the bundle to this file (otherwise only the bundle reference is printed)
    #[arg(long, value_name = "FILE")]
    pub out: Option<PathBuf>,
    /// Include raw provider and tool payloads (needs --reason and an authorized principal)
    #[arg(long, requires = "reason")]
    pub include_raw: bool,
    /// Why raw payloads are needed (recorded in the audit trail)
    #[arg(long, value_name = "TEXT")]
    pub reason: Option<String>,
    /// Restrict the bundle to one execution (exn_...)
    #[arg(long, value_name = "ID")]
    pub execution: Option<String>,
    /// Bundle format
    #[arg(long, value_enum)]
    pub format: Option<ExportFormatArg>,
}

/// Diagnostic bundle formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ExportFormatArg {
    /// One JSON document
    Json,
    /// Newline-delimited JSON
    Ndjson,
}

impl ExportFormatArg {
    /// The protocol wire name.
    #[must_use]
    pub fn wire(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Ndjson => "ndjson",
        }
    }
}

/// `craft daemon ...` (direct mode: process management, never agent work).
#[derive(Debug, Subcommand)]
pub enum DaemonCommand {
    /// Start the daemon (in the background unless --foreground)
    Start(DaemonStartArgs),
    /// Stop the daemon gracefully
    Stop(DaemonStopArgs),
    /// Stop, then start the daemon
    Restart(DaemonRestartArgs),
    /// Show whether the daemon runs, its pid, uptime, version and socket
    Status,
    /// Print the daemon log file
    Logs(DaemonLogsArgs),
    /// Install a per-user service (systemd user unit or launchd agent); never starts it
    Install(DaemonInstallArgs),
    /// Remove the per-user service definition; never stops a running daemon
    Uninstall(DaemonInstallArgs),
}

/// How the daemon executable is found and launched.
#[derive(Debug, Clone, Default, Args)]
pub struct DaemonLaunchArgs {
    /// Daemon executable (default: $CRAFT_DAEMON_BIN, then `craft-daemon` next to craft, then PATH)
    #[arg(long, value_name = "PATH")]
    pub daemon_bin: Option<PathBuf>,
    /// Seconds to wait for the daemon to answer `system.health`
    #[arg(long, value_name = "SECONDS", default_value_t = 30)]
    pub wait_timeout: u64,
    /// Extra arguments passed to the daemon executable (after `--`)
    #[arg(last = true, value_name = "DAEMON_ARGS")]
    pub daemon_args: Vec<String>,
}

/// `craft daemon start`.
#[derive(Debug, Clone, Default, Args)]
pub struct DaemonStartArgs {
    /// Stay attached: run the daemon as a child and stream its output
    #[arg(long)]
    pub foreground: bool,
    /// Launch options.
    #[command(flatten)]
    pub launch: DaemonLaunchArgs,
}

/// `craft daemon stop`.
#[derive(Debug, Clone, Args)]
pub struct DaemonStopArgs {
    /// Seconds to wait at each stage (graceful shutdown, then SIGTERM)
    #[arg(long, value_name = "SECONDS", default_value_t = 30)]
    pub stop_timeout: u64,
    /// Send SIGKILL if the daemon ignores the graceful request and SIGTERM
    #[arg(long)]
    pub force: bool,
}

impl Default for DaemonStopArgs {
    fn default() -> Self {
        Self {
            stop_timeout: 30,
            force: false,
        }
    }
}

/// `craft daemon restart`.
#[derive(Debug, Clone, Default, Args)]
pub struct DaemonRestartArgs {
    /// Stop options.
    #[command(flatten)]
    pub stop: DaemonStopArgs,
    /// Launch options.
    #[command(flatten)]
    pub launch: DaemonLaunchArgs,
}

/// `craft daemon logs`.
#[derive(Debug, Clone, Args)]
pub struct DaemonLogsArgs {
    /// Number of trailing lines to print
    #[arg(long, short = 'n', value_name = "N", default_value_t = 100)]
    pub lines: usize,
    /// Keep printing lines as they are appended (until Ctrl-C)
    #[arg(long, short = 'f')]
    pub follow: bool,
}

/// `craft daemon install` / `uninstall`.
#[derive(Debug, Clone, Default, Args)]
pub struct DaemonInstallArgs {
    /// Print the service definition and the target path without writing anything
    #[arg(long)]
    pub dry_run: bool,
    /// Daemon executable recorded in the service definition
    #[arg(long, value_name = "PATH")]
    pub daemon_bin: Option<PathBuf>,
}

/// Cursor pagination shared by the list commands.
#[derive(Debug, Clone, Default, Args)]
pub struct PageArgs {
    /// Maximum number of rows (the server clamps it)
    #[arg(long, value_name = "N")]
    pub limit: Option<u32>,
    /// Opaque cursor printed by the previous page
    #[arg(long, value_name = "CURSOR")]
    pub cursor: Option<String>,
}

/// `craft project ...`.
#[derive(Debug, Subcommand)]
pub enum ProjectCommand {
    /// Create a project
    Create {
        /// Project name
        name: String,
        /// Free-form description
        #[arg(long)]
        description: Option<String>,
        /// Repository URL
        #[arg(long, value_name = "URL")]
        repository_url: Option<String>,
        /// Default branch
        #[arg(long, value_name = "BRANCH")]
        default_branch: Option<String>,
    },
    /// List projects
    List {
        /// Pagination.
        #[command(flatten)]
        page: PageArgs,
    },
    /// Show one project
    Inspect {
        /// Project id (prj_...)
        project_id: String,
    },
}

/// Workspace kinds accepted by `craft workspace create`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum WorkspaceKindArg {
    /// A plain local directory
    LocalDirectory,
    /// A git worktree
    GitWorktree,
    /// A container
    Container,
    /// A remote machine
    Remote,
    /// A cloud workspace
    Cloud,
}

impl WorkspaceKindArg {
    /// The protocol wire name.
    #[must_use]
    pub fn wire(self) -> &'static str {
        match self {
            Self::LocalDirectory => "local_directory",
            Self::GitWorktree => "git_worktree",
            Self::Container => "container",
            Self::Remote => "remote",
            Self::Cloud => "cloud",
        }
    }
}

/// `craft workspace ...`.
#[derive(Debug, Subcommand)]
pub enum WorkspaceCommand {
    /// Create a workspace in a project
    Create {
        /// Owning project id (prj_...)
        #[arg(long, value_name = "ID")]
        project: String,
        /// Workspace name
        #[arg(long)]
        name: String,
        /// Working directory (as seen by the daemon)
        #[arg(long, value_name = "DIR")]
        dir: String,
        /// Workspace kind
        #[arg(long, value_enum)]
        kind: Option<WorkspaceKindArg>,
        /// Git branch
        #[arg(long, value_name = "BRANCH")]
        branch: Option<String>,
    },
    /// List workspaces
    List {
        /// Only workspaces of this project (prj_...)
        #[arg(long, value_name = "ID")]
        project: Option<String>,
        /// Pagination.
        #[command(flatten)]
        page: PageArgs,
    },
    /// Show one workspace
    Inspect {
        /// Workspace id (wks_...)
        workspace_id: String,
    },
}

/// Execution modes accepted by `craft session create`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ExecutionModeArg {
    /// Runs while a client drives it
    Foreground,
    /// Keeps running with no client attached
    Background,
    /// Runs on a schedule
    Scheduled,
}

impl ExecutionModeArg {
    /// The protocol wire name.
    #[must_use]
    pub fn wire(self) -> &'static str {
        match self {
            Self::Foreground => "foreground",
            Self::Background => "background",
            Self::Scheduled => "scheduled",
        }
    }
}

/// Access levels accepted by `craft session attach`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AccessLevelArg {
    /// Read-only
    Observer,
    /// May send input
    Editor,
    /// May decide approvals
    Approver,
    /// Full control
    Owner,
}

impl AccessLevelArg {
    /// The protocol wire name.
    #[must_use]
    pub fn wire(self) -> &'static str {
        match self {
            Self::Observer => "observer",
            Self::Editor => "editor",
            Self::Approver => "approver",
            Self::Owner => "owner",
        }
    }
}

/// Input of a new turn (`craft session send`, `craft turn start`).
#[derive(Debug, Clone, Default, Args)]
pub struct SendArgs {
    /// Session id (ses_...)
    pub session_id: String,
    /// The message text (omit and pass --stdin to read it from standard input)
    #[arg(required_unless_present = "stdin")]
    pub text: Option<String>,
    /// Read the message text from standard input
    #[arg(long, conflicts_with = "text")]
    pub stdin: bool,
    /// Idempotency key; repeating the command with the same key never starts a second turn
    #[arg(long, value_name = "KEY")]
    pub idempotency_key: Option<String>,
    /// Queue the turn if the session is busy instead of failing with a conflict
    #[arg(long)]
    pub queue: bool,
    /// Wait until the turn reaches a final state, streaming its events
    #[arg(long)]
    pub wait: bool,
    /// Give up waiting after this many seconds (the turn keeps running)
    #[arg(long, value_name = "SECONDS", requires = "wait")]
    pub wait_timeout: Option<u64>,
}

/// `craft session ...`.
#[derive(Debug, Subcommand)]
pub enum SessionCommand {
    /// Create a session
    Create {
        /// Title
        #[arg(long)]
        title: Option<String>,
        /// Project id (prj_...)
        #[arg(long, value_name = "ID")]
        project: Option<String>,
        /// Workspace id (wks_...)
        #[arg(long, value_name = "ID")]
        workspace: Option<String>,
        /// Execution mode
        #[arg(long, value_enum)]
        mode: Option<ExecutionModeArg>,
        /// Provider name
        #[arg(long)]
        provider: Option<String>,
        /// Model name
        #[arg(long)]
        model: Option<String>,
        /// Tag (repeatable)
        #[arg(long = "tag", value_name = "TAG")]
        tags: Vec<String>,
        /// Initial instructions for the agent
        #[arg(long, value_name = "TEXT")]
        instructions: Option<String>,
    },
    /// List sessions
    List {
        /// Only these statuses (repeatable), e.g. running
        #[arg(long = "status", value_name = "STATUS")]
        status: Vec<String>,
        /// Only sessions of this project (prj_...)
        #[arg(long, value_name = "ID")]
        project: Option<String>,
        /// Only sessions of this workspace (wks_...)
        #[arg(long, value_name = "ID")]
        workspace: Option<String>,
        /// Include archived sessions
        #[arg(long)]
        archived: bool,
        /// Pagination.
        #[command(flatten)]
        page: PageArgs,
    },
    /// Show a session: status, active turn, runtime, child agents, pending approvals, recent events
    Inspect {
        /// Session id (ses_...)
        session_id: String,
        /// Number of recent events to include
        #[arg(long, value_name = "N", default_value_t = 10)]
        events: u32,
    },
    /// Stream the session's events to stdout; Ctrl-C detaches and leaves the session running
    Attach {
        /// Session id (ses_...)
        session_id: String,
        /// Replay events after this sequence (default: 0, or the head with --follow)
        #[arg(long, value_name = "SEQ")]
        after: Option<u64>,
        /// Keep streaming live events after the replay (until Ctrl-C)
        #[arg(long, short = 'f')]
        follow: bool,
        /// Only these event types (repeatable; `turn.*` patterns allowed)
        #[arg(long = "type", value_name = "TYPE")]
        types: Vec<String>,
        /// Access level of the attachment
        #[arg(long, value_enum, default_value = "observer")]
        access: AccessLevelArg,
    },
    /// Resume an interrupted or recovering session
    Resume {
        /// Session id (ses_...)
        session_id: String,
    },
    /// Fork a session into a new one
    Fork {
        /// Session id (ses_...)
        session_id: String,
        /// Title of the fork
        #[arg(long)]
        title: Option<String>,
        /// Fork at this turn (trn_...) instead of the whole history
        #[arg(long, value_name = "ID", conflicts_with = "checkpoint")]
        turn: Option<String>,
        /// Fork at this checkpoint (chk_...)
        #[arg(long, value_name = "ID")]
        checkpoint: Option<String>,
        /// Give the fork its own git worktree
        #[arg(long)]
        new_worktree: bool,
        /// Branch name for the fork's worktree
        #[arg(long, value_name = "BRANCH")]
        branch: Option<String>,
    },
    /// Archive a session
    Archive {
        /// Session id (ses_...)
        session_id: String,
    },
    /// Restore an archived session
    Unarchive {
        /// Session id (ses_...)
        session_id: String,
    },
    /// Interrupt the active turn; the session stays resumable
    Interrupt {
        /// Session id (ses_...)
        session_id: String,
        /// Why (recorded with the interruption)
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
    },
    /// Cancel the active and queued turns
    Cancel {
        /// Session id (ses_...)
        session_id: String,
        /// Why (recorded with the cancellation)
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
    },
    /// Terminate the session's runtime
    Terminate {
        /// Session id (ses_...)
        session_id: String,
        /// Do not wait for a graceful stop
        #[arg(long)]
        force: bool,
        /// Also stop the processes the session started
        #[arg(long)]
        stop_processes: bool,
    },
    /// Print the conversation transcript
    Transcript {
        /// Session id (ses_...)
        session_id: String,
        /// Start at the newest entries
        #[arg(long, conflicts_with = "after")]
        latest: bool,
        /// Entries after this event sequence
        #[arg(long, value_name = "SEQ")]
        after: Option<u64>,
        /// Number of entries
        #[arg(long, value_name = "N")]
        window: Option<u32>,
        /// Include the transcripts of child agents
        #[arg(long)]
        include_child_agents: bool,
        /// Opaque cursor printed by the previous page
        #[arg(long, value_name = "CURSOR")]
        cursor: Option<String>,
    },
    /// List the session's durable events (use `attach` to stream them)
    Events {
        /// Session id (ses_...)
        session_id: String,
        /// Only these event types (repeatable; `turn.*` patterns allowed)
        #[arg(long = "type", value_name = "TYPE")]
        types: Vec<String>,
        /// Oldest first (default: newest first)
        #[arg(long)]
        oldest_first: bool,
        /// Pagination.
        #[command(flatten)]
        page: PageArgs,
    },
    /// Show the session and its child sessions as a tree
    Tree {
        /// Session id (ses_...)
        session_id: String,
        /// Maximum depth
        #[arg(long, value_name = "N")]
        max_depth: Option<u32>,
    },
    /// Send a message: starts a turn (`turn.start`) with an idempotency key
    Send(SendArgs),
}

/// `craft turn ...`.
#[derive(Debug, Subcommand)]
pub enum TurnCommand {
    /// Start a turn in a session (same as `craft session send`)
    Start(SendArgs),
    /// List the turns of a session
    List {
        /// Session id (ses_...)
        session_id: String,
        /// Only these statuses (repeatable), e.g. running
        #[arg(long = "status", value_name = "STATUS")]
        status: Vec<String>,
        /// Pagination.
        #[command(flatten)]
        page: PageArgs,
    },
    /// Show one turn
    Inspect {
        /// Turn id (trn_...)
        turn_id: String,
    },
    /// Interrupt a running turn
    Interrupt {
        /// Turn id (trn_...)
        turn_id: String,
        /// Why (recorded with the interruption)
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
    },
    /// Cancel a pending, queued or running turn
    Cancel {
        /// Turn id (trn_...)
        turn_id: String,
        /// Why (recorded with the cancellation)
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
    },
    /// Send guidance to a running turn without starting a new one
    Steer {
        /// Turn id (trn_...)
        turn_id: String,
        /// The guidance text
        text: String,
    },
}

/// `craft agent ...`.
#[derive(Debug, Subcommand)]
pub enum AgentCommand {
    /// List the agents delegated by a session
    List {
        /// Parent session id (ses_...)
        session_id: String,
        /// Include the agents of child sessions
        #[arg(long)]
        recursive: bool,
        /// Pagination.
        #[command(flatten)]
        page: PageArgs,
    },
    /// Show one delegated agent with its recent activity and pending approvals
    Inspect {
        /// Delegation id (dlg_...)
        delegation_id: String,
    },
}

/// Log streams of a managed process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum LogStreamArg {
    /// Standard output
    Stdout,
    /// Standard error
    Stderr,
    /// Both, interleaved
    Combined,
}

impl LogStreamArg {
    /// The protocol wire name.
    #[must_use]
    pub fn wire(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
            Self::Combined => "combined",
        }
    }
}

/// `craft process ...`.
#[derive(Debug, Subcommand)]
pub enum ProcessCommand {
    /// List the managed processes of a session
    List {
        /// Session id (ses_...)
        session_id: String,
        /// Pagination.
        #[command(flatten)]
        page: PageArgs,
    },
    /// Show one managed process
    Inspect {
        /// Process id (prc_...)
        process_id: String,
    },
    /// Print the captured output of a managed process
    Logs {
        /// Process id (prc_...)
        process_id: String,
        /// Keep printing output until the process ends (or Ctrl-C)
        #[arg(long, short = 'f')]
        follow: bool,
        /// Which stream to read
        #[arg(long, value_enum)]
        stream: Option<LogStreamArg>,
        /// Start at this byte offset
        #[arg(long, value_name = "BYTES")]
        offset: Option<u64>,
    },
}

/// Scopes of an approval decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ApprovalScopeArg {
    /// This request only
    Once,
    /// Equivalent requests for the rest of the session
    Session,
    /// Equivalent requests in the workspace
    Workspace,
    /// Equivalent requests in the project
    Project,
}

impl ApprovalScopeArg {
    /// The protocol wire name.
    #[must_use]
    pub fn wire(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Session => "session",
            Self::Workspace => "workspace",
            Self::Project => "project",
        }
    }
}

/// `craft permission ...`.
#[derive(Debug, Subcommand)]
pub enum PermissionCommand {
    /// List approval requests (pending ones by default)
    List {
        /// Only requests of this session (ses_...)
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        /// Only these statuses (repeatable); default: pending
        #[arg(long = "status", value_name = "STATUS")]
        status: Vec<String>,
        /// Keep running and print requests as they appear or change (until Ctrl-C)
        #[arg(long, short = 'w')]
        watch: bool,
        /// Seconds between polls with --watch
        #[arg(long, value_name = "SECONDS", default_value_t = 2, requires = "watch")]
        interval: u64,
        /// Pagination.
        #[command(flatten)]
        page: PageArgs,
    },
    /// Approve a pending request
    Approve {
        /// Approval id (apr_...)
        approval_id: String,
        /// How far the approval reaches
        #[arg(long, value_enum)]
        scope: Option<ApprovalScopeArg>,
        /// Comment recorded with the decision
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
    },
    /// Reject a pending request
    Reject {
        /// Approval id (apr_...)
        approval_id: String,
        /// Comment recorded with the decision (shown to the agent)
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
    },
}

/// `craft provider ...`.
#[derive(Debug, Subcommand)]
pub enum ProviderCommand {
    /// List providers and whether they are configured
    List,
}

/// `craft model ...`.
#[derive(Debug, Subcommand)]
pub enum ModelCommand {
    /// List models
    List {
        /// Only models of this provider
        #[arg(long, value_name = "ID")]
        provider: Option<String>,
        /// Pagination.
        #[command(flatten)]
        page: PageArgs,
    },
}

/// Help shared by the memory commands about which scopes a context reaches.
const MEMORY_CONTEXT_HELP: &str = "Memory calls name a context: --session, --workspace or \
    --project (at most one). It decides which scopes are reachable: none reaches only your \
    `user` scope; --project adds `project`; --workspace adds `project` and `workspace`; \
    --session adds the session's project, workspace, the session and its ancestors.\n\n\
    An entry is addressed by its id (mem_...) or by its name; with a name, --scope picks the \
    scope kind when several scopes hold the same name. Memory text is untrusted (it may be \
    model-written): control characters are removed before it is printed.";

/// The context of a memory call (at most one of the three).
#[derive(Debug, Clone, Default, Args)]
#[group(multiple = false)]
pub struct MemoryContextArgs {
    /// Session context (ses_...): the user scope plus the session's project, workspace, itself and its ancestors
    #[arg(long, value_name = "ID")]
    pub session: Option<String>,
    /// Workspace context (wks_...): the user scope plus the workspace's project and the workspace
    #[arg(long, value_name = "ID")]
    pub workspace: Option<String>,
    /// Project context (prj_...): the user scope plus the project scope
    #[arg(long, value_name = "ID")]
    pub project: Option<String>,
}

/// Memory scope kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum MemoryScopeArg {
    /// The user, across projects
    User,
    /// Every session of the project
    Project,
    /// Sessions of one workspace
    Workspace,
    /// One session and its descendants
    Session,
    /// Sessions running one agent profile
    Agent,
}

impl MemoryScopeArg {
    /// The protocol wire name.
    #[must_use]
    pub fn wire(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
            Self::Workspace => "workspace",
            Self::Session => "session",
            Self::Agent => "agent",
        }
    }
}

/// Memory types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum MemoryTypeArg {
    /// About the user (role, expertise, preferences)
    User,
    /// Guidance the user gave about how to work
    Feedback,
    /// Facts about the project not derivable from the repository
    Project,
    /// Pointers to external resources
    Reference,
}

impl MemoryTypeArg {
    /// The protocol wire name.
    #[must_use]
    pub fn wire(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Feedback => "feedback",
            Self::Project => "project",
            Self::Reference => "reference",
        }
    }
}

/// Status filter of `craft memory list`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum MemoryStatusArg {
    /// Active entries
    #[default]
    Active,
    /// Deleted entries (tombstones; restorable)
    Deleted,
    /// Both
    Any,
}

impl MemoryStatusArg {
    /// The protocol wire name.
    #[must_use]
    pub fn wire(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Deleted => "deleted",
            Self::Any => "any",
        }
    }
}

/// What `craft memory import` does with a name that is already active.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum MemoryConflictArg {
    /// Keep the existing entry
    #[default]
    Skip,
    /// Overwrite its description and body
    Update,
}

impl MemoryConflictArg {
    /// The protocol wire name.
    #[must_use]
    pub fn wire(self) -> &'static str {
        match self {
            Self::Skip => "skip",
            Self::Update => "update",
        }
    }
}

/// `craft memory ...`.
#[derive(Debug, Subcommand)]
pub enum MemoryCommand {
    /// List memory entries (never their bodies)
    #[command(after_long_help = MEMORY_CONTEXT_HELP)]
    List {
        /// Context.
        #[command(flatten)]
        context: MemoryContextArgs,
        /// Only these scope kinds (repeatable)
        #[arg(long = "scope", value_enum, value_name = "KIND")]
        scopes: Vec<MemoryScopeArg>,
        /// Only these types (repeatable)
        #[arg(long = "type", value_enum, value_name = "TYPE")]
        types: Vec<MemoryTypeArg>,
        /// Which entries to list
        #[arg(long, value_enum, default_value = "active")]
        status: MemoryStatusArg,
        /// Pagination.
        #[command(flatten)]
        page: PageArgs,
    },
    /// Show one entry with its body (and with --history, its revisions)
    #[command(after_long_help = MEMORY_CONTEXT_HELP)]
    Show {
        /// Entry name or id (mem_...)
        target: String,
        /// Context.
        #[command(flatten)]
        context: MemoryContextArgs,
        /// With a name: the scope kind to look in
        #[arg(long, value_enum, value_name = "KIND")]
        scope: Option<MemoryScopeArg>,
        /// Show a past revision instead of the current one
        #[arg(long, value_name = "N")]
        revision: Option<u32>,
        /// Also list every revision (change, actor, taint, time)
        #[arg(long)]
        history: bool,
    },
    /// Save a new entry (the text comes from TEXT, --body, --file or --file -)
    #[command(after_long_help = MEMORY_CONTEXT_HELP)]
    Save {
        /// The body text
        #[arg(conflicts_with_all = ["body", "file"])]
        text: Option<String>,
        /// Context.
        #[command(flatten)]
        context: MemoryContextArgs,
        /// Slug name, [a-z0-9-]{1,64} (default: derived from the description or the text)
        #[arg(long)]
        name: Option<String>,
        /// Type
        #[arg(
            long = "type",
            value_enum,
            default_value = "project",
            value_name = "TYPE"
        )]
        memory_type: MemoryTypeArg,
        /// Scope kind (default: the server's, `user` for type user and `project` otherwise)
        #[arg(long, value_enum, value_name = "KIND")]
        scope: Option<MemoryScopeArg>,
        /// One-line hook shown in the index (default: the first line of the body)
        #[arg(long, value_name = "TEXT")]
        description: Option<String>,
        /// The body text
        #[arg(long, value_name = "TEXT", conflicts_with = "file")]
        body: Option<String>,
        /// Read the body from this file (`-`: standard input)
        #[arg(long, value_name = "FILE")]
        file: Option<PathBuf>,
    },
    /// Change an entry; without content flags, edit its body in $VISUAL or $EDITOR
    #[command(after_long_help = MEMORY_CONTEXT_HELP)]
    Edit {
        /// Entry name or id (mem_...)
        target: String,
        /// Context.
        #[command(flatten)]
        context: MemoryContextArgs,
        /// With a name: the scope kind to look in
        #[arg(long, value_enum, value_name = "KIND")]
        scope: Option<MemoryScopeArg>,
        /// New one-line description
        #[arg(long, value_name = "TEXT")]
        description: Option<String>,
        /// New body text (replaces it whole)
        #[arg(long, value_name = "TEXT", conflicts_with = "file")]
        body: Option<String>,
        /// Read the new body from this file (`-`: standard input)
        #[arg(long, value_name = "FILE")]
        file: Option<PathBuf>,
        /// New name
        #[arg(long, value_name = "NAME")]
        rename: Option<String>,
        /// Fail with a conflict unless the entry is at this revision
        #[arg(long, value_name = "N")]
        expected_revision: Option<u32>,
    },
    /// Delete an entry (a reversible tombstone; restore it with `craft memory restore`)
    #[command(after_long_help = MEMORY_CONTEXT_HELP)]
    Rm {
        /// Entry name or id (mem_...)
        target: String,
        /// Context.
        #[command(flatten)]
        context: MemoryContextArgs,
        /// With a name: the scope kind to look in
        #[arg(long, value_enum, value_name = "KIND")]
        scope: Option<MemoryScopeArg>,
        /// Why (kept in the history; one line, at most 200 characters)
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
    },
    /// Make the content of a past revision current again (undo, or undelete)
    #[command(after_long_help = MEMORY_CONTEXT_HELP)]
    Restore {
        /// Entry name or id (mem_...)
        target: String,
        /// Context.
        #[command(flatten)]
        context: MemoryContextArgs,
        /// With a name: the scope kind to look in
        #[arg(long, value_enum, value_name = "KIND")]
        scope: Option<MemoryScopeArg>,
        /// The revision whose content becomes current
        #[arg(long, value_name = "N")]
        revision: u32,
    },
    /// Write one scope as MEMORY.md plus one <name>.md per entry into a directory
    #[command(after_long_help = MEMORY_CONTEXT_HELP)]
    Export {
        /// Target directory (created when missing)
        dir: PathBuf,
        /// Context.
        #[command(flatten)]
        context: MemoryContextArgs,
        /// The scope to export
        #[arg(long, value_enum, value_name = "KIND", default_value = "project")]
        scope: MemoryScopeArg,
        /// Replace existing regular files (symbolic links are never followed)
        #[arg(long)]
        force: bool,
    },
    /// Import the *.md files of a directory (the layout `export` writes)
    #[command(after_long_help = MEMORY_CONTEXT_HELP)]
    Import {
        /// Source directory (not recursive; symbolic links are skipped)
        dir: PathBuf,
        /// Context.
        #[command(flatten)]
        context: MemoryContextArgs,
        /// Target scope for every file (default: `user` for type user, `project` otherwise)
        #[arg(long, value_enum, value_name = "KIND")]
        scope: Option<MemoryScopeArg>,
        /// What to do with a name that is already active
        #[arg(long, value_enum, default_value = "skip")]
        on_conflict: MemoryConflictArg,
    },
    /// List the instruction files (CLAUDE.md family) a session's model requests carry
    Instructions {
        /// Session id (ses_...)
        #[arg(long, value_name = "ID")]
        session: String,
        /// Also print each file's injected text
        #[arg(long)]
        content: bool,
    },
}

/// `craft config ...` (direct mode: reads files, never contacts the daemon).
#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Print the resolved configuration (credentials are references, literal secrets are redacted)
    Show {
        /// Also print which layer set each key
        #[arg(long)]
        provenance: bool,
    },
    /// Validate the configuration; exits non-zero when it has errors
    Validate,
    /// Migrate a configuration file to the current schema version (dry run unless --write)
    Migrate {
        /// File to migrate (default: --config, then the user configuration file)
        #[arg(value_name = "FILE")]
        file: Option<PathBuf>,
        /// Rewrite the file in place after saving a backup next to it
        #[arg(long)]
        write: bool,
    },
}

/// `craft execution ...`.
#[derive(Debug, Subcommand)]
pub enum ExecutionCommand {
    /// Show one execution
    Inspect {
        /// Execution id (exn_...)
        execution_id: String,
    },
    /// Print the timeline of one execution
    Trace {
        /// Execution id (exn_...)
        execution_id: String,
        /// Pagination.
        #[command(flatten)]
        page: PageArgs,
    },
}

/// Replay modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ReplayModeArg {
    /// Read-only reconstruction; calls nothing
    Inspection,
    /// Re-run the runtime against recorded provider and tool results
    DeterministicSimulation,
    /// Call the provider again, tools are simulated
    ProviderReexecution,
    /// Run tools again (may have side effects)
    ToolReexecution,
    /// Continue from a checkpoint as a new execution
    Branch,
    /// Compare two executions
    Comparative,
}

impl ReplayModeArg {
    /// The protocol wire name.
    #[must_use]
    pub fn wire(self) -> &'static str {
        match self {
            Self::Inspection => "inspection",
            Self::DeterministicSimulation => "deterministic_simulation",
            Self::ProviderReexecution => "provider_reexecution",
            Self::ToolReexecution => "tool_reexecution",
            Self::Branch => "branch",
            Self::Comparative => "comparative",
        }
    }
}

/// `craft replay create`.
#[derive(Debug, Clone, Args)]
pub struct ReplayCreateArgs {
    /// Session id (ses_...)
    pub session_id: String,
    /// Replay mode
    #[arg(long, value_enum, default_value = "inspection")]
    pub mode: ReplayModeArg,
    /// Source execution (exn_...)
    #[arg(long, value_name = "ID")]
    pub execution: Option<String>,
    /// Source checkpoint (chk_...)
    #[arg(long, value_name = "ID")]
    pub checkpoint: Option<String>,
    /// Event sequence inside the source execution to start from
    #[arg(long, value_name = "SEQ")]
    pub event_sequence: Option<u64>,
    /// Label
    #[arg(long)]
    pub label: Option<String>,
    /// Override the provider (modes that call providers)
    #[arg(long)]
    pub provider: Option<String>,
    /// Override the model (modes that call providers)
    #[arg(long)]
    pub model: Option<String>,
    /// Allow tools with external side effects (modes that run tools)
    #[arg(long)]
    pub allow_side_effects: bool,
    /// Execution to compare against (comparative mode, exn_...)
    #[arg(long, value_name = "ID")]
    pub compare_with: Option<String>,
}

/// `craft replay ...`.
#[derive(Debug, Subcommand)]
pub enum ReplayCommand {
    /// Create a replay manifest (does not run it)
    Create(ReplayCreateArgs),
    /// Show a replay manifest
    Inspect {
        /// Replay id (rpl_...)
        replay_id: String,
    },
    /// Compare an original execution with a replay
    Compare {
        /// Baseline execution id (exn_...)
        original_execution_id: String,
        /// Replay id (rpl_...)
        replay_id: String,
        /// Stop after this many divergences
        #[arg(long, value_name = "N")]
        max_divergences: Option<u32>,
    },
    /// Run a created replay
    Start {
        /// Replay id (rpl_...)
        replay_id: String,
        /// Confirm that tools with external side effects may run
        #[arg(long)]
        confirm_side_effects: bool,
    },
    /// Cancel a running replay
    Cancel {
        /// Replay id (rpl_...)
        replay_id: String,
        /// Why (recorded with the cancellation)
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
    },
}
