//! Built-in commands and default keybindings.
//!
//! Everything here goes through the public registration API, exactly like an
//! extension would. Handlers only emit typed actions.
//!
//! Slash names required by the product spec (PRD 07 §6.7) are all registered:
//! those whose behaviour exists in the foundation work, the others are
//! *reserved* ([`CommandDefinition::reserved`]) so the names cannot be taken
//! and typing them explains when they arrive.

use craft_protocol::dto::ExecutionMode;
use craft_protocol::ids::SessionId;
use craft_protocol::methods::SessionCreateParams;
use crossterm::event::KeyCode;

use super::keybindings::{KeyChord, KeyScope, KeybindingRegistry};
use super::{CommandCategory as Cat, CommandContext, CommandDefinition, CommandRegistry};
use crate::actions::{
    AppCommand, ClientAction, ComposerAction, NavAction, SystemAction, TuiAction, UiAction,
};
use crate::navigation::routes;
use crate::state::{AppState, Dialog, NoticeLevel};
use crate::themes::ThemeId;

fn need_session(state: &AppState) -> Result<(), String> {
    state
        .view()
        .map(|_| ())
        .ok_or_else(|| "open a session first (/sessions)".to_owned())
}

fn dialog_approval(ctx: &CommandContext<'_>) -> Result<craft_protocol::ids::ApprovalId, String> {
    match &ctx.state.ui.overlays.dialog {
        Some(Dialog::Approval(id)) => Ok(id.clone()),
        _ => Err("no approval is shown".to_owned()),
    }
}

fn status_text(state: &AppState) -> String {
    let connection = match &state.client.connection {
        crate::events::ConnectionStatus::Connected => "connected".to_owned(),
        crate::events::ConnectionStatus::Reconnecting { attempt, .. } => {
            format!("reconnecting (attempt {attempt})")
        }
        crate::events::ConnectionStatus::Closed { reason } => format!("closed: {reason}"),
    };
    let session = state.view().map_or_else(
        || "no session open".to_owned(),
        |view| {
            format!(
                "session \"{}\" is {} ({}), {} client(s) attached",
                view.session.title,
                view.session.status.as_str().replace('_', " "),
                view.session.execution_mode,
                view.session.attached_clients
            )
        },
    );
    format!(
        "{connection}; {session}; {} approval(s) pending; {} request(s) in flight",
        state.pending_approvals().len(),
        state.client.pending.len()
    )
}

#[allow(clippy::too_many_lines)]
fn definitions() -> Vec<CommandDefinition> {
    let ui = |id: &str, title: &str, action: UiAction| {
        CommandDefinition::simple(id, title, Cat::Interface, vec![TuiAction::Ui(action)])
    };
    let composer = |id: &str, title: &str, action: ComposerAction| {
        CommandDefinition::simple(
            id,
            title,
            Cat::Interface,
            vec![TuiAction::Ui(UiAction::Composer(action))],
        )
    };
    vec![
        // ----- navigation -----
        CommandDefinition::simple(
            "nav.help",
            "Help and keyboard shortcuts",
            Cat::Navigation,
            vec![TuiAction::navigate(routes::HELP)],
        )
        .slash("help")
        .describe("show keys and commands"),
        CommandDefinition::simple(
            "nav.sessions",
            "Browse sessions",
            Cat::Navigation,
            vec![TuiAction::navigate(routes::SESSIONS)],
        )
        .slash("sessions")
        .describe("switch to another session"),
        CommandDefinition::new("session.resume", "Resume a session", Cat::Session, |ctx| {
            if ctx.args.is_empty() {
                return Ok(vec![TuiAction::navigate(routes::SESSIONS)]);
            }
            let id: SessionId = ctx
                .args
                .parse()
                .map_err(|e| format!("`{}` is not a session id: {e}", ctx.args))?;
            Ok(vec![TuiAction::open_session(routes::CONVERSATION, id)])
        })
        .slash("resume")
        .alias("open")
        .args("[session id]")
        .describe("open a previous session (no argument: pick from the list)")
        .completer(|state, _| {
            state
                .app
                .sessions
                .iter()
                .take(50)
                .map(|s| s.id.to_string())
                .collect()
        }),
        CommandDefinition::simple(
            "nav.approvals",
            "Pending approvals",
            Cat::Approval,
            vec![TuiAction::navigate(routes::APPROVALS)],
        )
        .slash("approvals")
        .describe("approvals waiting in any session"),
        CommandDefinition::simple(
            "nav.conversation",
            "Back to the conversation",
            Cat::Navigation,
            vec![TuiAction::navigate(routes::CONVERSATION)],
        )
        .describe("close overlays and return to the conversation"),
        CommandDefinition::simple(
            "nav.back",
            "Go back",
            Cat::Navigation,
            vec![TuiAction::Navigation(NavAction::Back)],
        ),
        // ----- session lifecycle -----
        CommandDefinition::new("session.new", "New session", Cat::Session, |ctx| {
            let title = (!ctx.args.is_empty()).then(|| ctx.args.to_owned());
            Ok(vec![TuiAction::App(AppCommand::CreateSession(Box::new(
                SessionCreateParams {
                    title,
                    ..SessionCreateParams::default()
                },
            )))])
        })
        .slash("new")
        .args("[title]")
        .describe("create a session and open it")
        .available(|state| {
            if state.client.caps.create {
                Ok(())
            } else {
                Err(format!(
                    "creating sessions is {}",
                    crate::state::NOT_AVAILABLE
                ))
            }
        }),
        CommandDefinition::simple(
            "session.interrupt",
            "Interrupt the active turn",
            Cat::Session,
            vec![TuiAction::App(AppCommand::Interrupt)],
        )
        .slash("interrupt")
        .describe("stop the turn that is running")
        .available(need_session),
        CommandDefinition::simple(
            "session.cancel",
            "Cancel active and queued turns",
            Cat::Session,
            vec![TuiAction::confirm(
                "Cancel turns?",
                "The active turn and every queued turn of this session are cancelled.",
                TuiAction::App(AppCommand::CancelTurns),
            )],
        )
        .slash("cancel")
        .available(need_session),
        CommandDefinition::new(
            "session.steer",
            "Steer the running turn",
            Cat::Conversation,
            |ctx| {
                if ctx.args.is_empty() {
                    return Err("guidance text is missing".to_owned());
                }
                Ok(vec![TuiAction::App(AppCommand::Steer(ctx.args.to_owned()))])
            },
        )
        .slash("steer")
        .args("<text>")
        .describe("send guidance to the turn that is running")
        .available(need_session),
        CommandDefinition::new(
            "session.archive",
            "Archive this session",
            Cat::Session,
            |ctx| {
                let view = ctx.state.view().ok_or("no session is open")?;
                Ok(vec![TuiAction::confirm(
                    "Archive session?",
                    format!(
                        "\"{}\" is removed from active listings.",
                        view.session.title
                    ),
                    TuiAction::App(AppCommand::Archive(view.session.id.clone())),
                )])
            },
        )
        .slash("archive")
        .available(need_session),
        CommandDefinition::new("session.fork", "Fork this session", Cat::Session, |ctx| {
            Ok(vec![TuiAction::App(AppCommand::Fork {
                title: (!ctx.args.is_empty()).then(|| ctx.args.to_owned()),
            })])
        })
        .slash("fork")
        .args("[title]")
        .available(need_session),
        CommandDefinition::new(
            "session.mode",
            "Change execution mode",
            Cat::Session,
            |ctx| {
                let mode = match ctx.args {
                    "foreground" | "fg" => ExecutionMode::Foreground,
                    "background" | "bg" => ExecutionMode::Background,
                    "" => return Err("the mode is missing".to_owned()),
                    other => return Err(format!("`{other}` is not foreground or background")),
                };
                Ok(vec![TuiAction::App(AppCommand::SetMode(mode))])
            },
        )
        .slash("mode")
        .args("<foreground|background>")
        .completer(|_, _| vec!["foreground".to_owned(), "background".to_owned()])
        .available(need_session),
        CommandDefinition::simple(
            "session.attach",
            "Attach to this session",
            Cat::Session,
            vec![TuiAction::App(AppCommand::Attach)],
        )
        .slash("attach")
        .available(need_session),
        CommandDefinition::simple(
            "session.detach",
            "Detach from this session",
            Cat::Session,
            vec![TuiAction::App(AppCommand::Detach)],
        )
        .slash("detach")
        .describe("detach and close the session locally (it keeps running)")
        .available(need_session),
        CommandDefinition::simple(
            "session.history",
            "Load older history",
            Cat::Conversation,
            vec![TuiAction::Client(ClientAction::LoadHistory)],
        )
        .slash("history")
        .available(need_session),
        CommandDefinition::simple(
            "composer.clear_queue",
            "Drop queued inputs",
            Cat::Conversation,
            vec![TuiAction::Ui(UiAction::Composer(
                ComposerAction::ClearQueue,
            ))],
        )
        .slash("unqueue")
        .describe("remove every input that is still queued locally"),
        // ----- appearance and system -----
        CommandDefinition::new("theme.set", "Change theme", Cat::Appearance, |ctx| {
            Ok(vec![TuiAction::Ui(if ctx.args.is_empty() {
                UiAction::CycleTheme
            } else {
                UiAction::SetTheme(ThemeId::from(ctx.args))
            })])
        })
        .slash("theme")
        .args("[theme id]")
        .describe("switch theme (no argument: next theme)")
        .completer(|_, _| {
            [
                ThemeId::DARK,
                ThemeId::LIGHT,
                ThemeId::HIGH_CONTRAST,
                ThemeId::MONOCHROME,
            ]
            .map(str::to_owned)
            .to_vec()
        }),
        CommandDefinition::new("app.status", "Show status", Cat::System, |ctx| {
            Ok(vec![TuiAction::notify(
                NoticeLevel::Info,
                status_text(ctx.state),
            )])
        })
        .slash("status")
        .describe("connection, session and pending work"),
        CommandDefinition::simple(
            "app.refresh",
            "Refresh",
            Cat::System,
            vec![
                TuiAction::Client(ClientAction::Refresh),
                TuiAction::Client(ClientAction::ReloadSession),
            ],
        )
        .slash("refresh")
        .describe("reload sessions, approvals and the open session"),
        CommandDefinition::simple(
            "request.cancel",
            "Cancel the pending request",
            Cat::System,
            vec![TuiAction::Client(ClientAction::CancelPending)],
        )
        .slash("stop")
        .describe("cancel the newest request that is still waiting for the server"),
        CommandDefinition::simple(
            "request.retry",
            "Retry the last failed request",
            Cat::System,
            vec![TuiAction::Client(ClientAction::RetryLast)],
        )
        .slash("retry"),
        CommandDefinition::simple(
            "app.exit",
            "Exit",
            Cat::System,
            vec![TuiAction::System(SystemAction::Quit)],
        )
        .slash("exit")
        .alias("quit")
        .alias("q")
        .describe("leave the TUI; sessions keep running"),
        // ----- reserved by PRD 07 §6.7 -----
        CommandDefinition::reserved("model", "Select the model", "interactive"),
        CommandDefinition::reserved("permissions", "Permission mode and rules", "interactive"),
        CommandDefinition::reserved("plan", "Plan mode", "interactive"),
        CommandDefinition::reserved("compact", "Compact the conversation", "interactive"),
        CommandDefinition::reserved("clear", "Clear the conversation", "interactive"),
        CommandDefinition::reserved("agents", "Agent hierarchy", "interactive"),
        CommandDefinition::reserved("tasks", "Background tasks", "interactive"),
        CommandDefinition::reserved("config", "Configuration", "interactive"),
        CommandDefinition::reserved("tmux", "tmux workspace", "tmux"),
        // ----- interface primitives (bound to keys) -----
        ui("ui.up", "Up", UiAction::Move(-1)),
        ui("ui.down", "Down", UiAction::Move(1)),
        ui("ui.page_up", "Page up", UiAction::Page(-1)),
        ui("ui.page_down", "Page down", UiAction::Page(1)),
        ui("ui.first", "First / oldest", UiAction::First),
        ui("ui.last", "Last / newest", UiAction::Last),
        ui("ui.activate", "Activate", UiAction::Activate),
        ui("ui.cancel", "Cancel / close", UiAction::Cancel),
        ui("ui.next_tab", "Next tab", UiAction::NextTab),
        ui("ui.prev_tab", "Previous tab", UiAction::PrevTab),
        ui("ui.search", "Search", UiAction::Screen("search".to_owned())),
        ui(
            "ui.archive",
            "Archive selected",
            UiAction::Screen("archive".to_owned()),
        ),
        ui("dialog.yes", "Confirm", UiAction::ConfirmYes),
        composer("composer.submit", "Submit", ComposerAction::Submit),
        composer("composer.newline", "New line", ComposerAction::Newline),
        composer(
            "composer.complete",
            "Complete command",
            ComposerAction::Complete,
        ),
        composer(
            "composer.history_prev",
            "Previous input",
            ComposerAction::HistoryPrev,
        ),
        composer(
            "composer.history_next",
            "Next input",
            ComposerAction::HistoryNext,
        ),
        composer(
            "composer.edit_queued",
            "Edit queued input",
            ComposerAction::EditQueued,
        ),
        composer(
            "composer.steer",
            "Send to running turn",
            ComposerAction::Steer,
        ),
        CommandDefinition::new("dialog.approve", "Approve once", Cat::Interface, |ctx| {
            Ok(vec![TuiAction::App(AppCommand::Approve {
                approval_id: dialog_approval(ctx)?,
                for_session: false,
            })])
        }),
        CommandDefinition::new(
            "dialog.approve_session",
            "Allow for session",
            Cat::Interface,
            |ctx| {
                let approval_id = dialog_approval(ctx)?;
                let offered = ctx
                    .state
                    .approval(&approval_id)
                    .is_some_and(AppState::offers_session_scope);
                if !offered {
                    return Err("the server does not offer \"allow for session\" here".to_owned());
                }
                Ok(vec![TuiAction::App(AppCommand::Approve {
                    approval_id,
                    for_session: true,
                })])
            },
        ),
        CommandDefinition::new("dialog.reject", "Reject", Cat::Interface, |ctx| {
            Ok(vec![TuiAction::App(AppCommand::Reject {
                approval_id: dialog_approval(ctx)?,
            })])
        }),
    ]
}

/// Registers the built-in commands. Returns the registration problems (there
/// are none unless a name was taken beforehand).
pub fn register_commands(registry: &mut CommandRegistry) -> Vec<String> {
    definitions()
        .into_iter()
        .filter_map(|command| registry.register(command).err())
        .map(|error| error.to_string())
        .collect()
}

/// Registers the default keybindings.
#[allow(clippy::too_many_lines)]
pub fn register_keybindings(keys: &mut KeybindingRegistry) {
    use KeyCode::{BackTab, Char, Down, End, Enter, Esc, F, Home, PageDown, PageUp, Tab, Up};
    let plain = KeyChord::plain;
    let ctrl = KeyChord::ctrl;
    let alt = KeyChord::alt;
    let global = || KeyScope::Global;
    let composer = || KeyScope::component("composer");
    let list = || KeyScope::component("list");
    let search = || KeyScope::component("search");
    let dialog = || KeyScope::component("dialog");
    let sessions = || KeyScope::screen(routes::SESSIONS);
    let table: Vec<(KeyScope, KeyChord, &str)> = vec![
        // ----- global -----
        (global(), ctrl(Char('q')), "app.exit"),
        (global(), plain(F(1)), "nav.help"),
        (global(), ctrl(Char('o')), "nav.sessions"),
        (global(), ctrl(Char('a')), "nav.approvals"),
        (global(), ctrl(Char('l')), "app.refresh"),
        // ----- composer (conversation) -----
        (composer(), ctrl(Enter), "composer.submit"),
        (composer(), alt(Enter), "composer.submit"),
        (composer(), ctrl(Char('s')), "composer.submit"),
        (composer(), plain(Enter), "composer.newline"),
        (composer(), plain(Tab), "composer.complete"),
        (composer(), ctrl(Char('p')), "composer.history_prev"),
        (composer(), ctrl(Char('n')), "composer.history_next"),
        (composer(), alt(Up), "composer.edit_queued"),
        (composer(), alt(Char('s')), "composer.steer"),
        (composer(), plain(Esc), "ui.cancel"),
        (composer(), ctrl(Char('c')), "session.interrupt"),
        (composer(), plain(PageUp), "ui.page_up"),
        (composer(), plain(PageDown), "ui.page_down"),
        (composer(), ctrl(Home), "ui.first"),
        (composer(), ctrl(End), "ui.last"),
        // ----- lists (overlay screens) -----
        (list(), plain(Char('j')), "ui.down"),
        (list(), plain(Down), "ui.down"),
        (list(), plain(Char('k')), "ui.up"),
        (list(), plain(Up), "ui.up"),
        (list(), plain(PageUp), "ui.page_up"),
        (list(), plain(PageDown), "ui.page_down"),
        (list(), plain(Char('g')), "ui.first"),
        (list(), plain(Home), "ui.first"),
        (list(), plain(Char('G')), "ui.last"),
        (list(), plain(End), "ui.last"),
        (list(), plain(Enter), "ui.activate"),
        (list(), plain(Esc), "ui.cancel"),
        (list(), plain(Char('q')), "ui.cancel"),
        (list(), plain(Tab), "ui.next_tab"),
        (list(), plain(BackTab), "ui.prev_tab"),
        // ----- session browser -----
        (sessions(), plain(Char('/')), "ui.search"),
        (sessions(), plain(Char('n')), "session.new"),
        (sessions(), plain(Char('x')), "ui.archive"),
        // ----- search field -----
        (search(), plain(Enter), "ui.activate"),
        (search(), plain(Esc), "ui.cancel"),
        // ----- dialogs -----
        (dialog(), plain(Esc), "ui.cancel"),
        (dialog(), plain(Char('n')), "ui.cancel"),
        (dialog(), plain(Char('y')), "dialog.yes"),
        (dialog(), plain(Char('a')), "dialog.approve"),
        (dialog(), plain(Char('s')), "dialog.approve_session"),
        (dialog(), plain(Char('r')), "dialog.reject"),
    ];
    for (scope, chord, command) in table {
        keys.bind_default(scope, chord, command);
    }
}
