//! Terminal UI client for craft.
//!
//! The TUI is a **client of Craft, not the owner of Craft's application
//! logic**. It depends on `craft-client` and `craft-protocol` and on no other
//! craft crate (enforced by `tests/architecture.rs`); it contains no agent
//! loop, no persistence and no permission evaluation. Quitting or crashing
//! the TUI never affects a session.
//!
//! # Architecture
//!
//! ```text
//!  events (typed)            actions (typed)             effects
//!  ─────────────►  dispatch  ───────────────►  dispatch  ─────────►  client runner
//!  input, server,  (keys ► commands)           (one central          (async tasks,
//!  timer, signals                               router)               the only SDK user)
//!                                 │
//!                                 ▼
//!                  AppState = application cache + client state + UI state
//!                                 │
//!                                 ▼
//!                  render(&AppState, &Registries, &mut Frame)   (pure, no I/O)
//! ```
//!
//! | Module | Role |
//! |---|---|
//! | [`events`] | typed event categories and typed errors |
//! | [`actions`] | typed actions (six categories) and effects |
//! | [`animation`] | the animation clock, its spec table and pure primitives |
//! | [`dispatch`] | the central dispatcher: events and actions to state and effects |
//! | [`state`] | three state layers; the session projection and activity model |
//! | [`client`] | the client integration layer (requests, responses, runner) |
//! | [`navigation`] | route registry, guards, back stack, breadcrumbs |
//! | [`commands`] | command registry (keys and slash commands), keybinding registry |
//! | [`screens`] | the `Screen` contract, screen registry, plain built-in screens |
//! | [`components`] | reusable models and widgets (composer editor, text, lists) |
//! | [`layouts`] | the shell: geometry and the single render entry point |
//! | [`themes`] | theme tokens, built-in themes, validated custom themes, glyphs |
//! | [`terminal`] | lifecycle guard, capability detection, input conversion, signals |
//! | [`extensions`] | in-process extension trait, scoped registration, isolation |
//! | [`app`] | wiring, configuration, the central event loop |
//! | [`testing`] | headless helpers |
//!
//! The interface is conversation first: one transcript column with
//! Markdown, syntax highlighting and structured tool activity, a composer
//! pinned to the bottom, the approval prompt in its place when a decision is
//! needed, a status line of real data, and temporary overlays (sessions,
//! tasks, approvals, command palette, help). There is no sidebar. The design
//! is described in `docs/tui/design.md`, the structure in
//! `docs/architecture/tui.md`.
//!
//! Entry point: [`run`]. A host connects a [`craft_client::Client`]
//! (declaring [`recommended_capabilities`]) and passes it in.
#![warn(missing_docs)]

pub mod actions;
pub mod animation;
pub mod app;
pub mod client;
pub mod commands;
pub mod components;
pub mod dispatch;
pub mod events;
pub mod extensions;
pub mod layouts;
pub mod navigation;
pub mod screens;
pub mod state;
pub mod terminal;
pub mod testing;
pub mod themes;

use std::sync::Arc;
use std::time::Duration;

use craft_client::Client;

pub use app::{
    App, ConfigIssue, HistoryEntry, PromptHistoryStore, Registries, ShutdownReport, TuiConfig,
};
pub use extensions::{ExtensionGrant, RegisteredExtension, TuiExtension};
pub use navigation::NavigationSnapshot;
pub use state::recommended_capabilities;
pub use terminal::TerminalCapabilities;

/// Where the TUI starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Entry {
    /// The conversation (`craft`): the session to open, or none.
    #[default]
    Conversation,
    /// The agent hub (`craft agents`): no conversation is opened, and `Esc`
    /// at the hub's root leaves the TUI.
    Agents,
}

/// Options for [`run`].
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct TuiOptions {
    /// Where the TUI starts (default: the conversation).
    pub entry: Entry,
    /// Session to open immediately.
    pub open_session: Option<String>,
    /// Presentation and interaction preferences. The TUI never reads
    /// configuration files itself: the host maps its configuration into this.
    pub config: TuiConfig,
    /// Extensions to register, each with its grant.
    pub extensions: Vec<RegisteredExtension>,
    /// Where the user was when a previous instance ended (route restoration).
    pub restore: Option<NavigationSnapshot>,
    /// Terminal capabilities; detected from the environment when `None`.
    pub capabilities: Option<TerminalCapabilities>,
    /// Unique name of this instance (prefix of the idempotency keys it
    /// mints); generated when `None`.
    pub instance: Option<String>,
    /// How long shutdown may take before remaining tasks are aborted
    /// (default 3 seconds).
    pub shutdown_deadline: Option<Duration>,
    /// Keeps the prompt history between runs (in memory only when `None`).
    pub prompt_history: Option<Arc<dyn PromptHistoryStore>>,
    /// Scope the agent hub to sessions whose workspace directory is this
    /// absolute path or below it (`craft agents --workspace <path>`).
    pub hub_workspace: Option<String>,
    /// Configuration profile (ADR 0031) for the sessions this instance
    /// creates (`craft --profile`, `CRAFT_PROFILE`); `None` leaves the choice
    /// to the daemon.
    pub session_profile: Option<String>,
}

impl TuiOptions {
    /// Create sessions with this configuration profile (ADR 0031).
    #[must_use]
    pub fn with_session_profile(mut self, profile: impl Into<String>) -> Self {
        self.session_profile = Some(profile.into());
        self
    }

    /// Starts at `entry` (`Entry::Agents` for `craft agents`).
    #[must_use]
    pub fn with_entry(mut self, entry: Entry) -> Self {
        self.entry = entry;
        self
    }

    /// Scopes the agent hub to one directory tree (the feed's
    /// `workspace_path_prefix`; an absolute path).
    #[must_use]
    pub fn with_hub_workspace(mut self, path: impl Into<String>) -> Self {
        self.hub_workspace = Some(path.into());
        self
    }

    /// Opens `session` at start-up.
    #[must_use]
    pub fn with_open_session(mut self, session: impl Into<String>) -> Self {
        self.open_session = Some(session.into());
        self
    }

    /// Sets the configuration.
    #[must_use]
    pub fn with_config(mut self, config: TuiConfig) -> Self {
        self.config = config;
        self
    }

    /// Registers an extension with its grant.
    #[must_use]
    pub fn with_extension(
        mut self,
        extension: Arc<dyn TuiExtension>,
        grant: ExtensionGrant,
    ) -> Self {
        self.extensions
            .push(RegisteredExtension { extension, grant });
        self
    }

    /// Restores a previous navigation position.
    #[must_use]
    pub fn with_restore(mut self, snapshot: NavigationSnapshot) -> Self {
        self.restore = Some(snapshot);
        self
    }

    /// Uses these terminal capabilities instead of detecting them.
    #[must_use]
    pub fn with_capabilities(mut self, capabilities: TerminalCapabilities) -> Self {
        self.capabilities = Some(capabilities);
        self
    }

    /// Names this instance.
    #[must_use]
    pub fn with_instance(mut self, instance: impl Into<String>) -> Self {
        self.instance = Some(instance.into());
        self
    }

    /// Sets the shutdown deadline.
    #[must_use]
    pub fn with_shutdown_deadline(mut self, deadline: Duration) -> Self {
        self.shutdown_deadline = Some(deadline);
        self
    }

    /// Keeps the prompt history in `store` between runs.
    #[must_use]
    pub fn with_prompt_history(mut self, store: Arc<dyn PromptHistoryStore>) -> Self {
        self.prompt_history = Some(store);
        self
    }
}

/// TUI failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TuiError {
    /// Terminal I/O failed.
    #[error("terminal error: {0}")]
    Terminal(String),
    /// Protocol/client failure.
    #[error("client error: {0}")]
    Client(#[from] craft_client::ClientError),
}

/// Run the TUI until the user quits. Restores the terminal on every exit path
/// (normal exit, error, panic, SIGINT/SIGTERM/SIGHUP). Exiting (or crashing)
/// never affects daemon-side sessions.
///
/// While the TUI is active nothing but the renderer writes to the terminal;
/// diagnostics go through `tracing` to wherever the host configured.
///
/// # Errors
/// Returns [`TuiError`] on terminal failure.
pub async fn run(client: Client, options: TuiOptions) -> Result<(), TuiError> {
    use ratatui::Terminal;
    use ratatui::backend::CrosstermBackend;
    use terminal::{CrosstermOps, TerminalGuard};

    let io_error = |error: std::io::Error| TuiError::Terminal(error.to_string());
    let deadline = options.shutdown_deadline.unwrap_or(Duration::from_secs(3));
    let mouse = options.config.mouse.unwrap_or(true);
    let bell = options.config.bell;
    let alternate_screen = options.config.alternate_screen;
    let keyboard = options.config.keyboard_enhancement;
    let mut app = App::new(client, options);
    app.set_audible_bell(bell);

    terminal::install_panic_hook();
    // Ask the terminal about the keyboard protocol before anything reads
    // input: the answer arrives on stdin.
    let cursor = app.state().ui.terminal.capabilities.cursor_positioning;
    let enhanced = keyboard != Some(false) && cursor && terminal::query_keyboard_enhancement();
    app.set_keyboard_enhancement(enhanced);
    let capabilities = app.state().ui.terminal.capabilities;
    app.set_synchronized_output(capabilities.synchronized_output);
    let mut ops = CrosstermOps::for_capabilities(&capabilities, mouse);
    if let Some(alternate_screen) = alternate_screen {
        ops.alternate_screen = alternate_screen && capabilities.alternate_screen;
    }
    app.set_terminal_ops(ops);
    let mut guard = TerminalGuard::enter(ops).map_err(io_error)?;
    let result = async {
        let mut terminal =
            Terminal::new(CrosstermBackend::new(std::io::stdout())).map_err(io_error)?;
        terminal.clear().map_err(io_error)?;
        let input = app.spawn_terminal_input();
        app.run(&mut terminal, input, async {
            let signal = terminal::shutdown_signal().await;
            tracing::info!(signal, "shutting down on signal");
        })
        .await
    }
    .await;
    // Restore first so that nothing below can leave the terminal in raw mode.
    let restored = guard.restore().map_err(io_error);
    let report = app.shutdown(deadline).await;
    tracing::debug!(?report, "tui stopped");
    result.and(restored)
}
