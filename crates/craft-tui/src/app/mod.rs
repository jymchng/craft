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
pub use registries::{AppliedConfig, Registries};

use crate::actions::{Effect, TuiAction};
use crate::client::runner::ClientRunner;
use crate::dispatch;
use crate::events::{ConnectionStatus, TerminalEvent, TuiEvent};
use crate::layouts;
use crate::navigation::{RouteId, routes};
use crate::state::{AppState, Caps, ClientState, NoticeLevel};
use crate::terminal::TerminalCapabilities;
use crate::themes::ThemeId;
use crate::{TuiError, TuiOptions};

/// Capacity of the background event channel (results and stream events).
pub const EVENT_QUEUE: usize = 1024;
/// Capacity of the input channel.
pub const INPUT_QUEUE: usize = 256;
/// Events handled between two frames at most.
pub const MAX_EVENTS_PER_FRAME: usize = 512;
/// Timer period.
pub const TICK: Duration = Duration::from_millis(250);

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
        let mut client_state = ClientState::new(Caps::from_set(&info.capabilities), instance);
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
        let start_route = restored
            .or(applied.default_screen.clone())
            .unwrap_or_else(|| RouteId::from(routes::CONVERSATION));
        let open_session = open_session.or_else(|| {
            options
                .restore
                .as_ref()
                .and_then(|snapshot| snapshot.session.as_deref())
                .and_then(|id| id.parse().ok())
        });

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
        capabilities.mouse &= options.config.mouse;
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
        if let Some(seconds) = applied.refresh_secs {
            state.ui.prefs.refresh_secs = seconds;
        }
        if let Some(seconds) = applied.toast_secs {
            state.ui.notifications.ttl_secs = seconds;
        }
        for (id, value) in &options.config.extensions {
            if registries.extension(id).is_some() {
                state.ui.extensions.insert(id.clone(), value.clone());
            }
        }
        for problem in problems.into_iter().take(8) {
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
        }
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
            }
        }
        quit || self.state.should_quit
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
        terminal.draw(|frame| layouts::render(&self.state, &self.registries, frame))?;
        self.frames += 1;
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
        self.tasks.spawn(async move {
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
        loop {
            let event = tokio::select! {
                biased;
                () = &mut shutdown => TuiEvent::Terminal(TerminalEvent::Shutdown),
                event = input.recv() => {
                    event.unwrap_or(TuiEvent::Terminal(TerminalEvent::Shutdown))
                }
                Some(event) = self.events.recv() => event,
                _ = ticker.tick() => TuiEvent::Timer(Utc::now()),
            };
            let tick = matches!(event, TuiEvent::Timer(_));
            let mut quit = self.handle(event);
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
            if quit {
                return Ok(());
            }
            self.draw(terminal).map_err(draw_error)?;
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
