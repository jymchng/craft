//! Application wiring and the central event loop (PRD 06 §5.2).
//!
//! [`App`] owns the three collaborators and nothing else:
//!
//! ```text
//!   terminal input task ──┐
//!   signals ──────────────┤
//!   timer ────────────────┼─► TuiEvent ─► dispatch::handle_event ─► AppState
//!   client runner tasks ──┘      ▲                 │
//!        ▲                       │                 ▼
//!        └──── Effect::Request ──┴───────────── Effects        render(&AppState)
//! ```
//!
//! * the [`AppState`] (mutated only by the dispatcher),
//! * the [`Registries`] (immutable after start-up),
//! * the [`ClientRunner`] (the only thing that talks to the server).
//!
//! The loop ([`App::run`]) waits for the next event from four sources (input
//! channel, background channel, timer, shutdown future), hands it to the
//! dispatcher, executes the returned effects without waiting for them, drains
//! whatever else is already queued (coalescing bursts of streaming events
//! into one frame) and renders once. It never awaits a network or filesystem
//! operation, so a slow server cannot freeze typing and a burst of events
//! cannot starve the keyboard: the input channel is polled first.
//!
//! Everything is headless-testable: [`App::handle`] and [`App::pump_until`]
//! drive the same code without a terminal, and [`App::draw`] renders into any
//! Ratatui backend, including `TestBackend`.

pub mod config;
pub mod history;
pub mod registries;
#[cfg(test)]
mod tests;

use std::time::Duration;

use chrono::Utc;
use craft_client::Client;
use craft_protocol::ids::{IdempotencyKey, SessionId};
use ratatui::Terminal;
use ratatui::backend::Backend;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

pub use config::{ConfigIssue, TuiConfig};
pub use history::{HistoryEntry, PromptHistoryStore};
pub use registries::{AppliedConfig, Registries};

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::actions::{Effect, TuiAction};
use crate::animation::{self, AnimationMode};
use crate::client::runner::ClientRunner;
use crate::dispatch;
use crate::events::InputEvent;
use crate::events::{ConnectionStatus, TerminalEvent, TuiEvent};
use crate::layouts;
use crate::navigation::{RouteId, routes};
use crate::state::{AppState, Caps, ClientState, NoticeLevel};
use crate::terminal::{CrosstermOps, TerminalCapabilities, TerminalOps, external};
use crate::themes::ThemeId;
use crate::{TuiError, TuiOptions};

/// Capacity of the background event channel (results and stream events).
pub const EVENT_QUEUE: usize = 1024;
/// Capacity of the input channel.
pub const INPUT_QUEUE: usize = 256;
/// Events handled between two frames at most.
pub const MAX_EVENTS_PER_FRAME: usize = 512;
/// Timer period of the wall clock (refreshes, notification expiry,
/// connection sampling). A tick redraws only when something on screen
/// depends on the time.
pub const TICK: Duration = Duration::from_millis(250);
/// Consecutive paints slower than the animation tick after which the link is
/// considered slow (the tick widens and the sweep is dropped).
const SLOW_PAINTS: u8 = 3;
/// Code blocks highlighted per worker run.
const HIGHLIGHT_BATCH: usize = 16;

/// What [`App::shutdown`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShutdownReport {
    /// TUI tasks that did not stop within the deadline and were aborted.
    pub aborted_tasks: usize,
    /// TUI tasks still alive afterwards (always zero).
    pub live_tasks: usize,
    /// SDK tasks still alive after closing the client.
    pub client_live_tasks: usize,
}

/// One TUI instance: state, registries and the client runner.
#[derive(Debug)]
pub struct App {
    state: AppState,
    registries: Registries,
    runner: ClientRunner,
    client: Client,
    events: mpsc::Receiver<TuiEvent>,
    events_tx: mpsc::Sender<TuiEvent>,
    tasks: JoinSet<()>,
    cancel: CancellationToken,
    open_session: Option<SessionId>,
    audible_bell: bool,
    bells: u64,
    frames: u64,
    highlighting: Arc<AtomicBool>,
    synchronized_output: bool,
    slow_paints: u8,
    /// Hands-on effects that need the terminal (see [`App::run`]).
    hands_on: HandsOn,
}

/// What the external editor is handed.
#[derive(Debug, Clone)]
enum EditJob {
    /// The composer draft.
    Draft(String),
    /// A memory body.
    Memory(crate::actions::MemoryEdit),
    /// A file of this machine, edited in place.
    File(String),
}

impl EditJob {
    /// The answer when no terminal can be handed over.
    fn refused(self, problem: &str) -> TuiEvent {
        let problem = problem.to_owned();
        TuiEvent::Input(match self {
            Self::Draft(_) => InputEvent::Edited(Err(problem)),
            Self::Memory(edit) => InputEvent::MemoryEdited {
                edit,
                result: Err(problem),
            },
            Self::File(path) => InputEvent::FileEdited {
                path,
                result: Err(problem),
            },
        })
    }
}

/// What the loop needs for the effects that take over or write to the
/// terminal: the external editor and the clipboard.
#[derive(Debug, Default)]
struct HandsOn {
    /// The real terminal's mode switches (`None` when headless).
    ops: Option<CrosstermOps>,
    /// Text or a file waiting to be opened in the external editor.
    editor: Option<EditJob>,
    /// Stops the terminal input reader (so the editor gets the keyboard).
    input_cancel: Option<CancellationToken>,
    /// Resolves when the input reader has let go of the terminal.
    input_done: Option<tokio::sync::oneshot::Receiver<()>>,
    /// The host's prompt history store.
    history: Option<Arc<dyn PromptHistoryStore>>,
    /// Texts put on the clipboard (the newest last; headless hosts and tests
    /// read them, a real terminal also gets OSC 52).
    copied: Vec<String>,
}

impl App {
    /// Builds an instance for an already connected client. Must be called
    /// inside a Tokio runtime. Nothing is sent to the server until
    /// [`App::start`].
    ///
    /// Invalid options never fail construction: each problem becomes a
    /// notification and the safe default is used.
    #[must_use]
    pub fn new(client: Client, options: TuiOptions) -> Self {
        let now = Utc::now();
        let mut registries = Registries::builtin();
        for registered in &options.extensions {
            registries.register_extension(registered.extension.clone(), registered.grant);
        }
        let applied = registries.apply_config(&options.config);
        let info = client.server_info();
        let instance = options
            .instance
            .clone()
            .unwrap_or_else(|| format!("tui-{}", IdempotencyKey::generate()));
        let mut client_state = ClientState::new(
            Caps::from_set(&info.capabilities).with_methods(&info.server.methods),
            instance,
        );
        client_state.server_version = info.server.server_version.clone();

        let mut problems: Vec<String> = registries.problems.clone();
        problems.extend(applied.issues.iter().map(ToString::to_string));
        let open_session = options.open_session.as_deref().and_then(|id| {
            id.parse::<SessionId>()
                .map_err(|e| problems.push(format!("cannot open session `{id}`: {e}")))
                .ok()
        });
        let restored = options
            .restore
            .as_ref()
            .map(|snapshot| RouteId(snapshot.route.clone()))
            .filter(|route| registries.navigation.get(route).is_some());
        let hub_entry = options.entry == crate::Entry::Agents;
        let start_route = if hub_entry {
            RouteId::from(routes::AGENTS)
        } else {
            restored
                .or(applied.default_screen.clone())
                .unwrap_or_else(|| RouteId::from(routes::CONVERSATION))
        };
        let open_session = open_session
            .or_else(|| {
                options
                    .restore
                    .as_ref()
                    .and_then(|snapshot| snapshot.session.as_deref())
                    .and_then(|id| id.parse().ok())
            })
            .filter(|_| !hub_entry);

        let mut state = AppState::new(client_state, start_route, now);
        let mut capabilities = options
            .capabilities
            .unwrap_or_else(TerminalCapabilities::from_environment);
        if let Some(ascii) = options.config.ascii {
            capabilities.unicode = !ascii;
        }
        if let Some(color) = options.config.color {
            capabilities.color = color;
        }
        capabilities.mouse &= options.config.mouse.unwrap_or(true);
        state.ui.terminal.capabilities = capabilities;
        state.ui.theme = applied.theme.clone().unwrap_or_else(|| {
            ThemeId::from(if capabilities.color {
                ThemeId::DARK
            } else {
                ThemeId::MONOCHROME
            })
        });
        state.ui.prefs.bell = options.config.bell;
        state.ui.prefs.reduced_motion = options.config.reduced_motion;
        let config = &options.config;
        let prefs = &mut state.ui.prefs;
        prefs.markdown = config.markdown.unwrap_or(prefs.markdown);
        prefs.highlighting = config.syntax_highlighting.unwrap_or(prefs.highlighting);
        prefs.expand_tools = config.expand_tool_output.unwrap_or(prefs.expand_tools);
        prefs.preview_lines = applied.preview_lines.unwrap_or(prefs.preview_lines);
        prefs.measure = applied.measure.unwrap_or(prefs.measure);
        prefs.composer_rows = applied.composer_rows.unwrap_or(prefs.composer_rows);
        prefs.paste_lines = applied.paste_lines.unwrap_or(prefs.paste_lines);
        prefs.shift_enter = capabilities.keyboard_enhancement;
        state.ui.status_segments = applied.status_segments.clone().unwrap_or_default();
        let mut mode = applied.animations.unwrap_or_default();
        if config.reduced_motion && mode == AnimationMode::Full {
            mode = AnimationMode::Reduced;
        }
        state.ui.animation.mode = mode.for_terminal(capabilities.color, capabilities.unicode);
        state.ui.config_view = config_view(config, &state);
        if let Some(seconds) = applied.refresh_secs {
            state.ui.prefs.refresh_secs = seconds;
        }
        if let Some(seconds) = applied.hub_refresh_secs {
            state.ui.prefs.hub_refresh_secs = seconds;
        }
        state.ui.prefs.left_opens_hub = config.left_opens_hub.unwrap_or(true);
        for (index, pin) in config.hub_pins.iter().enumerate() {
            match pin.parse::<SessionId>() {
                Ok(id) if !state.ui.hub.is_pinned(&id) => {
                    state.ui.hub.toggle_pin(&id);
                }
                Ok(_) => {}
                Err(error) => problems.push(format!(
                    "config `hub_pins[{index}]`: `{pin}` is not a session id ({error}); ignored"
                )),
            }
        }
        state.ui.config_view = config_view(config, &state);
        if let Some(seconds) = applied.toast_secs {
            state.ui.notifications.ttl_secs = seconds;
        }
        for (id, value) in &options.config.extensions {
            if registries.extension(id).is_some() {
                state.ui.extensions.insert(id.clone(), value.clone());
            }
        }
        // The key named by "+N lines (ctrl+o to expand)" hints, after the
        // user's overrides.
        state.ui.prefs.expand_key = registries
            .keys
            .chord_for(&crate::commands::CommandId::from("transcript.detail"), &[]);
        match options.config.editor_mode.as_deref().map(str::trim) {
            None | Some("" | "normal" | "emacs") => {}
            Some("vim") => {
                state.ui.conversation.vim = Some(crate::components::vim::Vim::default());
            }
            Some(other) => problems.push(
                ConfigIssue::new(
                    "editor_mode",
                    format!("`{other}` is not `normal` or `vim`; normal editing is used"),
                )
                .to_string(),
            ),
        }
        if let Some(store) = &options.prompt_history {
            state.ui.conversation.composer.load_history(store.load());
            state.ui.prefs.persist_history = true;
        }
        state.ui.config_view = config_view(config, &state);
        for problem in problems.into_iter().take(10) {
            state.ui.notifications.push(NoticeLevel::Warn, problem, now);
        }

        let (events_tx, events) = mpsc::channel(EVENT_QUEUE);
        Self {
            state,
            registries,
            runner: ClientRunner::new(client.clone(), events_tx.clone()),
            client,
            events,
            events_tx,
            tasks: JoinSet::new(),
            cancel: CancellationToken::new(),
            open_session,
            audible_bell: false,
            bells: 0,
            frames: 0,
            highlighting: Arc::new(AtomicBool::new(false)),
            synchronized_output: false,
            slow_paints: 0,
            hands_on: HandsOn {
                history: options.prompt_history.clone(),
                ..HandsOn::default()
            },
        }
    }

    /// The real terminal's mode switches, so that the external editor can
    /// be given the terminal and the TUI can take it back. Without them
    /// (headless) the editor is refused and the clipboard is only recorded.
    pub fn set_terminal_ops(&mut self, ops: CrosstermOps) {
        self.hands_on.ops = Some(ops);
    }

    /// Texts put on the clipboard so far, oldest first.
    #[must_use]
    pub fn copied(&self) -> &[String] {
        &self.hands_on.copied
    }

    /// Wraps every paint in a synchronized update (terminal mode 2026) so
    /// that a frame is never shown half drawn. Only for a real terminal that
    /// supports the mode (see `TerminalCapabilities::synchronized_output`).
    pub fn set_synchronized_output(&mut self, enabled: bool) {
        self.synchronized_output = enabled;
    }

    /// Tells the TUI whether the terminal reports modified keys distinctly
    /// (asked from the terminal by the host before the loop starts). It
    /// decides what the help says about Shift+Enter.
    pub fn set_keyboard_enhancement(&mut self, enabled: bool) {
        self.state.ui.terminal.capabilities.keyboard_enhancement = enabled;
        self.state.ui.prefs.shift_enter = enabled;
    }

    /// Advances the animation clock by `delta`, exactly like a frame of the
    /// event loop does. Tests and embedding hosts step animations with it;
    /// nothing in the TUI reads a clock while rendering.
    pub fn advance(&mut self, delta: Duration) -> bool {
        self.handle(TuiEvent::Frame(delta))
    }

    /// The delay until the next animation frame: `None` while nothing on
    /// screen is animated, which is when the loop schedules no frame.
    #[must_use]
    pub fn animation_demand(&self) -> Option<Duration> {
        animation::demand(&self.state)
    }

    /// Starts a blocking worker for queued syntax highlighting, if there is
    /// work and no worker is running. The worker is owned by the app's task
    /// set; when it is done it asks for a redraw.
    fn pump_highlights(&mut self) {
        while self.tasks.try_join_next().is_some() {}
        let cache = self.state.ui.render.clone();
        if !cache.highlighter().has_pending() || self.highlighting.swap(true, Ordering::AcqRel) {
            return;
        }
        let busy = Arc::clone(&self.highlighting);
        let events = self.events_tx.clone();
        self.tasks.spawn_blocking(move || {
            cache.highlighter().run_pending(HIGHLIGHT_BATCH);
            busy.store(false, Ordering::Release);
            // A full channel means events are flowing and a frame follows.
            let _ = events.try_send(TuiEvent::Terminal(TerminalEvent::Redraw));
        });
    }

    /// The sessions pinned in the agent hub, in pin order. Pins are
    /// client-local (Craft has no per-user preference store yet); a host may
    /// keep them and pass them back through `TuiConfig::hub_pins`.
    #[must_use]
    pub fn hub_pins(&self) -> Vec<String> {
        self.state
            .ui
            .hub
            .pins
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    /// The state, read-only.
    #[must_use]
    pub fn state(&self) -> &AppState {
        &self.state
    }

    /// The registries, read-only.
    #[must_use]
    pub fn registries(&self) -> &Registries {
        &self.registries
    }

    /// How often the bell was rung.
    #[must_use]
    pub fn bells(&self) -> u64 {
        self.bells
    }

    /// Frames drawn so far.
    #[must_use]
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// TUI-owned tasks currently alive (input reader and client tasks).
    #[must_use]
    pub fn live_tasks(&self) -> usize {
        self.tasks.len() + self.runner.live_tasks()
    }

    /// A sender for injecting events (the terminal input task and tests).
    #[must_use]
    pub fn event_sender(&self) -> mpsc::Sender<TuiEvent> {
        self.events_tx.clone()
    }

    /// Issues the start-up requests: load sessions and approvals and open the
    /// requested session.
    pub fn start(&mut self) {
        let effects = dispatch::start(&mut self.state, &self.registries, self.open_session.take());
        self.execute(effects);
    }

    /// Handles one event: dispatches it and starts the resulting effects.
    /// Returns true when the TUI should quit.
    pub fn handle(&mut self, event: TuiEvent) -> bool {
        let effects = dispatch::handle_event(&mut self.state, &self.registries, event);
        self.execute(effects)
    }

    /// Dispatches one action directly (tests, embedding hosts).
    pub fn dispatch(&mut self, action: TuiAction) -> bool {
        let effects = dispatch::dispatch(&mut self.state, &self.registries, action);
        self.execute(effects)
    }

    fn execute(&mut self, effects: Vec<Effect>) -> bool {
        let mut quit = false;
        for effect in effects {
            match effect {
                Effect::Request { id, request } => self.runner.execute(id, request),
                Effect::Cancel(id) => self.runner.cancel(id),
                Effect::Unsubscribe(session) => self.runner.unsubscribe(&session),
                Effect::Bell => {
                    self.bells += 1;
                    if self.audible_bell {
                        use std::io::Write;
                        let mut out = std::io::stdout();
                        let _ = out.write_all(b"\x07").and_then(|()| out.flush());
                    }
                }
                Effect::Quit => quit = true,
                // Runs from the loop, which owns the terminal.
                Effect::ExternalEditor(text) => self.hand_to_editor(EditJob::Draft(text)),
                Effect::EditMemory(edit) => self.hand_to_editor(EditJob::Memory(edit)),
                Effect::OpenFile(path) => self.hand_to_editor(EditJob::File(path)),
                Effect::Clipboard(text) => self.copy(text),
                Effect::RememberPrompt(entry) => {
                    if let Some(store) = self.hands_on.history.clone() {
                        self.tasks.spawn_blocking(move || store.append(&entry));
                    }
                }
            }
        }
        quit || self.state.should_quit
    }

    /// Queues `job` for the loop (which owns the terminal), or answers at
    /// once that there is no terminal to hand over (headless).
    fn hand_to_editor(&mut self, job: EditJob) {
        if self.hands_on.ops.is_some() && self.hands_on.editor.is_none() {
            self.hands_on.editor = Some(job);
        } else {
            let problem = if self.hands_on.ops.is_some() {
                "the editor is already open"
            } else {
                "no terminal to hand to an editor"
            };
            let _ = self.events_tx.try_send(job.refused(problem));
        }
    }

    fn copy(&mut self, text: String) {
        if self.hands_on.ops.is_some() {
            use std::io::Write;
            let (sequence, _) = external::osc52(&text);
            let mut out = std::io::stdout();
            let _ = out
                .write_all(sequence.as_bytes())
                .and_then(|()| out.flush());
        }
        if self.hands_on.copied.len() >= 8 {
            self.hands_on.copied.remove(0);
        }
        self.hands_on.copied.push(text);
    }

    /// Runs the external editor on `job` with the terminal handed over:
    /// the input reader stops, the terminal leaves TUI mode, the editor runs
    /// on a blocking worker, then everything is restored and the result is
    /// dispatched as [`InputEvent::Edited`], [`InputEvent::MemoryEdited`] or
    /// [`InputEvent::FileEdited`].
    async fn edit_externally<B: Backend>(
        &mut self,
        terminal: &mut Terminal<B>,
        input: &mut mpsc::Receiver<TuiEvent>,
        job: EditJob,
    ) -> bool {
        let Some(mut ops) = self.hands_on.ops else {
            return false;
        };
        // The editor needs the keyboard: stop reading it first.
        let reader = self.hands_on.input_cancel.take();
        if let Some(token) = &reader {
            token.cancel();
            if let Some(done) = self.hands_on.input_done.take() {
                let _ = tokio::time::timeout(Duration::from_millis(500), done).await;
            }
        }
        let left = ops.leave();
        let (program, args) = external::editor_from_environment();
        let worker = job.clone();
        let result = match left {
            Ok(()) => tokio::task::spawn_blocking(move || match worker {
                EditJob::Draft(text) => external::edit_in_editor(&text, &program, &args),
                EditJob::Memory(edit) => external::edit_in_editor(&edit.body, &program, &args),
                EditJob::File(path) => {
                    external::open_in_editor(&path, &program, &args).map(|()| String::new())
                }
            })
            .await
            .unwrap_or_else(|e| Err(format!("the editor task failed: {e}"))),
            Err(e) => Err(format!("cannot leave the TUI screen: {e}")),
        };
        let entered = ops.enter();
        let _ = terminal.clear();
        if reader.is_some() {
            *input = self.spawn_terminal_input();
        }
        let result = match entered {
            Ok(()) => result,
            Err(e) => Err(format!("cannot restore the TUI screen: {e}")),
        };
        self.state.ui.redraw = true;
        let event = match job {
            EditJob::Draft(_) => InputEvent::Edited(result),
            EditJob::Memory(edit) => InputEvent::MemoryEdited { edit, result },
            EditJob::File(path) => InputEvent::FileEdited {
                path,
                result: result.map(|_| ()),
            },
        };
        self.handle(TuiEvent::Input(event))
    }

    /// Samples the connection state and feeds a change to the dispatcher.
    fn poll_connection(&mut self) -> bool {
        let status: ConnectionStatus = self.runner.connection();
        if status == self.state.client.connection {
            return false;
        }
        self.handle(TuiEvent::Connection(status))
    }

    /// Renders one frame into `terminal`.
    ///
    /// # Errors
    ///
    /// The backend's error.
    pub fn draw<B: Backend>(&mut self, terminal: &mut Terminal<B>) -> Result<(), B::Error> {
        let started = std::time::Instant::now();
        if self.synchronized_output {
            use std::io::Write;
            let mut out = std::io::stdout();
            let _ = crossterm::execute!(out, crossterm::terminal::BeginSynchronizedUpdate);
            let _ = out.flush();
        }
        let drawn = terminal.draw(|frame| layouts::render(&self.state, &self.registries, frame));
        if self.synchronized_output {
            use std::io::Write;
            let mut out = std::io::stdout();
            let _ = crossterm::execute!(out, crossterm::terminal::EndSynchronizedUpdate);
            let _ = out.flush();
        }
        drawn?;
        self.frames += 1;
        self.state.ui.redraw = false;
        // A link on which paints take longer than a tick gets fewer of them.
        let animation = &mut self.state.ui.animation;
        if started.elapsed() > animation.specs.tick {
            self.slow_paints = self.slow_paints.saturating_add(1);
            animation.slow_link |= self.slow_paints >= SLOW_PAINTS;
        } else {
            self.slow_paints = 0;
        }
        self.pump_highlights();
        Ok(())
    }

    /// Processes background events until `done` holds or `timeout` elapses.
    /// Returns whether `done` holds. A testing and embedding aid: it is the
    /// event loop without a terminal.
    pub async fn pump_until(
        &mut self,
        timeout: Duration,
        mut done: impl FnMut(&AppState) -> bool,
    ) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if done(&self.state) {
                return true;
            }
            match tokio::time::timeout_at(deadline, self.events.recv()).await {
                Ok(Some(event)) => {
                    self.handle(event);
                }
                Ok(None) | Err(_) => return done(&self.state),
            }
        }
    }

    /// Spawns the task that reads terminal input and forwards it as typed
    /// events. The task is owned by the app and stops on shutdown. Returns
    /// the receiving end to pass to [`App::run`].
    pub fn spawn_terminal_input(&mut self) -> mpsc::Receiver<TuiEvent> {
        use futures::StreamExt;
        let (tx, rx) = mpsc::channel(INPUT_QUEUE);
        let cancel = self.cancel.child_token();
        // The external editor stops this reader (and starts a new one after).
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        self.hands_on.input_cancel = Some(cancel.clone());
        self.hands_on.input_done = Some(done_rx);
        self.tasks.spawn(async move {
            // Dropped when the reader ends, after the event stream let go.
            let _done = done_tx;
            let mut stream = crossterm::event::EventStream::new();
            loop {
                let next = tokio::select! {
                    biased;
                    () = cancel.cancelled() => break,
                    next = stream.next() => next,
                };
                let event = match next {
                    Some(Ok(event)) => crate::terminal::convert(event),
                    // The terminal went away: ask the loop to shut down.
                    Some(Err(_)) | None => Some(TuiEvent::Terminal(TerminalEvent::Shutdown)),
                };
                let closed = matches!(event, Some(TuiEvent::Terminal(TerminalEvent::Shutdown)));
                if let Some(event) = event
                    && tx.send(event).await.is_err()
                {
                    break;
                }
                if closed {
                    break;
                }
            }
        });
        rx
    }

    /// The central event loop. Returns when the user quits, `shutdown`
    /// resolves or the input channel closes. The terminal is only drawn to;
    /// entering and restoring terminal modes is the caller's job (see
    /// [`run`](crate::run)).
    ///
    /// # Errors
    ///
    /// [`TuiError::Terminal`] when drawing fails.
    pub async fn run<B: Backend>(
        &mut self,
        terminal: &mut Terminal<B>,
        mut input: mpsc::Receiver<TuiEvent>,
        shutdown: impl Future<Output = ()>,
    ) -> Result<(), TuiError> {
        let draw_error = |error: B::Error| TuiError::Terminal(error.to_string());
        tokio::pin!(shutdown);
        let mut ticker = tokio::time::interval(TICK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        if let Ok(size) = terminal.size() {
            self.handle(TuiEvent::Terminal(TerminalEvent::Resize(
                size.width,
                size.height,
            )));
        }
        self.start();
        self.draw(terminal).map_err(draw_error)?;
        let mut last_draw = tokio::time::Instant::now();
        let mut last_frame = last_draw;
        loop {
            // Two optional deadlines: the next animation frame (only while
            // an animation is bound to a moving state) and a draw that the
            // frame-rate cap postponed.
            let now = tokio::time::Instant::now();
            let frame_at = match animation::demand(&self.state) {
                Some(interval) => Some(last_frame + interval),
                None => {
                    last_frame = now;
                    None
                }
            };
            let paint_cap = self.state.ui.animation.specs.paint_cap;
            let draw_at = self.state.ui.redraw.then(|| last_draw + paint_cap);
            let far = now + Duration::from_secs(3600);
            let event = tokio::select! {
                biased;
                () = &mut shutdown => Some(TuiEvent::Terminal(TerminalEvent::Shutdown)),
                event = input.recv() => {
                    Some(event.unwrap_or(TuiEvent::Terminal(TerminalEvent::Shutdown)))
                }
                Some(event) = self.events.recv() => Some(event),
                () = tokio::time::sleep_until(draw_at.unwrap_or(far)), if draw_at.is_some() => None,
                () = tokio::time::sleep_until(frame_at.unwrap_or(far)), if frame_at.is_some() => {
                    let now = tokio::time::Instant::now();
                    let delta = now.duration_since(last_frame).min(Duration::from_secs(1));
                    last_frame = now;
                    Some(TuiEvent::Frame(delta))
                }
                _ = ticker.tick() => Some(TuiEvent::Timer(Utc::now())),
            };
            let tick = matches!(event, Some(TuiEvent::Timer(_)));
            let mut quit = event.is_some_and(|event| self.handle(event));
            // Coalesce: handle what is already queued before drawing, input
            // first, bounded so a flood cannot postpone the frame forever.
            let mut handled = 1;
            while !quit && handled < MAX_EVENTS_PER_FRAME {
                let next = match input.try_recv() {
                    Ok(event) => event,
                    Err(_) => match self.events.try_recv() {
                        Ok(event) => event,
                        Err(_) => break,
                    },
                };
                quit = self.handle(next);
                handled += 1;
            }
            if tick {
                quit |= self.poll_connection();
            }
            if !quit && let Some(job) = self.hands_on.editor.take() {
                quit = self.edit_externally(terminal, &mut input, job).await;
            }
            if quit {
                return Ok(());
            }
            // One render per frame interval at most; nothing to render when
            // nothing visible changed.
            let now = tokio::time::Instant::now();
            if self.state.ui.redraw && now.duration_since(last_draw) >= paint_cap {
                self.draw(terminal).map_err(draw_error)?;
                last_draw = now;
            }
        }
    }

    /// Enables the audible terminal bell (off for headless use).
    pub fn set_audible_bell(&mut self, audible: bool) {
        self.audible_bell = audible;
    }

    /// Stops every TUI task and closes the client, all within `deadline`.
    /// Subscriptions are closed (acknowledging what was processed) and the
    /// server is told goodbye. Sessions keep running.
    pub async fn shutdown(mut self, deadline: Duration) -> ShutdownReport {
        let half = deadline / 2;
        self.cancel.cancel();
        let mut aborted = self.runner.shutdown(half).await;
        let joined = tokio::time::timeout(half, async {
            while self.tasks.join_next().await.is_some() {}
        })
        .await;
        if joined.is_err() {
            aborted += self.tasks.len();
        }
        self.tasks.shutdown().await;
        let report = self
            .client
            .close_within(half.max(Duration::from_millis(50)))
            .await;
        ShutdownReport {
            aborted_tasks: aborted,
            live_tasks: self.tasks.len() + self.runner.live_tasks(),
            client_live_tasks: report.live_tasks,
        }
    }
}

/// The configuration in effect as rows for `/config`.
fn config_view(config: &TuiConfig, state: &AppState) -> Vec<(String, String)> {
    let prefs = &state.ui.prefs;
    let capabilities = &state.ui.terminal.capabilities;
    let on = |value: bool| if value { "on" } else { "off" }.to_owned();
    let segments = if state.ui.status_segments.is_empty() {
        "default".to_owned()
    } else {
        state.ui.status_segments.join(", ")
    };
    vec![
        ("theme".to_owned(), state.ui.theme.to_string()),
        (
            "custom_themes".to_owned(),
            config.custom_themes.len().to_string(),
        ),
        (
            "colors".to_owned(),
            format!("{:?}", capabilities.color_depth()).to_lowercase(),
        ),
        (
            "glyphs".to_owned(),
            if capabilities.unicode {
                "unicode"
            } else {
                "ascii"
            }
            .to_owned(),
        ),
        ("status_line".to_owned(), segments),
        (
            "keybindings".to_owned(),
            format!("{} override(s)", config.keybindings.len()),
        ),
        ("mouse".to_owned(), on(capabilities.mouse)),
        (
            "editor_mode".to_owned(),
            if state.ui.conversation.vim.is_some() {
                "vim"
            } else {
                "normal"
            }
            .to_owned(),
        ),
        (
            "prompt_history".to_owned(),
            if state.ui.prefs.persist_history {
                "kept by the host"
            } else {
                "this run only"
            }
            .to_owned(),
        ),
        ("markdown".to_owned(), on(prefs.markdown)),
        ("syntax_highlighting".to_owned(), on(prefs.highlighting)),
        ("expand_tool_output".to_owned(), on(prefs.expand_tools)),
        (
            "tool_preview_lines".to_owned(),
            prefs.preview_lines.to_string(),
        ),
        ("text_measure".to_owned(), prefs.measure.to_string()),
        (
            "composer_max_rows".to_owned(),
            if prefs.composer_rows == 0 {
                "a third of the terminal".to_owned()
            } else {
                prefs.composer_rows.to_string()
            },
        ),
        (
            "paste_collapse_lines".to_owned(),
            prefs.paste_lines.to_string(),
        ),
        (
            "animations".to_owned(),
            state.ui.animation.mode.label().to_owned(),
        ),
        ("bell".to_owned(), on(prefs.bell)),
        (
            "toast_secs".to_owned(),
            state.ui.notifications.ttl_secs.to_string(),
        ),
        ("refresh_secs".to_owned(), prefs.refresh_secs.to_string()),
        (
            "hub_refresh_secs".to_owned(),
            prefs.hub_refresh_secs.to_string(),
        ),
        ("left_opens_hub".to_owned(), on(prefs.left_opens_hub)),
        ("hub_pins".to_owned(), state.ui.hub.pins.len().to_string()),
        (
            "alternate_screen".to_owned(),
            on(capabilities.alternate_screen),
        ),
        (
            "keyboard_enhancement".to_owned(),
            on(capabilities.keyboard_enhancement),
        ),
    ]
}
