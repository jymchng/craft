//! The central dispatcher (PRD 06 §4.2, §5.2).
//!
//! Two entry points, both synchronous, deterministic and free of I/O:
//!
//! * [`handle_event`] takes a typed [`TuiEvent`] from the event loop. User
//!   input is resolved through the keybinding and command registries into
//!   typed actions; application, connection and background events are
//!   reduced into the application and client state layers
//!   (the `responses` module).
//! * [`dispatch`] takes a typed [`TuiAction`] and routes it by category to
//!   its handler: navigation, presentation, client requests, application
//!   commands, extension actions, system actions.
//!
//! Handlers validate UI-level preconditions, update pending-operation state,
//! produce notifications and return [`Effect`]s; they never perform the
//! effect and never re-implement a business rule (authorization and
//! lifecycle rules stay on the server, whose refusal comes back as a typed
//! failure). After every event the invariants in `Cx::settle` are
//! re-established: the approval dialog follows the pending approvals and the
//! local input queue drains when no turn is active.
//!
//! Because nothing here blocks, input handling can never stall event
//! processing: a key press and a server event are both a few microseconds of
//! pure state transition.

mod responses;

use std::collections::VecDeque;

use chrono::{DateTime, Duration, Utc};
use craft_protocol::dto::{ApprovalScope, ApprovalStatus, DecisionKind};
use craft_protocol::ids::SessionId;

use crate::actions::{
    AppCommand, ClientAction, ComposerAction, Effect, ExtensionAction, NavAction, NavTarget,
    SystemAction, TuiAction, UiAction,
};
use crate::app::registries::Registries;
use crate::client::{ClientRequest, RequestId, SessionOp};
use crate::commands::keybindings::{KeyChord, KeyScope};
use crate::commands::{CommandError, CommandId, is_command_line};
use crate::events::{
    ConnectionStatus, ErrorClass, ExtensionEvent, InputEvent, TerminalEvent, TuiEvent,
};
use crate::extensions::{ExtensionView, isolate};
use crate::layouts;
use crate::navigation::routes;
use crate::screens::{Presentation, Screen, UpdateContext};
use crate::state::ui::MAX_QUEUED_INPUTS;
use crate::state::{AppState, Dialog, NOT_AVAILABLE, NoticeLevel, QueuedInput, StreamLink};

/// Actions processed per event before the dispatcher assumes a loop.
const MAX_STEPS: usize = 256;

/// Handles one event: reduces it into the state and returns the effects to
/// execute.
pub fn handle_event(state: &mut AppState, registries: &Registries, event: TuiEvent) -> Vec<Effect> {
    state.client.stats.events = state.client.stats.events.saturating_add(1);
    let mut cx = Cx::new(state, registries);
    match event {
        TuiEvent::Input(InputEvent::Key(key)) => {
            if let Some(chord) = KeyChord::from_event(&key) {
                cx.on_key(chord);
            }
        }
        TuiEvent::Input(InputEvent::Paste(text)) => cx.push(UiAction::Paste(text)),
        TuiEvent::Application(event) => responses::on_app_event(&mut cx, event),
        TuiEvent::Connection(status) => cx.on_connection(status),
        TuiEvent::Background(response) => responses::on_response(&mut cx, response),
        TuiEvent::Terminal(TerminalEvent::Resize(width, height)) => {
            cx.state.ui.terminal.size = (width, height);
        }
        TuiEvent::Terminal(TerminalEvent::FocusGained) => cx.state.ui.terminal.focused = true,
        TuiEvent::Terminal(TerminalEvent::FocusLost) => cx.state.ui.terminal.focused = false,
        TuiEvent::Terminal(TerminalEvent::Shutdown) => cx.push(SystemAction::ForceQuit),
        TuiEvent::Timer(now) => cx.on_tick(now),
        TuiEvent::Extension(event) => cx.on_extension_event(&event),
    }
    cx.finish()
}

/// Dispatches one action and returns the effects to execute.
pub fn dispatch(state: &mut AppState, registries: &Registries, action: TuiAction) -> Vec<Effect> {
    let mut cx = Cx::new(state, registries);
    cx.queue.push_back(action);
    cx.finish()
}

/// Effects to run at start-up: load sessions and approvals, enter the start
/// route and open the requested session.
pub fn start(
    state: &mut AppState,
    registries: &Registries,
    open_session: Option<SessionId>,
) -> Vec<Effect> {
    let mut cx = Cx::new(state, registries);
    cx.push(ClientAction::Refresh);
    let route = cx.state.ui.navigation.current().clone();
    if let Some(screen) = registries.screens.get(&route) {
        let actions = screen.on_enter(cx.state);
        cx.queue.extend(actions);
    }
    if let Some(session) = open_session {
        cx.push(NavAction::To(NavTarget::session(
            routes::CONVERSATION,
            session,
        )));
    }
    cx.finish()
}

/// The dispatcher's working context for one event.
struct Cx<'a> {
    state: &'a mut AppState,
    reg: &'a Registries,
    fx: Vec<Effect>,
    queue: VecDeque<TuiAction>,
    steps: usize,
}

impl<'a> Cx<'a> {
    fn new(state: &'a mut AppState, reg: &'a Registries) -> Self {
        Self {
            state,
            reg,
            fx: Vec::new(),
            queue: VecDeque::new(),
            steps: 0,
        }
    }

    fn push(&mut self, action: impl Into<TuiAction>) {
        self.queue.push_back(action.into());
    }

    fn finish(mut self) -> Vec<Effect> {
        self.drain();
        self.settle();
        self.drain();
        self.fx
    }

    fn drain(&mut self) {
        while let Some(action) = self.queue.pop_front() {
            self.steps += 1;
            if self.steps > MAX_STEPS {
                self.queue.clear();
                self.notify(
                    NoticeLevel::Error,
                    "internal error: actions keep producing actions; the chain was stopped",
                );
                return;
            }
            self.route(action);
        }
    }

    /// The single place where an action meets its handler.
    fn route(&mut self, action: TuiAction) {
        match action {
            TuiAction::Navigation(action) => self.navigation(action),
            TuiAction::Ui(action) => self.ui(action),
            TuiAction::Client(action) => self.client(action),
            TuiAction::App(command) => self.app(command),
            TuiAction::Extension(action) => self.extension_action(&action),
            TuiAction::System(action) => self.system(action),
        }
    }

    // ----- shared helpers -------------------------------------------------------------------

    fn notify(&mut self, level: NoticeLevel, text: impl Into<String>) {
        let now = self.state.now;
        self.state.ui.notifications.push(level, text, now);
        let important = matches!(level, NoticeLevel::Warn | NoticeLevel::Error);
        if important && self.state.ui.prefs.bell && !self.fx.contains(&Effect::Bell) {
            self.fx.push(Effect::Bell);
        }
    }

    /// Issues a client request: registers it as pending and emits the effect.
    /// Returns `None` when an identical read is already in flight or the
    /// pending table is full.
    fn request(&mut self, request: ClientRequest) -> Option<RequestId> {
        let id = self.state.client.begin(&request, self.state.now)?;
        self.fx.push(Effect::Request { id, request });
        Some(id)
    }

    fn current_screen(&self) -> Option<&'a std::sync::Arc<dyn Screen>> {
        self.reg.screens.get(self.state.ui.navigation.current())
    }

    fn open_id(&self) -> Option<SessionId> {
        self.state.session_id().cloned()
    }

    /// Admits actions produced by code owned by `owner` (an extension id, or
    /// `None` for built-in code) according to the extension's grant.
    fn admit(&mut self, owner: Option<&str>, actions: Vec<TuiAction>) {
        let Some(owner) = owner else {
            self.queue.extend(actions);
            return;
        };
        let grant = self
            .reg
            .extension(owner)
            .map(|e| e.grant)
            .unwrap_or_default();
        for action in actions {
            if grant.admits(action.category()) {
                self.queue.push_back(action);
            } else {
                self.notify(
                    NoticeLevel::Warn,
                    format!(
                        "extension `{owner}` is not allowed to perform {:?} actions; ignored",
                        action.category()
                    ),
                );
            }
        }
    }

    fn extension_failed(&mut self, extension: &str, what: &str, panic: &str) {
        if !self
            .state
            .ui
            .failed_extensions
            .iter()
            .any(|e| e == extension)
        {
            self.state.ui.failed_extensions.push(extension.to_owned());
        }
        self.notify(
            NoticeLevel::Error,
            format!("extension `{extension}` failed in {what} and was disabled: {panic}"),
        );
    }

    fn extension_disabled(&self, extension: &str) -> bool {
        self.state
            .ui
            .failed_extensions
            .iter()
            .any(|e| e == extension)
    }

    // ----- input ----------------------------------------------------------------------------

    /// Key scopes active right now, most specific first.
    fn key_scopes(&self) -> Vec<KeyScope> {
        let mut scopes = if self.state.ui.overlays.dialog.is_some() {
            vec![KeyScope::component("dialog")]
        } else {
            self.current_screen()
                .map(|screen| screen.key_scopes(self.state))
                .unwrap_or_default()
        };
        scopes.push(KeyScope::Global);
        scopes
    }

    fn on_key(&mut self, chord: KeyChord) {
        let scopes = self.key_scopes();
        match self.reg.keys.lookup(&scopes, chord) {
            Some(command) => self.run_command(&command.clone(), ""),
            None => self.push(UiAction::Input(chord)),
        }
    }

    fn run_command(&mut self, id: &CommandId, args: &str) {
        let owner = self.reg.commands.get(id).and_then(|c| c.extension.clone());
        let result = match &owner {
            Some(extension) if self.extension_disabled(extension) => {
                Err(CommandError::Unavailable {
                    name: id.to_string(),
                    reason: format!("extension `{extension}` is disabled"),
                })
            }
            Some(extension) => match isolate(|| self.reg.commands.run(id, self.state, args)) {
                Ok(result) => result,
                Err(panic) => {
                    self.extension_failed(&extension.clone(), "a command", &panic);
                    return;
                }
            },
            None => self.reg.commands.run(id, self.state, args),
        };
        self.command_result(owner.as_deref(), result);
    }

    fn run_slash(&mut self, line: &str) {
        let name = line
            .trim()
            .trim_start_matches('/')
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let owner = self
            .reg
            .commands
            .by_slash(&name)
            .and_then(|c| c.extension.clone());
        let result = match &owner {
            Some(extension) if self.extension_disabled(extension) => {
                Err(CommandError::Unavailable {
                    name: format!("/{name}"),
                    reason: format!("extension `{extension}` is disabled"),
                })
            }
            Some(extension) => match isolate(|| self.reg.commands.run_slash(line, self.state)) {
                Ok(result) => result,
                Err(panic) => {
                    self.extension_failed(&extension.clone(), "a command", &panic);
                    return;
                }
            },
            None => self.reg.commands.run_slash(line, self.state),
        };
        self.command_result(owner.as_deref(), result);
    }

    fn command_result(
        &mut self,
        owner: Option<&str>,
        result: Result<Vec<TuiAction>, CommandError>,
    ) {
        match result {
            Ok(actions) => self.admit(owner, actions),
            // Invalid input: tell the user what is wrong and what is accepted.
            Err(error) => self.notify(NoticeLevel::Warn, error.to_string()),
        }
    }

    // ----- time and connection -----------------------------------------------------------------

    fn on_tick(&mut self, now: DateTime<Utc>) {
        self.state.now = now;
        self.state.ui.notifications.expire(now);
        let interval = Duration::seconds(self.state.ui.prefs.refresh_secs.max(1));
        let due = self
            .state
            .ui
            .last_refresh
            .is_none_or(|last| now - last >= interval);
        let closed = matches!(
            self.state.client.connection,
            ConnectionStatus::Closed { .. }
        );
        if due && !closed {
            self.push(ClientAction::Refresh);
        }
    }

    fn on_connection(&mut self, status: ConnectionStatus) {
        if self.state.client.connection == status {
            return;
        }
        match (&self.state.client.connection, &status) {
            (ConnectionStatus::Connected, ConnectionStatus::Reconnecting { .. }) => {
                self.notify(NoticeLevel::Warn, "Connection lost; reconnecting...");
            }
            (ConnectionStatus::Reconnecting { .. }, ConnectionStatus::Connected) => {
                self.notify(NoticeLevel::Success, "Reconnected");
                self.push(ClientAction::Refresh);
            }
            (_, ConnectionStatus::Closed { reason }) => {
                let text = format!("Connection closed: {reason}. Restart the TUI to reconnect");
                self.notify(NoticeLevel::Error, text);
            }
            _ => {}
        }
        self.state.client.connection = status;
    }

    // ----- navigation ------------------------------------------------------------------------

    fn navigation(&mut self, action: NavAction) {
        match action {
            NavAction::To(target) => {
                let Some(route) = self.reg.navigation.get(&target.route) else {
                    self.notify(
                        NoticeLevel::Warn,
                        format!("unknown screen `{}`", target.route),
                    );
                    return;
                };
                let context = self.state.guard_context(target.session.is_some());
                if let Err(reason) = route.check(&context) {
                    self.notify(NoticeLevel::Warn, reason);
                    return;
                }
                if let Some(owner) = &route.extension
                    && self.extension_disabled(owner)
                {
                    self.notify(
                        NoticeLevel::Warn,
                        format!("extension `{owner}` is disabled"),
                    );
                    return;
                }
                if let Some(session) = target.session {
                    self.open_session(session);
                }
                self.state.ui.navigation.go(target.route.clone());
                self.entered();
            }
            NavAction::Back => {
                let nav = &mut self.state.ui.navigation;
                if !nav.back() {
                    let fallback = self
                        .reg
                        .navigation
                        .get(nav.current())
                        .and_then(|route| route.parent.clone());
                    match fallback {
                        Some(parent) => nav.go(parent),
                        None => return,
                    }
                }
                self.entered();
            }
        }
    }

    fn entered(&mut self) {
        let Some(screen) = self.current_screen() else {
            return;
        };
        let owner = screen.route().extension;
        match isolate(|| screen.on_enter(self.state)) {
            Ok(actions) => self.admit(owner.as_deref(), actions),
            Err(panic) => {
                let owner = owner.unwrap_or_else(|| "built-in".to_owned());
                self.extension_failed(&owner, "a screen", &panic);
                self.state.ui.navigation.back();
            }
        }
    }

    // ----- presentation ------------------------------------------------------------------------

    fn ui(&mut self, action: UiAction) {
        match action {
            UiAction::Notify { level, text } => self.notify(level, text),
            UiAction::Confirm {
                title,
                message,
                action,
            } => {
                self.state.ui.overlays.dialog = Some(Dialog::Confirm {
                    title,
                    message,
                    action,
                });
            }
            UiAction::ConfirmYes => {
                if matches!(self.state.ui.overlays.dialog, Some(Dialog::Confirm { .. }))
                    && let Some(Dialog::Confirm { action, .. }) =
                        self.state.ui.overlays.dialog.take()
                {
                    self.queue.push_back(*action);
                }
            }
            UiAction::ShowApproval(id) => {
                if self.state.approval(&id).is_some() {
                    self.state.ui.overlays.dialog = Some(Dialog::Approval(id));
                } else {
                    self.notify(NoticeLevel::Info, "That approval is no longer pending");
                }
            }
            UiAction::CloseOverlay => self.close_dialog(),
            UiAction::SetTheme(id) => {
                if self.reg.themes.get(&id).is_some() {
                    self.state.ui.theme = id;
                } else {
                    let known: Vec<String> = self
                        .reg
                        .themes
                        .ids()
                        .iter()
                        .map(ToString::to_string)
                        .collect();
                    self.notify(
                        NoticeLevel::Warn,
                        format!("unknown theme `{id}` (available: {})", known.join(", ")),
                    );
                }
            }
            UiAction::CycleTheme => {
                self.state.ui.theme = self.reg.themes.next_after(&self.state.ui.theme);
                let text = format!("Theme: {}", self.state.ui.theme);
                self.notify(NoticeLevel::Info, text);
            }
            UiAction::Composer(action) => self.composer(action),
            generic => self.focused(&generic),
        }
    }

    fn close_dialog(&mut self) {
        if let Some(Dialog::Approval(id)) = self.state.ui.overlays.dialog.take() {
            // Dismissing is not deciding: the approval stays pending and the
            // dialog does not pop up again by itself.
            self.state.ui.conversation.dismiss(id);
        }
    }

    /// Routes a generic presentation action to the focused layer: the dialog
    /// when one is open, otherwise the current screen.
    fn focused(&mut self, action: &UiAction) {
        if self.state.ui.overlays.dialog.is_some() {
            if matches!(action, UiAction::Cancel) {
                self.close_dialog();
            }
            return;
        }
        let Some(screen) = self.current_screen() else {
            return;
        };
        let route = screen.route();
        if let Some(owner) = &route.extension
            && self.extension_disabled(owner)
        {
            if matches!(action, UiAction::Cancel) {
                self.push(NavAction::Back);
            }
            return;
        }
        let page = layouts::page_rows(self.state.ui.terminal.size, screen.presentation());
        let state = &mut *self.state;
        let context = UpdateContext {
            app: &state.app,
            client: &state.client,
            commands: &self.reg.commands,
            keys: &self.reg.keys,
            page,
        };
        let ui = &mut state.ui;
        match isolate(|| screen.update(ui, &context, action)) {
            Ok(actions) => self.admit(route.extension.as_deref(), actions),
            Err(panic) => {
                let owner = route.extension.unwrap_or_else(|| "built-in".to_owned());
                self.extension_failed(&owner, "a screen", &panic);
                self.push(NavAction::Back);
            }
        }
    }

    fn composer(&mut self, action: ComposerAction) {
        let primary = self
            .current_screen()
            .is_some_and(|screen| screen.presentation() == Presentation::Primary);
        if !primary {
            return;
        }
        let text = self.state.ui.conversation.composer.text();
        match action {
            ComposerAction::Submit => self.submit(&text),
            ComposerAction::Newline => {
                if is_command_line(&text) {
                    self.submit(&text);
                } else {
                    self.state.ui.conversation.composer.newline();
                }
            }
            ComposerAction::Complete => {
                if let Some(completed) = self.reg.commands.complete_line(self.state, &text) {
                    self.state.ui.conversation.composer.set_text(&completed);
                }
            }
            ComposerAction::HistoryPrev => {
                self.state.ui.conversation.composer.history_prev();
            }
            ComposerAction::HistoryNext => {
                self.state.ui.conversation.composer.history_next();
            }
            ComposerAction::EditQueued => {
                let conversation = &mut self.state.ui.conversation;
                if !conversation.composer.is_empty() {
                    self.notify(
                        NoticeLevel::Info,
                        "Clear or send the current input before editing a queued one",
                    );
                } else if let Some(queued) = conversation.queue.pop_back() {
                    conversation.composer.set_text(&queued.text);
                } else {
                    self.notify(NoticeLevel::Info, "No input is queued");
                }
            }
            ComposerAction::ClearQueue => {
                let dropped = self.state.ui.conversation.queue.len();
                self.state.ui.conversation.queue.clear();
                self.state.ui.conversation.queue_paused = false;
                self.notify(
                    NoticeLevel::Info,
                    format!("{dropped} queued input(s) dropped"),
                );
            }
            ComposerAction::Steer => {
                if let Some(text) = self.state.ui.conversation.composer.take() {
                    self.push(AppCommand::Steer(text));
                }
            }
        }
    }

    fn submit(&mut self, text: &str) {
        if is_command_line(text) {
            let composer = &mut self.state.ui.conversation.composer;
            composer.remember(text);
            composer.clear();
            self.run_slash(text);
        } else if let Some(text) = self.state.ui.conversation.composer.take() {
            self.push(AppCommand::SendMessage(text));
        }
        // Blank input: nothing to send, nothing to report.
    }

    // ----- client requests ----------------------------------------------------------------------

    fn client(&mut self, action: ClientAction) {
        match action {
            ClientAction::Refresh => {
                self.state.ui.last_refresh = Some(self.state.now);
                self.request(ClientRequest::ListSessions);
                self.request(ClientRequest::ListApprovals);
            }
            ClientAction::OpenSession(session) => self.open_session(session),
            ClientAction::CloseSession => self.close_session(),
            ClientAction::ReloadSession => {
                if let Some(session_id) = self.open_id() {
                    let subscribe = self.state.client.caps.subscribe;
                    self.request(ClientRequest::OpenSession {
                        session_id,
                        attach: false,
                        subscribe,
                    });
                }
            }
            ClientAction::LoadHistory => self.load_history(),
            ClientAction::CancelPending => {
                let newest = self
                    .state
                    .client
                    .foreground_pending()
                    .filter(|p| p.request.is_read())
                    .last()
                    .map(|p| (p.id, p.request.label()));
                match newest {
                    Some((id, label)) => {
                        self.state.client.finish(id);
                        self.state.client.stats.cancelled += 1;
                        self.fx.push(Effect::Cancel(id));
                        self.notify(NoticeLevel::Info, format!("Cancelled loading {label}"));
                    }
                    None => self.notify(NoticeLevel::Info, "Nothing to cancel"),
                }
            }
            ClientAction::RetryLast => match self.state.client.last_failure.take() {
                Some(failed) => {
                    let label = failed.request.label();
                    if self.request(failed.request).is_some() {
                        self.notify(NoticeLevel::Info, format!("Retrying {label}"));
                    }
                }
                None => self.notify(NoticeLevel::Info, "Nothing to retry"),
            },
        }
    }

    fn open_session(&mut self, session_id: SessionId) {
        if self.state.session_id() == Some(&session_id)
            || self.state.client.opening() == Some(&session_id)
        {
            return;
        }
        self.close_session();
        let caps = self.state.client.caps;
        self.request(ClientRequest::OpenSession {
            session_id,
            attach: caps.attach,
            subscribe: caps.subscribe,
        });
    }

    /// Drops the open session's subscription and projection, parking the
    /// composer draft. The session itself is untouched on the server.
    fn close_session(&mut self) {
        let opening: Vec<RequestId> = self
            .state
            .client
            .pending
            .iter()
            .filter(|p| matches!(p.request, ClientRequest::OpenSession { .. }))
            .map(|p| p.id)
            .collect();
        for id in opening {
            self.state.client.finish(id);
            self.fx.push(Effect::Cancel(id));
        }
        let Some(view) = self.state.app.open.take() else {
            return;
        };
        let session_id = view.session.id;
        let lost = self.state.ui.conversation.unsent();
        self.state.ui.conversation.park(&session_id);
        self.state.client.subscription = None;
        if matches!(self.state.ui.overlays.dialog, Some(Dialog::Approval(_))) {
            self.state.ui.overlays.dialog = None;
        }
        if lost > 0 {
            self.notify(
                NoticeLevel::Warn,
                format!("{lost} queued input(s) of the previous session were discarded"),
            );
        }
        self.fx.push(Effect::Unsubscribe(session_id));
    }

    fn load_history(&mut self) {
        if !self.state.client.caps.transcript_read {
            self.notify(
                NoticeLevel::Info,
                format!("Older history is {NOT_AVAILABLE} (transcript.read)"),
            );
            return;
        }
        let Some(view) = self.state.view() else {
            return;
        };
        if !view.history_truncated {
            self.notify(NoticeLevel::Info, "The whole history is loaded");
            return;
        }
        let oldest = view
            .history
            .first()
            .map(|entry| entry.sequence)
            .or_else(|| view.turns.first().map(|turn| turn.sequence));
        let request = ClientRequest::LoadHistory {
            session_id: view.session.id.clone(),
            cursor: view.history_cursor.clone(),
            before_sequence: oldest.map(|sequence| sequence.saturating_sub(1)),
        };
        self.request(request);
    }

    // ----- application commands ---------------------------------------------------------------

    fn app(&mut self, command: AppCommand) {
        if let AppCommand::CreateSession(params) = command {
            if self.state.client.caps.create {
                self.request(ClientRequest::CreateSession(params));
            } else {
                self.notify(
                    NoticeLevel::Warn,
                    format!("Creating sessions is {NOT_AVAILABLE}"),
                );
            }
            return;
        }
        if let AppCommand::Archive(session_id) = command {
            self.request(ClientRequest::SessionOp {
                session_id,
                op: SessionOp::Archive,
            });
            return;
        }
        if let AppCommand::Approve { .. } | AppCommand::Reject { .. } = command {
            self.decide(&command);
            return;
        }
        let Some(session_id) = self.open_id() else {
            if let AppCommand::SendMessage(text) = &command {
                // Do not lose what the user typed.
                self.state.ui.conversation.composer.set_text(text);
            }
            self.notify(
                NoticeLevel::Warn,
                "Open a session first (Ctrl+O or /sessions)",
            );
            return;
        };
        let op = match command {
            AppCommand::SendMessage(text) => return self.send_message(session_id, text),
            AppCommand::Steer(text) => return self.steer(session_id, text),
            AppCommand::Interrupt => {
                if self.state.view().is_some_and(|v| v.active_turn().is_none()) {
                    self.notify(NoticeLevel::Info, "No turn is active");
                    return;
                }
                SessionOp::Interrupt
            }
            AppCommand::CancelTurns => SessionOp::Cancel,
            AppCommand::Resume => SessionOp::Resume,
            AppCommand::Fork { title } => SessionOp::Fork { title },
            AppCommand::SetMode(mode) => SessionOp::SetMode(mode),
            AppCommand::Attach => SessionOp::Attach,
            AppCommand::Detach => SessionOp::Detach,
            AppCommand::CreateSession(_)
            | AppCommand::Archive(_)
            | AppCommand::Approve { .. }
            | AppCommand::Reject { .. } => return,
        };
        self.request(ClientRequest::SessionOp { session_id, op });
    }

    fn decide(&mut self, command: &AppCommand) {
        let (approval_id, decision, scope) = match command {
            AppCommand::Approve {
                approval_id,
                for_session,
            } => (
                approval_id.clone(),
                DecisionKind::Approve,
                Some(if *for_session {
                    ApprovalScope::Session
                } else {
                    ApprovalScope::Once
                }),
            ),
            AppCommand::Reject { approval_id } => (approval_id.clone(), DecisionKind::Reject, None),
            _ => return,
        };
        if !self.state.client.caps.approve {
            self.notify(
                NoticeLevel::Warn,
                format!("Deciding approvals from this client is {NOT_AVAILABLE}"),
            );
            return;
        }
        if self.state.approval(&approval_id).is_none() {
            self.notify(NoticeLevel::Info, "That approval is no longer pending");
            return;
        }
        let already = self.state.client.is_pending(|request| {
            matches!(request, ClientRequest::DecideApproval { approval_id: id, .. } if id == &approval_id)
        });
        if !already {
            self.request(ClientRequest::DecideApproval {
                approval_id,
                decision,
                scope,
            });
        }
    }

    /// Sends `text` as a new turn, or queues it locally while a turn is
    /// active or another input is still on its way.
    fn send_message(&mut self, session_id: SessionId, text: String) {
        let key = self.state.client.mint_key();
        let busy = self.state.view().is_some_and(|v| v.active_turn().is_some());
        let conversation = &mut self.state.ui.conversation;
        conversation.queue_paused = false;
        conversation.scroll = 0;
        if !busy && conversation.sending.is_none() && conversation.queue.is_empty() {
            conversation.sending = Some(QueuedInput {
                key: key.clone(),
                text: text.clone(),
            });
            let sent = self.request(ClientRequest::StartTurn {
                session_id,
                key,
                text: text.clone(),
            });
            if sent.is_none() {
                self.state.ui.conversation.sending = None;
                self.state.ui.conversation.composer.set_text(&text);
                self.notify(
                    NoticeLevel::Error,
                    "Too many requests are pending; try again",
                );
            }
            return;
        }
        if conversation.queue.len() >= MAX_QUEUED_INPUTS {
            conversation.composer.set_text(&text);
            self.notify(
                NoticeLevel::Error,
                format!("The queue is full ({MAX_QUEUED_INPUTS}); wait for the active turn"),
            );
            return;
        }
        conversation.queue.push_back(QueuedInput { key, text });
        let position = conversation.queue.len();
        self.notify(
            NoticeLevel::Info,
            format!("Queued (#{position}); sent when the active turn ends"),
        );
    }

    fn steer(&mut self, session_id: SessionId, text: String) {
        let key = self.state.client.mint_key();
        let Some(turn_id) = self
            .state
            .view()
            .and_then(|view| view.running_turn())
            .map(|turn| turn.id.clone())
        else {
            self.state.ui.conversation.composer.set_text(&text);
            self.notify(
                NoticeLevel::Warn,
                "No turn is running; submit the text as a message instead",
            );
            return;
        };
        self.request(ClientRequest::Steer {
            session_id,
            turn_id,
            key,
            text,
        });
    }

    // ----- extensions ---------------------------------------------------------------------------

    fn extension_view(&self) -> ExtensionView {
        let view = self.state.view();
        ExtensionView {
            route: self.state.ui.navigation.current().to_string(),
            session_id: view.map(|v| v.session.id.to_string()),
            session_title: view.map(|v| v.session.title.clone()),
            session_status: view.map(|v| v.session.status.as_str().to_owned()),
            connected: self.state.client.connection == ConnectionStatus::Connected,
        }
    }

    fn extension_action(&mut self, action: &ExtensionAction) {
        self.call_extension(
            &action.extension,
            "an action handler",
            |extension, store, view| extension.handle_action(store, action, view),
        );
    }

    fn on_extension_event(&mut self, event: &ExtensionEvent) {
        self.call_extension(
            &event.extension,
            "an event handler",
            |extension, store, view| extension.handle_event(store, event, view),
        );
    }

    fn call_extension(
        &mut self,
        id: &str,
        what: &str,
        call: impl FnOnce(
            &dyn crate::extensions::TuiExtension,
            &mut serde_json::Value,
            &ExtensionView,
        ) -> Vec<TuiAction>,
    ) {
        let Some(registered) = self.reg.extension(id) else {
            self.notify(NoticeLevel::Warn, format!("unknown extension `{id}`"));
            return;
        };
        if self.extension_disabled(id) {
            return;
        }
        let view = self.extension_view();
        let mut store = self
            .state
            .ui
            .extensions
            .remove(id)
            .unwrap_or(serde_json::Value::Null);
        let outcome = isolate(|| call(registered.extension.as_ref(), &mut store, &view));
        self.state.ui.extensions.insert(id.to_owned(), store);
        match outcome {
            Ok(actions) => self.admit(Some(id), actions),
            Err(panic) => self.extension_failed(id, what, &panic),
        }
    }

    // ----- system -------------------------------------------------------------------------------

    fn system(&mut self, action: SystemAction) {
        match action {
            SystemAction::Quit => {
                let unsent = self.state.ui.conversation.unsent();
                if unsent > 0 {
                    self.state.ui.overlays.dialog = Some(Dialog::Confirm {
                        title: "Quit?".to_owned(),
                        message: format!(
                            "{unsent} queued input(s) have not been sent and will be discarded. \
                             Sessions keep running on the server."
                        ),
                        action: Box::new(TuiAction::System(SystemAction::ForceQuit)),
                    });
                } else {
                    self.system(SystemAction::ForceQuit);
                }
            }
            SystemAction::ForceQuit => {
                self.state.should_quit = true;
                if !self.fx.contains(&Effect::Quit) {
                    self.fx.push(Effect::Quit);
                }
            }
            SystemAction::Bell => self.fx.push(Effect::Bell),
        }
    }

    // ----- invariants ---------------------------------------------------------------------------

    /// Re-establishes the cross-cutting invariants after an event.
    fn settle(&mut self) {
        self.sync_approval_dialog();
        self.flush_queue();
    }

    /// The approval dialog follows the pending approvals of the open session:
    /// it opens for a new one (unless dismissed) and closes when its approval
    /// was resolved, possibly by another client.
    fn sync_approval_dialog(&mut self) {
        if let Some(Dialog::Approval(id)) = &self.state.ui.overlays.dialog {
            if self.state.approval(id).is_none() {
                self.state.ui.overlays.dialog = None;
            }
            return;
        }
        if self.state.ui.overlays.dialog.is_some()
            || self.state.ui.navigation.current().as_str() != routes::CONVERSATION
        {
            return;
        }
        let Some(view) = self.state.view() else {
            return;
        };
        let dismissed = &self.state.ui.conversation.dismissed;
        let next = view
            .pending_approvals
            .iter()
            .find(|a| a.status == ApprovalStatus::Pending && !dismissed.contains(&a.id))
            .map(|a| a.id.clone());
        if let Some(id) = next {
            self.state.ui.overlays.dialog = Some(Dialog::Approval(id));
        }
    }

    /// Sends the next queued input once no turn is active.
    fn flush_queue(&mut self) {
        let Some(view) = self.state.view() else {
            return;
        };
        let conversation = &self.state.ui.conversation;
        let ended = matches!(self.state.client.link(), Some(StreamLink::Ended { .. }));
        if conversation.sending.is_some()
            || conversation.queue_paused
            || conversation.queue.is_empty()
            || view.active_turn().is_some()
            || ended
        {
            return;
        }
        let session_id = view.session.id.clone();
        let Some(next) = self.state.ui.conversation.queue.pop_front() else {
            return;
        };
        let request = ClientRequest::StartTurn {
            session_id,
            key: next.key.clone(),
            text: next.text.clone(),
        };
        if self.request(request).is_some() {
            self.state.ui.conversation.sending = Some(next);
        } else {
            self.state.ui.conversation.queue.push_front(next);
            self.state.ui.conversation.queue_paused = true;
        }
    }
}

impl From<ErrorClass> for NoticeLevel {
    fn from(class: ErrorClass) -> Self {
        match class {
            ErrorClass::InvalidInput | ErrorClass::Connection | ErrorClass::Recoverable => {
                Self::Warn
            }
            ErrorClass::NonRecoverable
            | ErrorClass::Authorization
            | ErrorClass::Application
            | ErrorClass::Extension => Self::Error,
        }
    }
}

#[cfg(test)]
mod tests;
