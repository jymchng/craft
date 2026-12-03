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

#[cfg(test)]
mod composer_keys_tests;
mod controls;
#[cfg(test)]
mod ergonomics_tests;
mod hub;
mod hub_feed;
#[cfg(test)]
mod hub_feed_tests;
mod permissions;
mod responses;
mod subagents;

pub use hub::{LEFT_HINT, dispatch_title};

use std::collections::VecDeque;

use chrono::{DateTime, Duration, Utc};
use craft_protocol::dto::{ApprovalScope, ApprovalStatus, DecisionKind};
use craft_protocol::ids::SessionId;
use crossterm::event::KeyCode;

use crate::actions::{
    AppCommand, ClientAction, ComposerAction, Effect, ExtensionAction, NavAction, NavTarget,
    PromptAction, SystemAction, TuiAction, UiAction,
};
use crate::app::registries::Registries;
use crate::client::{ClientRequest, RequestId, SessionOp};
use crate::commands::keybindings::{KeyChord, KeyScope};
use crate::commands::{CommandError, CommandId, is_command_line};
use crate::components::editor::HistoryContext;
use crate::events::{
    ConnectionStatus, ErrorClass, ExtensionEvent, InputEvent, TerminalEvent, TuiEvent,
};
use crate::extensions::{ExtensionView, isolate};
use crate::layouts;
use crate::navigation::routes;
use crate::screens::conversation::completion::{self, Completion, CompletionKind};
use crate::screens::conversation::composer;
use crate::screens::conversation::prompt::{self, Decision};
use crate::screens::rewind::{PickerOutcome, RewindPicker};
use crate::screens::{Screen, UpdateContext};
use crate::state::controls::file_references;
use crate::state::ui::StashedDraft;
use crate::state::ui::{MAX_FIELD_CHARS, MAX_PASTES, MAX_QUEUED_INPUTS, MAX_SESSION_STACK};
use crate::state::{
    AppState, ApprovalPromptUi, Dialog, NOT_AVAILABLE, NoticeLevel, QueuedInput, StreamLink,
    TypedDraft,
};

/// How long a prompt that interrupts typing ignores decisions (milliseconds).
const PROMPT_GUARD_MS: i64 = 1_000;

/// Actions processed per event before the dispatcher assumes a loop.
const MAX_STEPS: usize = 256;

/// Handles one event: reduces it into the state and returns the effects to
/// execute.
pub fn handle_event(state: &mut AppState, registries: &Registries, event: TuiEvent) -> Vec<Effect> {
    state.client.stats.events = state.client.stats.events.saturating_add(1);
    // A wall-clock tick only needs a new frame when something on screen
    // depends on the time; `on_tick` decides. Everything else redraws.
    let quiet = matches!(event, TuiEvent::Timer(_));
    let mut cx = Cx::new(state, registries);
    let popup_before = cx.popup_open();
    match event {
        TuiEvent::Input(InputEvent::Key(key)) => {
            if let Some(chord) = KeyChord::from_event(&key) {
                cx.on_key(chord);
            }
        }
        TuiEvent::Input(InputEvent::Paste(text)) => cx.push(UiAction::Paste(text)),
        TuiEvent::Input(InputEvent::Scroll(rows)) => cx.push(UiAction::Move(isize::from(rows))),
        TuiEvent::Input(InputEvent::Click(column, row)) => cx.push(UiAction::Click(column, row)),
        TuiEvent::Input(InputEvent::Edited(result)) => cx.edited(result),
        TuiEvent::Application(event) => responses::on_app_event(&mut cx, event),
        TuiEvent::Connection(status) => cx.on_connection(status),
        TuiEvent::Background(response) => responses::on_response(&mut cx, response),
        TuiEvent::Terminal(TerminalEvent::Resize(width, height)) => {
            cx.state.ui.terminal.size = (width, height);
        }
        TuiEvent::Terminal(TerminalEvent::FocusGained) => {
            cx.state.ui.terminal.focused = true;
            cx.state.ui.animation.set_focused(true);
        }
        TuiEvent::Terminal(TerminalEvent::FocusLost) => {
            cx.state.ui.terminal.focused = false;
            cx.state.ui.animation.set_focused(false);
        }
        TuiEvent::Terminal(TerminalEvent::Shutdown) => cx.push(SystemAction::ForceQuit),
        TuiEvent::Terminal(TerminalEvent::Redraw) => {}
        TuiEvent::Timer(now) => cx.on_tick(now),
        TuiEvent::Frame(delta) => cx.state.ui.animation.advance(delta),
        TuiEvent::Extension(event) => cx.on_extension_event(&event),
    }
    let (effects, unchanged) = cx.finish(popup_before);
    // A background refresh that brought nothing new paints nothing.
    if !quiet && !unchanged {
        state.ui.redraw = true;
    }
    effects
}

/// Dispatches one action and returns the effects to execute.
pub fn dispatch(state: &mut AppState, registries: &Registries, action: TuiAction) -> Vec<Effect> {
    let mut cx = Cx::new(state, registries);
    let popup_before = cx.popup_open();
    cx.queue.push_back(action);
    let (effects, _) = cx.finish(popup_before);
    state.ui.redraw = true;
    effects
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
    let (effects, _) = cx.finish(false);
    state.ui.redraw = true;
    effects
}

/// How long a first Esc arms the second one (clear the draft, or open the
/// rewind picker), in milliseconds.
const DOUBLE_ESCAPE_MS: i64 = 800;

/// The dispatcher's working context for one event.
struct Cx<'a> {
    state: &'a mut AppState,
    reg: &'a Registries,
    fx: Vec<Effect>,
    queue: VecDeque<TuiAction>,
    steps: usize,
    /// Set by a background answer that changed nothing on screen.
    unchanged: bool,
}

impl<'a> Cx<'a> {
    fn new(state: &'a mut AppState, reg: &'a Registries) -> Self {
        Self {
            state,
            reg,
            fx: Vec::new(),
            queue: VecDeque::new(),
            steps: 0,
            unchanged: false,
        }
    }

    fn push(&mut self, action: impl Into<TuiAction>) {
        self.queue.push_back(action.into());
    }

    /// Runs the queued actions and the invariants. Returns the effects and
    /// whether the event changed nothing visible.
    fn finish(mut self, popup_before: bool) -> (Vec<Effect>, bool) {
        self.drain();
        self.settle();
        self.drain();
        // A popup that just opened starts at its first row.
        if !popup_before && self.popup_open() {
            self.state.ui.conversation.completion.selected = 0;
        }
        let unchanged = self.unchanged;
        (self.fx, unchanged)
    }

    fn on_conversation(&self) -> bool {
        self.state.ui.navigation.current().as_str() == routes::CONVERSATION
    }

    /// The completion popup for the current composer content, when the
    /// composer has the focus.
    fn completion(&self) -> Option<Completion> {
        if !self.on_conversation() || self.state.ui.overlays.dialog.is_some() {
            return None;
        }
        // Cheap pre-check: most text completes nothing.
        let composer = &self.state.ui.conversation.composer;
        let first = composer.lines().first().map_or("", String::as_str);
        let (_, token) = composer.token_before_cursor();
        if !first.starts_with('/') && !token.starts_with('@') {
            return None;
        }
        completion::completion(self.state, &self.reg.commands)
    }

    fn popup_open(&self) -> bool {
        self.completion().is_some()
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
        let screen_scopes = || {
            self.current_screen()
                .map(|screen| screen.key_scopes(self.state))
                .unwrap_or_default()
        };
        let mut scopes = match &self.state.ui.overlays.dialog {
            Some(Dialog::Confirm { .. }) => vec![KeyScope::component("dialog")],
            Some(Dialog::Rewind(_)) => vec![KeyScope::component("list")],
            // On the conversation the screen itself adds the prompt's scope
            // in front of the composer's; over another screen the prompt
            // has the keys to itself.
            Some(Dialog::Approval(_)) if !self.on_conversation() => {
                let commenting = self.state.ui.conversation.prompt.commenting;
                vec![KeyScope::component(if commenting {
                    "approval-comment"
                } else {
                    "approval"
                })]
            }
            _ => screen_scopes(),
        };
        scopes.push(KeyScope::Global);
        scopes
    }

    fn on_key(&mut self, chord: KeyChord) {
        // Only an immediate second Ctrl+C leaves: any other key disarms.
        if chord != KeyChord::ctrl(KeyCode::Char('c')) {
            self.state.ui.conversation.quit_armed = None;
        }
        // Only an immediate second Left leaves to the hub.
        if chord != KeyChord::plain(KeyCode::Left) {
            self.disarm_left();
        }
        // Only an immediate second Esc clears the draft.
        if chord != KeyChord::plain(KeyCode::Esc) {
            self.state.ui.conversation.clear_armed = None;
        }
        // The second key of a two-key binding (Ctrl+X Ctrl+S). A key the
        // prefix scope does not bind is handled as if no prefix was pressed.
        let prefixed = std::mem::take(&mut self.state.ui.conversation.key_prefix);
        if prefixed
            && self.on_conversation()
            && let Some(command) = self
                .reg
                .keys
                .lookup(&[KeyScope::component(composer::PREFIX_SCOPE)], chord)
        {
            self.run_command(&command.clone(), "");
            return;
        }
        let scopes = self.key_scopes();
        match self.reg.keys.lookup(&scopes, chord) {
            Some(command) => self.run_command(&command.clone(), ""),
            None => self.push(UiAction::Input(chord)),
        }
    }

    /// Runs a command chosen in the palette. A command with a required
    /// argument is written into the composer for the user to complete.
    fn run_from_palette(&mut self, id: &CommandId) {
        let Some(command) = self.reg.commands.get(id) else {
            self.notify(NoticeLevel::Warn, format!("unknown command `{id}`"));
            return;
        };
        if let (Some(slash), true) = (&command.slash, command.arguments.starts_with('<')) {
            let line = format!("/{slash} ");
            if self.on_conversation() {
                self.state.ui.conversation.composer.set_text(&line);
                self.notify(
                    NoticeLevel::Info,
                    format!(
                        "/{slash} needs {}: complete it and press Enter",
                        command.arguments
                    ),
                );
            }
            return;
        }
        self.state.ui.note_command(id);
        self.run_command(&id.clone(), "");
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
        if let Some(activation) = self.skill_line(line) {
            self.push(activation);
            return;
        }
        let name = line
            .trim()
            .trim_start_matches('/')
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let known = self.reg.commands.by_slash(&name);
        let owner = known.and_then(|c| c.extension.clone());
        if let Some(id) = known.map(|c| c.id.clone()) {
            self.state.ui.note_command(&id);
        }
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
        let before = self.state.now;
        let second_changed = now.timestamp() != self.state.now.timestamp();
        self.state.now = now;
        let toasts = self.state.ui.notifications.toasts.len();
        self.state.ui.notifications.expire(now);
        let expired = self.state.ui.notifications.toasts.len() != toasts;
        let conversation = &mut self.state.ui.conversation;
        let disarmed = conversation.quit_armed.is_some_and(|until| now > until);
        if disarmed {
            conversation.quit_armed = None;
        }
        // Redraw only for what the passing of time changes on screen: a
        // notification that is gone, a running turn's timer (once per
        // second), an approval's countdown. An idle screen is not redrawn.
        let timed = self.state.view().is_some_and(|view| {
            view.running_turn().is_some()
                || view
                    .pending_approvals
                    .iter()
                    .any(|a| a.expires_at.is_some())
        }) || self
            .state
            .app
            .approvals
            .iter()
            .any(|a| a.expires_at.is_some());
        let hub = &mut self.state.ui.hub;
        let stop_expired = hub
            .stop_armed
            .as_ref()
            .is_some_and(|(_, until)| now > *until);
        if stop_expired {
            hub.stop_armed = None;
        }
        if hub.left_armed.is_some_and(|until| now > until) {
            hub.left_armed = None;
        }
        // The hub's age column: one redraw when a visible label changes.
        let ages = self.hub_ages_changed(before, now);
        // The agent panel's elapsed digits and the detail view.
        let agents = self.subagents_tick(before, now);
        if expired || disarmed || stop_expired || ages || agents || (second_changed && timed) {
            self.state.ui.redraw = true;
        }
        self.hub_tick(now);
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
                // The server forgot this connection's feed subscription.
                self.state.client.connection = status;
                self.hub_feed_reconnected();
                return;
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
                    // A deliberate switch forgets the way back to a parent.
                    self.state.ui.conversation.session_stack.clear();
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
                    self.state.ui.conversation.dismissed.retain(|d| d != &id);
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
            UiAction::Prompt(action) => self.prompt(action),
            UiAction::RunCommand(id) => self.run_from_palette(&id),
            UiAction::Screen(name) if name == "palette:run" => {
                let palette = &self.state.ui.palette;
                let rows = crate::screens::palette::rows(
                    &self.reg.commands,
                    &self.reg.keys,
                    self.state,
                    &palette.query,
                );
                let chosen = rows.get(palette.selected.min(rows.len().saturating_sub(1)));
                if let Some(row) = chosen {
                    match &row.unavailable {
                        Some(reason) => {
                            let text = format!("{}: {reason}", row.title);
                            self.notify(NoticeLevel::Warn, text);
                        }
                        None => self.run_from_palette(&row.id.clone()),
                    }
                }
            }
            UiAction::ClearOrQuit => self.clear_or_quit(),
            UiAction::Copy(text) => {
                let lines = text.lines().count().max(1);
                let cut = text.len() > crate::terminal::external::MAX_CLIPBOARD_BYTES;
                let note = if !self.state.ui.terminal.capabilities.clipboard {
                    " (sent with OSC 52; this terminal may not support it)"
                } else if cut {
                    " (cut to the first 100 KB)"
                } else {
                    ""
                };
                self.fx.push(Effect::Clipboard(text));
                self.notify(
                    NoticeLevel::Success,
                    format!("Copied {lines} line(s) to the clipboard{note}"),
                );
            }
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

    // ----- approval prompt ---------------------------------------------------------------------

    fn prompt_approval(&self) -> Option<craft_protocol::dto::ApprovalRequest> {
        match &self.state.ui.overlays.dialog {
            Some(Dialog::Approval(id)) => self.state.approval(id).cloned(),
            _ => None,
        }
    }

    fn prompt(&mut self, action: PromptAction) {
        let Some(approval) = self.prompt_approval() else {
            return;
        };
        match action {
            PromptAction::Comment => {
                if prompt::can_decide(self.state, &approval) {
                    self.state.ui.conversation.prompt.commenting = true;
                }
            }
            PromptAction::EndComment(keep) => {
                let ui = &mut self.state.ui.conversation.prompt;
                ui.commenting = false;
                if !keep {
                    ui.comment.clear();
                }
            }
            PromptAction::Pick(number) => {
                let options = prompt::options(&approval);
                if number == 0 || number > options.len() {
                    return;
                }
                self.state.ui.conversation.prompt.selected = number - 1;
                // A digit decides at once, except for a dangerous request:
                // there it only moves the focus and Enter has to confirm.
                // In the agent hub's peek every answer is number-then-Enter
                // (agent-hub-research §10.15 item 1): the row under the
                // cursor may have changed since the user last read it.
                let in_hub = self.state.ui.navigation.current().as_str() == routes::AGENTS;
                if !prompt::is_dangerous(approval.risk_level) && !in_hub {
                    self.prompt(PromptAction::Confirm);
                }
            }
            PromptAction::Confirm => {
                let options = prompt::options(&approval);
                let ui = &self.state.ui.conversation.prompt;
                let Some(option) = options.get(ui.selected.min(options.len().saturating_sub(1)))
                else {
                    return;
                };
                let comment = (!ui.comment.trim().is_empty()).then(|| ui.comment.trim().to_owned());
                let approval_id = approval.id.clone();
                self.push(match option.decision {
                    Decision::Approve(scope) => AppCommand::Approve {
                        approval_id,
                        scope,
                        comment,
                    },
                    Decision::Reject => AppCommand::Reject {
                        approval_id,
                        comment,
                    },
                });
            }
        }
    }

    /// Keys and generic actions while the approval prompt is shown. Returns
    /// false for what the prompt does not use (scrolling goes to the screen).
    fn prompt_input(&mut self, action: &UiAction) -> bool {
        let Some(approval) = self.prompt_approval() else {
            return false;
        };
        let commenting = self.state.ui.conversation.prompt.commenting;
        match action {
            UiAction::Cancel if commenting => self.prompt(PromptAction::EndComment(false)),
            UiAction::Cancel => self.close_dialog(),
            UiAction::Activate if commenting => self.prompt(PromptAction::EndComment(true)),
            UiAction::Activate => self.prompt(PromptAction::Confirm),
            UiAction::Move(delta) if !commenting => {
                let count = prompt::options(&approval).len();
                let ui = &mut self.state.ui.conversation.prompt;
                ui.selected = ui
                    .selected
                    .saturating_add_signed(*delta)
                    .min(count.saturating_sub(1));
            }
            UiAction::Input(chord) if commenting => {
                let comment = &mut self.state.ui.conversation.prompt.comment;
                match chord.code {
                    KeyCode::Backspace => {
                        comment.pop();
                    }
                    _ => {
                        if let Some(c) = chord.text_char()
                            && !c.is_control()
                            && comment.chars().count() < MAX_FIELD_CHARS
                        {
                            comment.push(c);
                        }
                    }
                }
            }
            UiAction::Paste(text) if commenting => {
                let comment = &mut self.state.ui.conversation.prompt.comment;
                let room = MAX_FIELD_CHARS.saturating_sub(comment.chars().count());
                comment.extend(text.chars().filter(|c| !c.is_control()).take(room));
            }
            // The composer is hidden behind the prompt: stray typing must
            // neither decide anything nor end up in the draft.
            UiAction::Input(_) | UiAction::Paste(_) | UiAction::Move(_) => {}
            _ => return false,
        }
        true
    }

    /// Routes a generic presentation action to the focused layer: the dialog
    /// when one is open, otherwise the current screen.
    fn focused(&mut self, action: &UiAction) {
        if self.rewind_input(action) {
            return;
        }
        let confirming = matches!(self.state.ui.overlays.dialog, Some(Dialog::Confirm { .. }));
        if confirming {
            if matches!(action, UiAction::Cancel) {
                self.close_dialog();
            }
            return;
        }
        let prompting = matches!(self.state.ui.overlays.dialog, Some(Dialog::Approval(_)));
        if prompting && self.prompt_input(action) {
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
        let page = layouts::page_rows(self.state, screen.presentation());
        let (theme, glyphs) = layouts::appearance(self.state, self.reg);
        let state = &mut *self.state;
        let context = UpdateContext {
            app: &state.app,
            client: &state.client,
            commands: &self.reg.commands,
            keys: &self.reg.keys,
            theme: &theme,
            glyphs,
            page,
            now: state.now,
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

    // ----- composer ------------------------------------------------------------------------------

    fn composer(&mut self, action: ComposerAction) {
        if !self.on_conversation() {
            return;
        }
        match action {
            ComposerAction::LeaveLeft => self.leave_left(),
            ComposerAction::Submit => self.enter(),
            ComposerAction::Newline => {
                self.state.ui.conversation.search = None;
                self.state.ui.conversation.composer.newline();
            }
            ComposerAction::Complete => self.complete(),
            ComposerAction::Up => self.vertical(true),
            ComposerAction::Down => self.vertical(false),
            ComposerAction::Escape => self.escape(),
            ComposerAction::HistoryPrev => {
                self.state.ui.conversation.composer.history_prev();
            }
            ComposerAction::HistoryNext => {
                self.state.ui.conversation.composer.history_next();
            }
            ComposerAction::EditQueued => {
                if self.take_back_queue() == 0 {
                    self.notify(NoticeLevel::Info, "No input is queued");
                }
            }
            ComposerAction::Prefix => self.state.ui.conversation.key_prefix = true,
            ComposerAction::ClearQueue => {
                let dropped = self.state.ui.conversation.queue.len();
                self.state.ui.conversation.queue.clear();
                self.state.ui.conversation.queue_paused = false;
                self.notify(
                    NoticeLevel::Info,
                    format!("{dropped} queued input(s) dropped"),
                );
            }
            ComposerAction::Steer => self.send_now(),
            ComposerAction::Stash => self.stash(),
            ComposerAction::ExternalEditor => {
                let conversation = &mut self.state.ui.conversation;
                conversation.search = None;
                conversation.shortcuts = false;
                // The editor sees the whole text, pastes included.
                let text = conversation.expand_pastes(&conversation.composer.text());
                self.fx.push(Effect::ExternalEditor(text));
            }
            ComposerAction::Shortcuts => {
                let conversation = &mut self.state.ui.conversation;
                conversation.shortcuts = !conversation.shortcuts;
            }
        }
    }

    /// Ctrl+S: stash the draft, restore the stash, or swap the two; with
    /// neither, open the session browser (the key's meaning elsewhere).
    fn stash(&mut self) {
        let conversation = &mut self.state.ui.conversation;
        let draft = (!conversation.composer.is_empty()).then(|| StashedDraft {
            text: conversation.composer.text(),
            cursor: conversation.composer.cursor(),
            pastes: std::mem::take(&mut conversation.pastes),
        });
        let previous = conversation.stash.take();
        let restore = |conversation: &mut crate::state::ConversationUi, stashed: StashedDraft| {
            conversation.composer.set_text(&stashed.text);
            conversation
                .composer
                .set_cursor(stashed.cursor.0, stashed.cursor.1);
            conversation.pastes = stashed.pastes;
        };
        conversation.search = None;
        let text = match (draft, previous) {
            (None, None) => {
                self.push(TuiAction::navigate(routes::SESSIONS));
                return;
            }
            (Some(draft), previous) => {
                conversation.composer.clear();
                conversation.stash = Some(draft);
                match previous {
                    Some(stashed) => {
                        restore(conversation, stashed);
                        "Draft stashed; the earlier stash is back in the composer"
                    }
                    None => "Draft stashed (Ctrl+S restores it)",
                }
            }
            (None, Some(stashed)) => {
                restore(conversation, stashed);
                "Draft restored"
            }
        };
        if let Some(vim) = conversation.vim.as_mut() {
            vim.reset();
        }
        self.notify(NoticeLevel::Info, text);
    }

    /// The external editor returned.
    fn edited(&mut self, result: Result<String, String>) {
        match result {
            Ok(text) => {
                let conversation = &mut self.state.ui.conversation;
                conversation.composer.begin_change();
                conversation.pastes.clear();
                conversation.composer.set_text(&text);
                if let Some(vim) = conversation.vim.as_mut() {
                    vim.reset();
                }
            }
            Err(problem) => self.notify(NoticeLevel::Warn, format!("External editor: {problem}")),
        }
    }

    /// Takes every queued input back into the composer: one per line, in
    /// queue order, ahead of the draft. Each one becomes a history entry of
    /// its own, since it is no longer on its way. Enter queues the result
    /// again as one input. Returns how many there were.
    ///
    /// The cursor ends after the queued block, where the draft starts
    /// (spec cell U6; unverified until `probe-composer-keys.sh` stage Q2).
    fn take_back_queue(&mut self) -> usize {
        let conversation = &mut self.state.ui.conversation;
        let taken: Vec<QueuedInput> = conversation.queue.drain(..).collect();
        conversation.queue_paused = false;
        if taken.is_empty() {
            return 0;
        }
        let mut queued = Vec::with_capacity(taken.len());
        for item in taken {
            conversation.composer.remember(&item.text);
            // An input with collapsed pastes comes back as it was typed.
            // Paste numbers are never reused, so the placeholders of the
            // inputs and of the draft cannot collide.
            match item.typed {
                Some(typed) if conversation.pastes.len() + typed.pastes.len() <= MAX_PASTES => {
                    conversation.pastes.extend(typed.pastes);
                    queued.push(typed.text);
                }
                _ => queued.push(item.text),
            }
        }
        let block = queued.join("\n");
        let draft = conversation.composer.text();
        let (row, col) = {
            let mut lines = block.split('\n');
            let last = lines.next_back().unwrap_or_default();
            (lines.count(), last.chars().count())
        };
        let text = if draft.is_empty() {
            block
        } else {
            format!("{block}\n{draft}")
        };
        conversation.composer.begin_change();
        conversation.composer.set_text(&text);
        conversation.composer.set_cursor(row, col);
        queued.len()
    }

    /// Send now (Ctrl+X Ctrl+S, Ctrl+Enter): the queued inputs go to the
    /// running turn at once, as one message, and the draft queues behind
    /// them. With nothing queued the draft itself is sent to the turn.
    /// Queued skill activations are commands: they keep waiting for the end
    /// of the turn.
    fn send_now(&mut self) {
        let view = self.state.view();
        let running = view.is_some_and(|v| v.running_turn().is_some());
        let busy = view.is_some_and(|v| v.active_turn().is_some());
        let mark = self.queue_mark();
        let conversation = &mut self.state.ui.conversation;
        if conversation.queue.is_empty() {
            if let Some(text) = conversation.composer.take() {
                let text = conversation.expand_pastes(&text);
                conversation.pastes.clear();
                self.push(AppCommand::Steer(text));
            } else {
                self.notify(NoticeLevel::Info, "Nothing to send to the running turn");
            }
            return;
        }
        if busy && !running {
            self.notify(
                NoticeLevel::Info,
                "The turn has not started yet; queued input is sent when it ends",
            );
            return;
        }
        // The draft goes behind what is queued. A command line stays in the
        // composer: commands are run, not queued.
        let draft = conversation.composer.text();
        let ready = conversation.queue.len();
        let key = self.state.client.mint_key();
        let conversation = &mut self.state.ui.conversation;
        if !draft.trim().is_empty()
            && !is_command_line(&draft)
            && conversation.queue.len() < MAX_QUEUED_INPUTS
        {
            let text = conversation.expand_pastes(&draft);
            conversation.composer.clear();
            let pastes = std::mem::take(&mut conversation.pastes);
            conversation.queue.push_back(QueuedInput {
                key,
                text,
                skills: Vec::new(),
                mark,
                typed: (!pastes.is_empty()).then_some(TypedDraft {
                    text: draft,
                    pastes,
                }),
            });
        }
        conversation.queue_paused = false;
        if !running {
            // No turn: the queue (paused by a failed submission) goes out as
            // the next turn.
            return;
        }
        let Some(text) = self.take_queued_messages(ready) else {
            self.notify(NoticeLevel::Info, "Queued commands run when the turn ends");
            return;
        };
        self.push(AppCommand::Steer(text));
    }

    /// Removes the first `limit` queued inputs that are plain messages from
    /// the queue (skill activations stay), records each in the history, and
    /// returns them joined by line breaks: the one message they are sent as.
    fn take_queued_messages(&mut self, limit: usize) -> Option<String> {
        let conversation = &mut self.state.ui.conversation;
        let mut texts = Vec::new();
        let mut kept = VecDeque::new();
        for (index, queued) in conversation.queue.drain(..).enumerate() {
            if index < limit && queued.skills.is_empty() {
                texts.push(queued.text);
            } else {
                kept.push_back(queued);
            }
        }
        conversation.queue = kept;
        for text in &texts {
            conversation.composer.remember(text);
        }
        (!texts.is_empty()).then(|| texts.join("\n"))
    }

    /// The [`QueuedInput::mark`] of an input queued now.
    fn queue_mark(&self) -> u64 {
        self.state
            .view()
            .and_then(|view| view.items.last())
            .map_or(0, |item| item.item.sequence)
    }

    /// Enter in the composer.
    fn enter(&mut self) {
        let conversation = &mut self.state.ui.conversation;
        if conversation.search.take().is_some() {
            // Enter accepts the match and runs it at once (Tab and Esc
            // accept it for editing).
            let text = conversation.composer.text();
            self.submit(&text);
            return;
        }
        if let Some(completion) = self.completion()
            && self.accept_on_enter(&completion)
        {
            return;
        }
        let conversation = &mut self.state.ui.conversation;
        if conversation.focus.is_some() {
            self.push(TuiAction::screen("toggle"));
            return;
        }
        // A backslash at the end of the input continues on a new line.
        let composer = &mut conversation.composer;
        let (row, col) = composer.cursor();
        let last = row + 1 == composer.lines().len();
        let line = &composer.lines()[row];
        if last && col == line.chars().count() && line.ends_with('\\') {
            composer.backspace();
            composer.newline();
            return;
        }
        let text = composer.text();
        self.submit(&text);
    }

    /// Enter with the completion popup open. Returns false when the input
    /// should simply be submitted.
    fn accept_on_enter(&mut self, completion: &Completion) -> bool {
        let selected = self
            .state
            .ui
            .conversation
            .completion
            .selected
            .min(completion.items.len().saturating_sub(1));
        let Some(candidate) = completion.items.get(selected) else {
            // Nothing to accept (a reference without candidates).
            return false;
        };
        let text = self.state.ui.conversation.composer.text();
        match completion.kind {
            CompletionKind::Command => {
                let typed = text.trim().trim_start_matches('/').to_ascii_lowercase();
                if self.reg.commands.by_slash(&typed).is_some() {
                    return false;
                }
                // Enter runs what the user is typing or has chosen, never a
                // loose match: a misspelt name gets the "did you mean" error.
                let name = candidate.insert.trim().trim_start_matches('/');
                if selected == 0 && !name.starts_with(&typed) {
                    return false;
                }
                if candidate.disabled {
                    let text = format!("{}: {}", candidate.insert.trim(), candidate.detail);
                    self.notify(NoticeLevel::Warn, text);
                } else if candidate.needs_arguments {
                    self.state
                        .ui
                        .conversation
                        .composer
                        .set_text(&candidate.insert);
                } else {
                    let line = candidate.insert.trim().to_owned();
                    self.state.ui.conversation.composer.set_text(&line);
                    self.submit(&line);
                }
            }
            CompletionKind::Argument => {
                self.state
                    .ui
                    .conversation
                    .composer
                    .set_text(&candidate.insert);
            }
            CompletionKind::Reference => {
                self.state
                    .ui
                    .conversation
                    .composer
                    .replace_before_cursor(completion.from, &candidate.insert);
            }
        }
        true
    }

    /// Tab in the composer: complete without running anything.
    fn complete(&mut self) {
        // In the history search Tab accepts the match for editing.
        if self.state.ui.conversation.search.take().is_some() {
            return;
        }
        let Some(completion) = self.completion() else {
            return;
        };
        let selected = self
            .state
            .ui
            .conversation
            .completion
            .selected
            .min(completion.items.len().saturating_sub(1));
        let Some(candidate) = completion.items.get(selected) else {
            return;
        };
        let text = self.state.ui.conversation.composer.text();
        match completion.kind {
            CompletionKind::Reference => self
                .state
                .ui
                .conversation
                .composer
                .replace_before_cursor(completion.from, &candidate.insert),
            _ => {
                // With the first row selected, Tab extends to what all
                // candidates share before it commits to one.
                let shared = (selected == 0)
                    .then(|| self.reg.commands.complete_line(self.state, &text))
                    .flatten();
                let line = shared.unwrap_or_else(|| candidate.insert.clone());
                self.state.ui.conversation.composer.set_text(&line);
            }
        }
    }

    /// Up and Down in the composer: the popup, then the transcript focus,
    /// then the text.
    fn vertical(&mut self, up: bool) {
        if let Some(completion) = self.completion().filter(|c| !c.items.is_empty()) {
            let ui = &mut self.state.ui.conversation.completion;
            let last = completion.items.len() - 1;
            ui.selected = if up {
                ui.selected.min(last).saturating_sub(1)
            } else {
                (ui.selected + 1).min(last)
            };
            return;
        }
        if self.state.ui.conversation.focus.is_some() {
            self.push(TuiAction::screen(if up {
                "focus_prev"
            } else {
                "focus_next"
            }));
            return;
        }
        // Up from the first displayed row takes the queued inputs back
        // (with or without a draft) before it browses the history; on any
        // other row it moves the cursor and leaves the queue alone.
        let width = composer::field_width(&self.state.ui);
        let conversation = &mut self.state.ui.conversation;
        conversation.composer.set_wrap_width(width);
        if up && !conversation.queue.is_empty() && conversation.composer.on_first_row() {
            self.take_back_queue();
            return;
        }
        if up && self.recall_interrupted_prompt() {
            return;
        }
        // Down on an empty composer: the footer pill (Claude Code B9).
        if !up && self.focus_footer() {
            return;
        }
        let code = if up { KeyCode::Up } else { KeyCode::Down };
        self.push(UiAction::Input(KeyChord::plain(code)));
    }

    /// Esc in the composer. A single Esc never discards the draft.
    fn escape(&mut self) {
        if self.popup_open() {
            let text = self.state.ui.conversation.composer.text();
            self.state.ui.conversation.completion.dismissed = Some(text);
            return;
        }
        let conversation = &mut self.state.ui.conversation;
        // Vim: leave insert or visual mode first.
        if let Some(vim) = conversation.vim.as_mut()
            && vim.escape(&mut conversation.composer)
        {
            return;
        }
        if conversation.transcript_search.take().is_some() {
            return;
        }
        if conversation.search.take().is_some() {
            // The match stays in the composer, ready to edit (Ctrl+C
            // brings the original input back).
            return;
        }
        if conversation.focus.take().is_some() {
            return;
        }
        if std::mem::take(&mut conversation.shortcuts) {
            return;
        }
        // Errors stay until they are dismissed; Esc does that too.
        let dismissed = self.state.ui.notifications.dismiss_errors();
        let busy = self.state.view().is_some_and(|v| v.active_turn().is_some());
        if busy {
            // Esc while a turn runs interrupts it. The queue stays: it is
            // sent as the next message once the turn has stopped, and the
            // draft is left alone. (Up and /unqueue take the queue back.)
            // It never arms the rewind picker or the draft clearing.
            self.state.ui.conversation.rewind_armed = None;
            self.state.ui.conversation.clear_armed = None;
            self.state.ui.conversation.interrupted = self
                .state
                .view()
                .and_then(|view| view.active_turn())
                .map(|turn| turn.id.clone());
            self.restore_unanswered_prompt();
            self.push(AppCommand::Interrupt);
            return;
        }
        if !dismissed {
            // Esc Esc with a draft clears it; on an empty composer it opens
            // the rewind picker. The first press arms either.
            if self.clear_on_double_escape() || self.rewind_on_double_escape() {
                return;
            }
            self.push(UiAction::Cancel);
        }
    }

    /// Esc Esc with a draft and no running turn clears the draft and keeps
    /// it in the history, so Up brings it back (Claude Code parity; spec
    /// cell K1). The first press says so and arms the second. Returns
    /// whether the second press cleared.
    fn clear_on_double_escape(&mut self) -> bool {
        let now = self.state.now;
        let drafting = self.on_conversation()
            && self.state.ui.overlays.dialog.is_none()
            && !self.state.ui.conversation.composer.is_empty();
        let conversation = &mut self.state.ui.conversation;
        if !drafting {
            conversation.clear_armed = None;
            return false;
        }
        if conversation.clear_armed.is_some_and(|until| now <= until) {
            conversation.clear_armed = None;
            let draft = conversation.expand_pastes(&conversation.composer.text());
            conversation.composer.remember_cleared(&draft);
            conversation.composer.clear();
            conversation.pastes.clear();
            if let Some(vim) = conversation.vim.as_mut() {
                vim.reset();
            }
            self.notify(NoticeLevel::Info, "Draft cleared (Up brings it back)");
            return true;
        }
        let window = Duration::milliseconds(DOUBLE_ESCAPE_MS);
        conversation.clear_armed = Some(now + window);
        let key = self
            .reg
            .keys
            .chord_for(
                &CommandId::from("composer.escape"),
                &[KeyScope::component("composer")],
            )
            .map_or_else(|| "esc".to_owned(), |chord| chord.hint());
        self.state
            .ui
            .notifications
            .push_hint(format!("{key} again to clear"), now, window);
        false
    }

    /// Esc on a turn that has produced nothing yet gives the prompt back to
    /// an empty composer, to be corrected and sent again (spec cell E4).
    /// The interrupted turn itself stays in the transcript: undoing it is
    /// the rewind picker's job.
    fn restore_unanswered_prompt(&mut self) {
        let conversation = &self.state.ui.conversation;
        if !conversation.composer.is_empty()
            || !conversation.queue.is_empty()
            || conversation.sending.is_some()
            || self.viewing_child()
        {
            return;
        }
        let Some(view) = self.state.view() else {
            return;
        };
        let Some(turn) = view.running_turn() else {
            return;
        };
        let mut prompt = None;
        for item in view
            .items
            .iter()
            .filter(|item| item.item.turn_id.as_ref() == Some(&turn.id))
        {
            if item.item.kind != craft_protocol::dto::ItemKind::UserMessage || prompt.is_some() {
                // Something was produced (or the turn was steered): the
                // prompt stays where it is.
                return;
            }
            prompt = item.text().map(str::to_owned);
        }
        if let Some(text) = prompt.filter(|text| !text.trim().is_empty()) {
            self.state.ui.conversation.composer.set_text(&text);
        }
    }

    /// Up on an empty composer right after this client interrupted a turn
    /// gives that turn's prompt back, in one step, even when the prompt is
    /// not the newest history entry (it was sent by another client, or as
    /// several queued inputs merged into one message). When the newest
    /// entry is that prompt, Up simply recalls it, `History n/m` included.
    ///
    /// Claude Code also rewinds the conversation in the same step (spec
    /// cell E4, changelog 2.1.73). craft's conversation rewind forks the
    /// session (`session.rewind`, ADR 0021), which an arrow key must not
    /// do; the interrupted turn stays, and removing it in place is daemon
    /// work. Returns whether the prompt was given back.
    fn recall_interrupted_prompt(&mut self) -> bool {
        let conversation = &self.state.ui.conversation;
        let Some(interrupted) = conversation.interrupted.clone() else {
            return false;
        };
        if !conversation.composer.is_empty() || conversation.composer.browsing_history() {
            return false;
        }
        let Some(view) = self.state.view() else {
            return false;
        };
        let status = view
            .turns
            .last()
            .filter(|turn| turn.id == interrupted)
            .map(|turn| turn.status);
        if status.is_some_and(|status| !status.is_terminal()) {
            // The interrupt has not landed yet: ask again on the next Up.
            return false;
        }
        let prompt = view
            .items
            .iter()
            .find(|item| {
                item.item.turn_id.as_ref() == Some(&interrupted)
                    && item.item.kind == craft_protocol::dto::ItemKind::UserMessage
            })
            .and_then(|item| item.text())
            .filter(|text| !text.trim().is_empty())
            .map(str::to_owned);
        self.state.ui.conversation.interrupted = None;
        if status != Some(craft_protocol::dto::TurnStatus::Interrupted) {
            return false;
        }
        let Some(prompt) = prompt else {
            return false;
        };
        let composer = &mut self.state.ui.conversation.composer;
        if composer.newest_recall() == Some(prompt.as_str()) {
            // The history walk shows the same text and labels it.
            return false;
        }
        composer.begin_change();
        composer.set_text(&prompt);
        true
    }

    /// Esc Esc on an empty composer with no active turn opens the rewind
    /// picker (Claude Code parity). Returns whether the second press did.
    fn rewind_on_double_escape(&mut self) -> bool {
        let now = self.state.now;
        let idle = self.on_conversation()
            && self.state.ui.overlays.dialog.is_none()
            && self.state.ui.conversation.composer.is_empty()
            && self.state.view().is_some_and(|v| v.active_turn().is_none());
        let conversation = &mut self.state.ui.conversation;
        if !idle {
            conversation.rewind_armed = None;
            return false;
        }
        if conversation.rewind_armed.is_some_and(|until| now <= until) {
            conversation.rewind_armed = None;
            self.push(AppCommand::OpenRewind);
            return true;
        }
        conversation.rewind_armed = Some(now + Duration::milliseconds(DOUBLE_ESCAPE_MS));
        false
    }

    /// Routes a presentation action to the rewind picker when it is open.
    fn rewind_input(&mut self, action: &UiAction) -> bool {
        let Some(Dialog::Rewind(picker)) = self.state.ui.overlays.dialog.as_mut() else {
            return false;
        };
        match picker.reduce(action) {
            PickerOutcome::Stay => {}
            PickerOutcome::Close => self.close_dialog(),
            PickerOutcome::Rewind { to_turn_id, mode } => {
                self.close_dialog();
                self.push(AppCommand::Rewind {
                    to_turn_id,
                    mode,
                    force: false,
                });
            }
        }
        true
    }

    /// Ctrl+C: clear the draft; with nothing to clear, ask before leaving.
    fn clear_or_quit(&mut self) {
        let now = self.state.now;
        let on_hub = self.state.ui.navigation.current().as_str() == routes::AGENTS;
        if on_hub && self.state.ui.overlays.dialog.is_none() && !self.state.ui.hub.input.is_empty()
        {
            let input = &mut self.state.ui.hub.input;
            let text = input.text();
            input.remember_cleared(&text);
            input.clear();
            self.state.ui.conversation.quit_armed = None;
            self.notify(NoticeLevel::Info, "Input cleared (Up brings it back)");
            return;
        }
        let plain_conversation = self.on_conversation() && self.state.ui.overlays.dialog.is_none();
        let conversation = &mut self.state.ui.conversation;
        if plain_conversation && let Some(search) = conversation.search.take() {
            // Ctrl+C cancels the history search: the input is what it was
            // before the search.
            conversation.composer.set_text(&search.saved);
            conversation.quit_armed = None;
            return;
        }
        if plain_conversation && !conversation.composer.is_empty() {
            // Kept for Up, pasted text included, for this run only.
            let draft = conversation.expand_pastes(&conversation.composer.text());
            conversation.composer.remember_cleared(&draft);
            conversation.composer.clear();
            conversation.pastes.clear();
            conversation.search = None;
            conversation.quit_armed = None;
            if let Some(vim) = conversation.vim.as_mut() {
                vim.reset();
            }
            self.notify(NoticeLevel::Info, "Draft cleared (Up brings it back)");
            return;
        }
        if conversation.quit_armed.is_some_and(|until| now <= until) {
            conversation.quit_armed = None;
            self.push(SystemAction::Quit);
            return;
        }
        // The hint is shown exactly as long as the second press counts.
        let window = self.state.ui.animation.specs.toast.hint;
        let window = Duration::from_std(window).unwrap_or_else(|_| Duration::seconds(1));
        self.state.ui.conversation.quit_armed = Some(now + window);
        self.state.ui.notifications.push_hint(
            "Press Ctrl+C again to leave. Sessions keep running on the server.",
            now,
            window,
        );
    }

    fn submit(&mut self, text: &str) {
        let conversation = &mut self.state.ui.conversation;
        conversation.shortcuts = false;
        if let Some(vim) = conversation.vim.as_mut()
            && !text.trim().is_empty()
        {
            vim.reset();
        }
        if is_command_line(text) {
            let conversation = &mut self.state.ui.conversation;
            conversation.composer.remember(text);
            conversation.composer.clear();
            conversation.pastes.clear();
            self.run_slash(text);
        } else if !text.trim().is_empty() {
            // The message enters the history where it is delivered (sent,
            // or taken back from the queue), never when it is only queued.
            let conversation = &mut self.state.ui.conversation;
            let typed = conversation.composer.text();
            let text = conversation.expand_pastes(&typed);
            conversation.composer.clear();
            let pastes = std::mem::take(&mut conversation.pastes);
            conversation.submitted = (!pastes.is_empty()).then_some(TypedDraft {
                text: typed,
                pastes,
            });
            if self.send_feedback(&text) {
                self.state.ui.conversation.submitted = None;
                self.state.ui.conversation.composer.remember(&text);
            } else {
                self.push(AppCommand::SendMessage(text));
            }
        }
        // Blank input: nothing to send, nothing to report.
    }

    // ----- client requests ----------------------------------------------------------------------

    fn client(&mut self, action: ClientAction) {
        match action {
            ClientAction::Refresh => {
                self.state.ui.last_refresh = Some(self.state.now);
                // While the hub's feed is live it keeps both lists current.
                let fed = self.hub_visible() && self.state.ui.hub.feed.keeps_current();
                if !fed {
                    self.request(ClientRequest::ListSessions);
                    self.request(ClientRequest::ListApprovals);
                }
                if self.hub_visible() {
                    self.state.ui.hub.last_poll = Some(self.state.now);
                    self.refresh_peek(false);
                }
            }
            ClientAction::HubPoll => self.hub_poll(),
            ClientAction::SaveHubPreferences => self.hub_prefs_save(),
            ClientAction::LeaveToHub => self.leave_to_hub(),
            ClientAction::PeekSession(session) => self.peek_session(session),
            ClientAction::OpenSession(session) => self.open_session(session),
            ClientAction::OpenChild(session) => {
                if let Some(parent) = self.open_id() {
                    let stack = &mut self.state.ui.conversation.session_stack;
                    if stack.len() >= MAX_SESSION_STACK {
                        stack.remove(0);
                    }
                    stack.push(parent);
                }
                self.open_session(session);
                self.state.ui.navigation.go(routes::CONVERSATION.into());
            }
            ClientAction::Back => match self.state.ui.conversation.session_stack.pop() {
                Some(parent) => {
                    self.open_session(parent);
                    self.state.ui.navigation.go(routes::CONVERSATION.into());
                }
                None => self.notify(NoticeLevel::Info, "No parent session to return to"),
            },
            ClientAction::LoadTasks => {
                if let Some(session_id) = self.open_id() {
                    self.request(ClientRequest::ListProcesses {
                        session_id: session_id.clone(),
                    });
                    self.request(ClientRequest::SessionTree { session_id });
                }
            }
            ClientAction::LoadWorkspaces => {
                self.request(ClientRequest::ListWorkspaces);
            }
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
            action @ (ClientAction::LoadModels
            | ClientAction::LoadContext
            | ClientAction::LoadUsage
            | ClientAction::LoadWorkspaceDiff
            | ClientAction::LoadFileDiff(_)) => self.control_read(action),
            action @ (ClientAction::LoadPolicies | ClientAction::LoadSkills) => {
                self.permission_read(&action);
            }
            ClientAction::Subagents(read) => self.subagent_read(read),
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
        controls::session_changed(self, None);
        permissions::session_changed(self, None);
        let lost = self.state.ui.conversation.unsent();
        self.state.ui.conversation.park(&session_id);
        self.state.client.subscription = None;
        self.state.app.tree = None;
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
        if let AppCommand::Subagent(command) = command {
            return self.subagent_command(command);
        }
        // While a child opened from the agent panel is shown, the composer
        // messages that child (queued or resumed, never a plain turn).
        if let AppCommand::SendMessage(text) = &command
            && self.viewing_child()
        {
            self.state.ui.conversation.composer.remember(text);
            return self.subagent_command(crate::actions::SubagentCommand::Message(text.clone()));
        }
        match command {
            AppCommand::Dispatch(text) => return self.hub_dispatch(text),
            AppCommand::RenameSession { session_id, title } => {
                return self.hub_rename(session_id, title);
            }
            AppCommand::Stop(session_id) => return self.hub_stop(session_id),
            _ => {}
        }
        let Some(session_id) = self.open_id() else {
            match &command {
                // Do not lose what the user typed.
                AppCommand::SendMessage(text) | AppCommand::ActivateSkill { line: text, .. } => {
                    self.state.ui.conversation.composer.set_text(text);
                }
                _ => {}
            }
            self.notify(
                NoticeLevel::Warn,
                "Open a session first (Ctrl+S or /sessions)",
            );
            return;
        };
        let op = match command {
            AppCommand::OpenRewind => {
                self.state.ui.overlays.dialog = Some(Dialog::Rewind(Box::new(
                    RewindPicker::loading(session_id.clone()),
                )));
                self.request(ClientRequest::ListCheckpoints { session_id });
                return;
            }
            AppCommand::Rewind {
                to_turn_id,
                mode,
                force,
            } => {
                self.request(ClientRequest::Rewind {
                    session_id,
                    to_turn_id,
                    mode,
                    force,
                });
                return;
            }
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
            AppCommand::Rename(title) => SessionOp::Rename { title },
            AppCommand::SetModel(change) => return self.set_model(session_id, change),
            AppCommand::Compact(instructions) => return self.compact(session_id, instructions),
            command @ (AppCommand::CyclePermissionMode
            | AppCommand::SetPermissionMode(_)
            | AppCommand::Plan(_)
            | AppCommand::RevokeGrant(_)
            | AppCommand::ActivateSkill { .. }) => {
                return self.permission_command(session_id, command);
            }
            AppCommand::CreateSession(_)
            | AppCommand::Archive(_)
            | AppCommand::Approve { .. }
            | AppCommand::Reject { .. }
            | AppCommand::Dispatch(_)
            | AppCommand::RenameSession { .. }
            | AppCommand::Stop(_)
            | AppCommand::Subagent(_) => return,
        };
        self.request(ClientRequest::SessionOp { session_id, op });
    }

    fn decide(&mut self, command: &AppCommand) {
        let (approval_id, decision, scope, comment) = match command {
            AppCommand::Approve {
                approval_id,
                scope,
                comment,
            } => (
                approval_id.clone(),
                DecisionKind::Approve,
                Some(*scope),
                comment.clone(),
            ),
            AppCommand::Reject {
                approval_id,
                comment,
            } => (
                approval_id.clone(),
                DecisionKind::Reject,
                None,
                comment.clone(),
            ),
            _ => return,
        };
        if !self.state.client.caps.approve {
            self.notify(
                NoticeLevel::Warn,
                format!("Deciding approvals from this client is {NOT_AVAILABLE}"),
            );
            return;
        }
        let Some(approval) = self.state.approval(&approval_id).cloned() else {
            self.notify(NoticeLevel::Info, "That approval is no longer pending");
            return;
        };
        let ui = &self.state.ui.conversation.prompt;
        if ui.approval.as_ref() == Some(&approval_id)
            && ui.guarded_until.is_some_and(|until| self.state.now < until)
        {
            self.notify(
                NoticeLevel::Info,
                "The request appeared while you were typing: press the key again to decide",
            );
            self.state.ui.conversation.prompt.guarded_until = None;
            return;
        }
        if !prompt::can_decide(self.state, &approval) {
            self.notify(
                NoticeLevel::Warn,
                "This client is attached without the right to decide approvals",
            );
            return;
        }
        // Never approve what is not shown in full (the hub's prompt shares
        // its rows with the list).
        if decision == DecisionKind::Approve && !self.hub_prompt_fits() {
            self.notify(
                NoticeLevel::Warn,
                "The whole request does not fit here: open the session (Esc, then Enter) or \
                 enlarge the terminal to read it before approving; r still rejects",
            );
            return;
        }
        // A wider scope is only sent when the request offers it.
        if let Some(scope) = scope
            && scope != ApprovalScope::Once
            && !prompt::offered_scopes(&approval).contains(&scope)
        {
            self.notify(
                NoticeLevel::Warn,
                format!("The server does not offer \"approve for {scope}\" for this request"),
            );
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
                comment,
            });
            if decision == DecisionKind::Reject {
                self.expect_feedback(&approval);
            }
        }
    }

    /// Sends `text` as a new turn, or queues it locally while a turn is
    /// active or another input is still on its way.
    ///
    /// A message enters the input history when it is on its way to the
    /// server, never while it is only queued: a queued input can still be
    /// dropped or taken back.
    fn send_message(&mut self, session_id: SessionId, text: String) {
        if self.send_turn(session_id, text.clone(), Vec::new()) {
            self.state.ui.conversation.composer.remember(&text);
        }
    }

    /// [`Self::send_message`] with skills activated for the turn. Returns
    /// true when the turn was requested at once, false when the input was
    /// queued or handed back.
    fn send_turn(
        &mut self,
        session_id: SessionId,
        text: String,
        skills: Vec<craft_protocol::dto::SkillActivation>,
    ) -> bool {
        let key = self.state.client.mint_key();
        let busy = self.state.view().is_some_and(|v| v.active_turn().is_some());
        let mark = self.queue_mark();
        self.state.ui.notifications.dismiss_errors();
        let conversation = &mut self.state.ui.conversation;
        // The typed form belongs to this text only; anything else drops it.
        let typed = conversation
            .submitted
            .take()
            .filter(|typed| typed.expanded() == text);
        conversation.interrupted = None;
        conversation.queue_paused = false;
        conversation.scroll = 0;
        if !busy && conversation.sending.is_none() && conversation.queue.is_empty() {
            conversation.sending = Some(QueuedInput {
                key: key.clone(),
                text: text.clone(),
                skills: skills.clone(),
                mark,
                typed: None,
            });
            let references = file_references(&self.state.app.controls, &text);
            let sent = self.request(ClientRequest::StartTurn {
                session_id,
                key,
                text: text.clone(),
                skills,
                references,
            });
            if sent.is_none() {
                self.state.ui.conversation.sending = None;
                self.state.ui.conversation.give_back(&text, typed);
                self.notify(
                    NoticeLevel::Error,
                    "Too many requests are pending; try again",
                );
            }
            return sent.is_some();
        }
        if conversation.queue.len() >= MAX_QUEUED_INPUTS {
            conversation.give_back(&text, typed);
            self.notify(
                NoticeLevel::Error,
                format!("The queue is full ({MAX_QUEUED_INPUTS}); wait for the active turn"),
            );
            return false;
        }
        conversation.queue.push_back(QueuedInput {
            key,
            text,
            skills,
            mark,
            typed,
        });
        let position = conversation.queue.len();
        self.notify(
            NoticeLevel::Info,
            format!(
                "Queued (#{position}); sent after the running tool calls or when the turn ends"
            ),
        );
        false
    }

    /// Sends `text` into the running turn (`turn.steer`): the runtime reads
    /// it at its next tool round or before it settles on a final answer.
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
        let sent = self.request(ClientRequest::Steer {
            session_id,
            turn_id,
            key,
            text: text.clone(),
        });
        if sent.is_none() {
            self.requeue_unsent(text);
            self.notify(
                NoticeLevel::Warn,
                "Too many requests are pending; the text waits in the queue",
            );
        }
    }

    /// Puts text that could not be sent into the running turn at the head
    /// of the queue: it goes out when the turn ends. Nothing typed is lost.
    pub(super) fn requeue_unsent(&mut self, text: String) {
        let key = self.state.client.mint_key();
        self.state.ui.conversation.queue.push_front(QueuedInput {
            key,
            text,
            skills: Vec::new(),
            mark: QueuedInput::AT_TURN_END,
            typed: None,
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
        self.hub_feed_follow();
        self.sync_approval_dialog();
        self.sync_prompt();
        self.flush_queue();
        self.deliver_mid_turn();
        self.sync_history();
        self.settle_listing();
        self.settle_subagents();
    }

    /// Tags the composer history with the open session and its workspace,
    /// and hands newly remembered inputs to the host's store.
    fn sync_history(&mut self) {
        let context = self
            .state
            .view()
            .map(|view| HistoryContext {
                workspace: view
                    .session
                    .workspace_id
                    .as_ref()
                    .map(ToString::to_string)
                    .or_else(|| view.session.project_id.as_ref().map(ToString::to_string)),
                session: Some(view.session.id.to_string()),
            })
            .unwrap_or_default();
        let composer = &mut self.state.ui.conversation.composer;
        composer.set_history_context(context);
        let unsaved = composer.take_unsaved();
        if self.state.ui.prefs.persist_history {
            self.fx
                .extend(unsaved.into_iter().map(Effect::RememberPrompt));
        }
    }

    /// The prompt's selection and comment belong to one approval: when
    /// another one is shown, the focus goes to that request's safe default.
    fn sync_prompt(&mut self) {
        let shown = match &self.state.ui.overlays.dialog {
            Some(Dialog::Approval(id)) => Some(id.clone()),
            _ => None,
        };
        if self.state.ui.conversation.prompt.approval == shown {
            return;
        }
        let selected = shown
            .as_ref()
            .and_then(|id| self.state.approval(id))
            .map_or(0, prompt::default_option);
        // A prompt that takes the composer's place in the middle of a
        // sentence ignores decisions for a moment.
        let typing = shown.is_some() && !self.state.ui.conversation.composer.is_empty();
        self.state.ui.conversation.prompt = ApprovalPromptUi {
            approval: shown,
            selected,
            comment: String::new(),
            commenting: false,
            guarded_until: typing.then(|| self.state.now + Duration::milliseconds(PROMPT_GUARD_MS)),
        };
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

    /// Sends what is queued once no turn is active: the queued messages as
    /// one turn, joined by line breaks in the order they were typed. A
    /// queued skill activation is a command and runs as a turn of its own.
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
        let Some(mut next) = self.state.ui.conversation.queue.pop_front() else {
            return;
        };
        let conversation = &mut self.state.ui.conversation;
        if next.skills.is_empty() {
            conversation.composer.remember(&next.text);
            while conversation
                .queue
                .front()
                .is_some_and(|queued| queued.skills.is_empty())
            {
                let Some(more) = conversation.queue.pop_front() else {
                    break;
                };
                conversation.composer.remember(&more.text);
                next.text.push('\n');
                next.text.push_str(&more.text);
            }
            next.typed = None;
        }
        let request = ClientRequest::StartTurn {
            session_id,
            key: next.key.clone(),
            text: next.text.clone(),
            skills: next.skills.clone(),
            references: file_references(&self.state.app.controls, &next.text),
        };
        if self.request(request).is_some() {
            self.state.ui.conversation.sending = Some(next);
        } else {
            self.state.ui.conversation.queue.push_front(next);
            self.state.ui.conversation.queue_paused = true;
        }
    }

    /// Queued messages reach the running turn when its tool calls finish:
    /// once a tool result arrives after a message was queued (and no call is
    /// still open), the messages queued before it are sent into the turn as
    /// one `turn.steer`, which the runtime reads at that tool-round
    /// boundary. Until then they can be taken back. What is still queued
    /// when the turn ends is sent by [`Self::flush_queue`].
    fn deliver_mid_turn(&mut self) {
        let conversation = &self.state.ui.conversation;
        if conversation.queue.is_empty() || conversation.queue_paused {
            return;
        }
        let Some(view) = self.state.view() else {
            return;
        };
        let Some(turn) = view
            .running_turn()
            .filter(|turn| turn.status == craft_protocol::dto::TurnStatus::Running)
        else {
            return;
        };
        let Some(boundary) = tool_round_boundary(view, &turn.id) else {
            return;
        };
        let ready = conversation
            .queue
            .iter()
            .take_while(|queued| queued.skills.is_empty() && queued.mark < boundary)
            .count();
        let session_id = view.session.id.clone();
        if let Some(text) = self.take_queued_messages(ready) {
            self.steer(session_id, text);
        }
    }
}

/// The sequence of the newest tool result of turn `turn_id`, when every
/// tool call of the turn has its result: the point where the runtime starts
/// the next model round. `None` while a call is open or no tool ran.
fn tool_round_boundary(
    view: &crate::state::session::SessionView,
    turn_id: &craft_protocol::ids::TurnId,
) -> Option<u64> {
    use craft_protocol::dto::ItemKind;
    let (mut calls, mut results, mut newest) = (0usize, 0usize, None);
    for item in view.items.iter().rev() {
        match &item.item.turn_id {
            Some(id) if id == turn_id => {}
            // Items are in sequence order: an older turn ends the scan.
            Some(_) => break,
            None => continue,
        }
        match item.item.kind {
            ItemKind::ToolCall => calls += 1,
            ItemKind::ToolResult if item.in_progress() => return None,
            ItemKind::ToolResult => {
                results += 1;
                newest.get_or_insert(item.item.sequence);
            }
            _ => {}
        }
    }
    newest.filter(|_| results >= calls)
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
