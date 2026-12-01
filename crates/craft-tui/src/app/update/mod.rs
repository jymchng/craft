//! The reducer: `(State, Action) -> Effects`.
//!
//! [`update`] is the only place where the presentation model changes. It is
//! synchronous, performs no I/O and never blocks, which is what makes "input
//! handling must not block event processing" (PRD §17.3) true by
//! construction: a key press and a server event are both just actions handled
//! in a few microseconds.
//!
//! The module is split by the origin of the action:
//!
//! * `keys`: keyboard and paste (through the keymap) and slash commands;
//! * `server`: results of protocol calls and session stream events;
//! * this file: time, connection changes, shared operations and the
//!   invariants re-established after every action ([`post`]).

mod keys;
mod server;

use chrono::{DateTime, Duration, Utc};
use craft_protocol::dto::ApprovalStatus;
use craft_protocol::ids::SessionId;

use super::action::{Action, Effect, SessionOp};
use super::command::DebugTab;
use super::session::StreamLink;
use super::state::{
    Connection, DebugState, MAX_QUEUED_INPUTS, Modal, NOT_AVAILABLE, Overlay, PendingOp,
    ProcessState, QueuedInput, RuntimeState, Screen, State, ToastLevel, TreeState, WizardState,
};
use super::state::Loadable;
use crate::app::action::DebugQuery;

/// Seconds between `process.logs` polls while following a process.
const LOG_POLL_SECS: i64 = 1;

/// Effects to run when the TUI starts: load the dashboard (and open the
/// requested session, if any).
pub fn init(state: &mut State, open_session: Option<SessionId>) -> Vec<Effect> {
    let mut fx = Vec::new();
    refresh_dashboard(state, &mut fx);
    if let Some(session_id) = open_session {
        open(state, &mut fx, session_id);
    }
    fx
}

/// Applies one action to the model and returns the effects to execute.
pub fn update(state: &mut State, action: Action) -> Vec<Effect> {
    let mut fx = Vec::new();
    match action {
        Action::Key(key) => keys::on_key(state, &key, &mut fx),
        Action::Paste(text) => keys::on_paste(state, &text),
        Action::Resize(width, height) => state.size = (width, height),
        Action::Tick(now) => tick(state, now, &mut fx),
        Action::Shutdown => {
            state.should_quit = true;
            fx.push(Effect::Quit);
        }
        Action::Connection(connection) => on_connection(state, connection, &mut fx),
        other => server::on_result(state, other, &mut fx),
    }
    post(state, &mut fx);
    fx
}

/// Invariants re-established after every action.
fn post(state: &mut State, fx: &mut Vec<Effect>) {
    state.dashboard.clamp_selection();
    sync_approval_modal(state);
    flush_queue(state, fx);
    clamp_overlay(state);
}

fn tick(state: &mut State, now: DateTime<Utc>, fx: &mut Vec<Effect>) {
    state.now = now;
    state.toasts.retain(|toast| toast.expires_at > now);
    let due = state
        .dashboard
        .last_refresh
        .is_none_or(|last| now - last >= Duration::seconds(state.settings.refresh_secs.max(1)));
    if due && !state.dashboard.loading {
        refresh_dashboard(state, fx);
    }
    poll_process_logs(state, fx);
}

fn poll_process_logs(state: &mut State, fx: &mut Vec<Effect>) {
    let now = state.now;
    let Some(session) = &state.session else {
        return;
    };
    let Some(Overlay::Processes(processes)) = &mut state.overlay else {
        return;
    };
    let due = processes
        .last_poll
        .is_none_or(|last| now - last >= Duration::seconds(LOG_POLL_SECS));
    if !processes.follow || processes.unavailable || !due {
        return;
    }
    if let Some(process) = session.view.processes.get(processes.selected) {
        processes.last_poll = Some(now);
        let key = super::session::LogKey::Process(process.id.to_string());
        fx.push(Effect::LoadProcessLogs {
            process_id: process.id.clone(),
            offset: session.view.log(&key).map(|log| log.next_offset),
        });
    }
}

fn on_connection(state: &mut State, connection: Connection, fx: &mut Vec<Effect>) {
    if state.connection == connection {
        return;
    }
    match (&state.connection, &connection) {
        (Connection::Connected, Connection::Reconnecting { .. }) => {
            notify(state, fx, ToastLevel::Warn, "Connection lost; reconnecting...");
        }
        (Connection::Reconnecting { .. }, Connection::Connected) => {
            notify(state, fx, ToastLevel::Success, "Reconnected");
            refresh_dashboard(state, fx);
        }
        (_, Connection::Closed { reason }) => {
            let text = format!("Connection closed: {reason}");
            notify(state, fx, ToastLevel::Error, text);
        }
        _ => {}
    }
    state.connection = connection;
}

/// Shows a toast and, for warnings and errors, rings the bell when enabled.
/// Notifications never take the focus and never block input.
pub(super) fn notify(
    state: &mut State,
    fx: &mut Vec<Effect>,
    level: ToastLevel,
    text: impl Into<String>,
) {
    state.toast(level, text);
    let important = matches!(level, ToastLevel::Warn | ToastLevel::Error);
    if important && state.settings.bell && !fx.contains(&Effect::Bell) {
        fx.push(Effect::Bell);
    }
}

pub(super) fn refresh_dashboard(state: &mut State, fx: &mut Vec<Effect>) {
    state.dashboard.loading = true;
    state.dashboard.last_refresh = Some(state.now);
    fx.push(Effect::LoadSessions);
    fx.push(Effect::LoadApprovals);
}

/// Opens `session_id` (or just shows it when it is already open).
pub(super) fn open(state: &mut State, fx: &mut Vec<Effect>, session_id: SessionId) {
    state.overlay = None;
    state.screen = Screen::Session;
    if state.current_session_id() == Some(&session_id) {
        return;
    }
    close_current(state, fx);
    state.opening = Some(session_id.clone());
    fx.push(Effect::OpenSession {
        session_id,
        attach: state.caps().attach,
        subscribe: state.caps().subscribe,
    });
}

/// Drops the open session's subscription and local state. The session itself
/// is untouched.
pub(super) fn close_current(state: &mut State, fx: &mut Vec<Effect>) {
    if let Some(previous) = state.session.take() {
        let lost = previous.ui.queue.len() + usize::from(previous.ui.sending.is_some());
        if lost > 0 {
            let text = format!("{lost} queued input(s) of the previous session were discarded");
            notify(state, fx, ToastLevel::Warn, text);
        }
        fx.push(Effect::CloseSession {
            session_id: previous.view.session.id,
        });
    }
    if matches!(state.modal, Some(Modal::Approval(_))) {
        state.modal = None;
    }
}

pub(super) fn request_quit(state: &mut State, fx: &mut Vec<Effect>) {
    let queued = state
        .session
        .as_ref()
        .map_or(0, |s| s.ui.queue.len() + usize::from(s.ui.sending.is_some()));
    if queued > 0 {
        state.modal = Some(Modal::Confirm {
            title: "Quit?".to_owned(),
            message: format!(
                "{queued} queued input(s) have not been sent and will be discarded. \
                 Sessions keep running on the server."
            ),
            op: PendingOp::Quit,
        });
    } else {
        state.should_quit = true;
        fx.push(Effect::Quit);
    }
}

pub(super) fn confirm(state: &mut State, title: &str, message: String, op: PendingOp) {
    state.modal = Some(Modal::Confirm {
        title: title.to_owned(),
        message,
        op,
    });
}

/// Runs a confirmed destructive operation.
pub(super) fn run_pending(state: &mut State, fx: &mut Vec<Effect>, op: PendingOp) {
    match op {
        PendingOp::Archive(session_id) => fx.push(Effect::SessionOp {
            session_id,
            op: SessionOp::Archive,
        }),
        PendingOp::Cancel(session_id) => fx.push(Effect::SessionOp {
            session_id,
            op: SessionOp::Cancel,
        }),
        PendingOp::StopProcess(process_id) => fx.push(Effect::ProcessOp {
            process_id,
            op: super::action::ProcessOp::Stop,
        }),
        PendingOp::RestartProcess(process_id) => fx.push(Effect::ProcessOp {
            process_id,
            op: super::action::ProcessOp::Restart,
        }),
        PendingOp::SignalProcess(process_id) => fx.push(Effect::ProcessOp {
            process_id,
            op: super::action::ProcessOp::Signal("SIGINT".to_owned()),
        }),
        PendingOp::Quit => {
            state.should_quit = true;
            fx.push(Effect::Quit);
        }
    }
}

/// Submits `text` as a new turn, or queues it locally while a turn is active.
pub(super) fn submit_text(state: &mut State, fx: &mut Vec<Effect>, text: String) {
    let key = state.mint_key();
    let Some(session) = &mut state.session else {
        return;
    };
    session.ui.queue_paused = false;
    session.ui.scroll = 0;
    let busy = session.view.active_turn().is_some() || session.ui.sending.is_some();
    if !busy && session.ui.queue.is_empty() {
        session.ui.sending = Some(QueuedInput {
            key: key.clone(),
            text: text.clone(),
        });
        fx.push(Effect::StartTurn {
            session_id: session.view.session.id.clone(),
            key,
            text,
        });
        return;
    }
    if session.ui.queue.len() >= MAX_QUEUED_INPUTS {
        session.ui.editor.set_text(&text);
        notify(
            state,
            fx,
            ToastLevel::Error,
            format!("Queue is full ({MAX_QUEUED_INPUTS}); wait for the active turn"),
        );
        return;
    }
    session.ui.queue.push_back(QueuedInput { key, text });
    let position = session.ui.queue.len();
    state.toast(
        ToastLevel::Info,
        format!("Queued (#{position}); it is sent when the active turn ends. Alt+Up edits it"),
    );
}

/// Sends the next queued input once no turn is active.
fn flush_queue(state: &mut State, fx: &mut Vec<Effect>) {
    let Some(session) = &mut state.session else {
        return;
    };
    let ui = &mut session.ui;
    if ui.sending.is_some()
        || ui.queue_paused
        || ui.queue.is_empty()
        || session.view.active_turn().is_some()
        || matches!(session.view.link, StreamLink::Ended { .. })
    {
        return;
    }
    if let Some(next) = ui.queue.pop_front() {
        fx.push(Effect::StartTurn {
            session_id: session.view.session.id.clone(),
            key: next.key.clone(),
            text: next.text.clone(),
        });
        ui.sending = Some(next);
    }
}

/// Sends `text` to the running turn (`turn.steer`).
pub(super) fn steer(state: &mut State, fx: &mut Vec<Effect>, text: String) -> bool {
    let key = state.mint_key();
    let Some(session) = &state.session else {
        return false;
    };
    let Some(turn) = session.view.running_turn() else {
        notify(
            state,
            fx,
            ToastLevel::Warn,
            "No running turn to steer; submit a message instead",
        );
        return false;
    };
    fx.push(Effect::Steer {
        session_id: session.view.session.id.clone(),
        turn_id: turn.id.clone(),
        key,
        text,
    });
    true
}

pub(super) fn interrupt(state: &mut State, fx: &mut Vec<Effect>) {
    let Some(session) = &state.session else {
        return;
    };
    if session.view.active_turn().is_none() {
        state.toast(ToastLevel::Info, "No active turn. Ctrl+Q quits the TUI");
        return;
    }
    fx.push(Effect::SessionOp {
        session_id: session.view.session.id.clone(),
        op: SessionOp::Interrupt,
    });
}

pub(super) fn load_history(state: &mut State, fx: &mut Vec<Effect>) {
    let transcript_read = state.caps().transcript_read;
    let Some(session) = &mut state.session else {
        return;
    };
    if !transcript_read {
        state.toast(
            ToastLevel::Info,
            format!("Older history is {NOT_AVAILABLE} (transcript.read)"),
        );
        return;
    }
    if session.ui.loading_history {
        return;
    }
    if !session.view.history_truncated {
        state.toast(ToastLevel::Info, "The whole history is loaded");
        return;
    }
    session.ui.loading_history = true;
    let oldest_loaded = session
        .view
        .history
        .first()
        .map(|entry| entry.sequence)
        .or_else(|| session.view.turns.first().map(|turn| turn.sequence));
    fx.push(Effect::LoadHistory {
        session_id: session.view.session.id.clone(),
        cursor: session.view.history_cursor.clone(),
        before_sequence: oldest_loaded.map(|sequence| sequence.saturating_sub(1)),
    });
}

// ----- overlays --------------------------------------------------------------------------------

pub(super) fn open_help(state: &mut State) {
    state.overlay = match state.overlay {
        Some(Overlay::Help { .. }) => None,
        _ => Some(Overlay::Help { scroll: 0 }),
    };
}

pub(super) fn open_approvals(state: &mut State) {
    state.overlay = Some(Overlay::Approvals { selected: 0 });
}

pub(super) fn open_tree(state: &mut State, fx: &mut Vec<Effect>, origin: Option<SessionId>) {
    let Some(origin) = origin.or_else(|| state.current_session_id().cloned()) else {
        state.toast(ToastLevel::Info, "Select or open a session first");
        return;
    };
    state.overlay = Some(Overlay::Tree(TreeState {
        origin: origin.clone(),
        root: Loadable::Loading,
        selected: 0,
    }));
    fx.push(Effect::LoadTree { session_id: origin });
}

pub(super) fn open_processes(state: &mut State, fx: &mut Vec<Effect>) {
    let Some(session_id) = state.current_session_id().cloned() else {
        state.toast(ToastLevel::Info, "Open a session first");
        return;
    };
    state.overlay = Some(Overlay::Processes(ProcessState {
        follow: true,
        loading: true,
        ..ProcessState::default()
    }));
    fx.push(Effect::LoadProcesses { session_id });
}

pub(super) fn open_diff(state: &mut State) {
    if state.session.is_none() {
        state.toast(ToastLevel::Info, "Open a session first");
        return;
    }
    state.overlay = Some(Overlay::Diff {
        selected: 0,
        scroll: 0,
    });
}

pub(super) fn open_activity(state: &mut State) {
    if state.session.is_none() {
        state.toast(ToastLevel::Info, "Open a session first");
        return;
    }
    state.overlay = Some(Overlay::Activity { scroll: 0 });
}

pub(super) fn open_runtime(state: &mut State, fx: &mut Vec<Effect>) {
    let Some(view) = state.view() else {
        state.toast(ToastLevel::Info, "Open a session first");
        return;
    };
    let runtime_id = view
        .runtime
        .as_ref()
        .map(|r| r.id.clone())
        .or_else(|| view.session.current_runtime_id.clone());
    let mut runtime = RuntimeState::default();
    if let Some(runtime_id) = runtime_id {
        runtime.inspect = Loadable::Loading;
        fx.push(Effect::InspectRuntime { runtime_id });
    }
    state.overlay = Some(Overlay::Runtime(runtime));
}

pub(super) fn open_wizard(state: &mut State, fx: &mut Vec<Effect>, title: Option<String>) {
    if !state.caps().create {
        state.toast(
            ToastLevel::Warn,
            format!("Creating sessions is {NOT_AVAILABLE}"),
        );
        return;
    }
    state.overlay = Some(Overlay::Wizard(Box::new(WizardState {
        title: title.unwrap_or_default(),
        ..WizardState::default()
    })));
    fx.push(Effect::LoadCatalog);
}

pub(super) fn open_debug(
    state: &mut State,
    fx: &mut Vec<Effect>,
    tab: Option<DebugTab>,
    replay_id: Option<String>,
) {
    if state.session.is_none() {
        state.toast(ToastLevel::Info, "Open a session first");
        return;
    }
    let mut debug = match state.overlay.take() {
        Some(Overlay::Debug(debug)) => debug,
        _ => Box::new(DebugState::new(DebugTab::Timeline)),
    };
    if let Some(tab) = tab {
        debug.tab = tab;
        debug.selected = 0;
    }
    if let Some(replay_id) = replay_id {
        debug.replay_id = Some(replay_id);
        debug.replay = Loadable::Idle;
    }
    state.overlay = Some(Overlay::Debug(debug));
    load_debug_tab(state, fx, false);
}

/// Requests the data of the active debug tab when it has not been loaded (or
/// `force` is set). Never issues a call the negotiated capabilities forbid.
pub(super) fn load_debug_tab(state: &mut State, fx: &mut Vec<Effect>, force: bool) {
    let caps = state.caps();
    let Some(session_id) = state.current_session_id().cloned() else {
        return;
    };
    let Some(Overlay::Debug(debug)) = &mut state.overlay else {
        return;
    };
    match debug.tab {
        DebugTab::Timeline => {
            if !caps.debug_inspect {
                debug.timeline = Loadable::Unavailable;
            } else if force || debug.timeline.is_idle() {
                debug.timeline = Loadable::Loading;
                fx.push(Effect::Debug(DebugQuery::Timeline {
                    session_id,
                    min_severity: debug.min_severity,
                }));
            }
        }
        DebugTab::Providers => {
            if !caps.debug_inspect {
                debug.providers = Loadable::Unavailable;
            } else if force || debug.providers.is_idle() {
                debug.providers = Loadable::Loading;
                debug.provider_detail = Loadable::Idle;
                fx.push(Effect::Debug(DebugQuery::Providers { session_id }));
            }
        }
        DebugTab::Tools => {
            if !caps.debug_inspect {
                debug.tools = Loadable::Unavailable;
            } else if force || debug.tools.is_idle() {
                debug.tools = Loadable::Loading;
                debug.tool_detail = Loadable::Idle;
                fx.push(Effect::Debug(DebugQuery::Tools { session_id }));
            }
        }
        DebugTab::Trace => {
            if !caps.trace_read {
                debug.trace = Loadable::Unavailable;
            } else if let Some(trace_id) = debug.trace_id.clone()
                && (force || debug.trace.is_idle())
            {
                debug.trace = Loadable::Loading;
                fx.push(Effect::Debug(DebugQuery::Trace { trace_id }));
            }
        }
        DebugTab::Replay => {
            if !caps.debug_inspect {
                debug.replay = Loadable::Unavailable;
            } else if let Some(replay_id) = debug.replay_id.clone()
                && (force || debug.replay.is_idle())
            {
                debug.replay = Loadable::Loading;
                fx.push(Effect::Debug(DebugQuery::Replay { replay_id }));
            }
        }
    }
}

// ----- invariants -----------------------------------------------------------------------------

/// Opens the approval dialog for a pending approval of the open session and
/// closes it when the approval was resolved (possibly by another client).
fn sync_approval_modal(state: &mut State) {
    if let Some(Modal::Approval(id)) = &state.modal {
        if state.approval(id).is_none() {
            state.modal = None;
        }
        return;
    }
    if state.modal.is_some()
        || matches!(state.overlay, Some(Overlay::Wizard(_)))
        || state.screen != Screen::Session
    {
        return;
    }
    let Some(session) = &state.session else {
        return;
    };
    let next = session
        .view
        .pending_approvals
        .iter()
        .find(|a| a.status == ApprovalStatus::Pending && !session.ui.dismissed.contains(&a.id))
        .map(|a| a.id.clone());
    if let Some(id) = next {
        state.modal = Some(Modal::Approval(id));
    }
}

fn clamp_overlay(state: &mut State) {
    let pending = state.pending_approvals().len();
    let (processes, changes, activity) = state.view().map_or((0, 0, 0), |view| {
        (
            view.processes.len(),
            view.file_changes().count(),
            view.activity.len(),
        )
    });
    match &mut state.overlay {
        Some(Overlay::Approvals { selected }) => *selected = (*selected).min(pending.saturating_sub(1)),
        Some(Overlay::Tree(tree)) => {
            let rows = tree.rows().len();
            tree.selected = tree.selected.min(rows.saturating_sub(1));
        }
        Some(Overlay::Processes(p)) => p.selected = p.selected.min(processes.saturating_sub(1)),
        Some(Overlay::Diff { selected, .. }) => *selected = (*selected).min(changes.saturating_sub(1)),
        Some(Overlay::Activity { scroll }) => *scroll = (*scroll).min(activity.saturating_sub(1)),
        Some(Overlay::Debug(debug)) => {
            let rows = debug.row_count();
            debug.selected = debug.selected.min(rows.saturating_sub(1));
        }
        Some(Overlay::Wizard(wizard)) => {
            let workspaces = wizard.project_workspaces().len();
            if wizard.workspace.is_some_and(|i| i >= workspaces) {
                wizard.workspace = None;
            }
        }
        Some(Overlay::Help { .. } | Overlay::Runtime(_)) | None => {}
    }
}

#[cfg(test)]
mod tests;
