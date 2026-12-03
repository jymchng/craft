//! Built-in commands and default keybindings.
//!
//! Everything here goes through the public registration API, exactly like an
//! extension would. Handlers only emit typed actions.
//!
//! Every slash name required by the product spec (PRD 07 §6.7) is registered.
//! Those that map onto protocol methods work; the session controls
//! (`/model`, `/compact`, `/context`, `/usage`, `/diff`) live in
//! [`super::controls`], permission modes, rules and skills (Shift+Tab,
//! `/plan`, `/permissions`, `/skills`) in [`super::permissions`]; both are
//! offered when the server lists their methods and otherwise stay listed,
//! dimmed, naming the missing method. Nothing is faked.

use craft_protocol::dto::ExecutionMode;
use craft_protocol::ids::SessionId;
use craft_protocol::methods::SessionCreateParams;
use crossterm::event::{KeyCode, KeyModifiers};

use super::keybindings::{KeyChord, KeyScope, KeybindingRegistry};
use super::{CommandCategory as Cat, CommandContext, CommandDefinition, CommandRegistry};
use crate::actions::{
    AppCommand, ClientAction, ComposerAction, NavAction, PromptAction, SystemAction, TuiAction,
    UiAction,
};
use crate::navigation::routes;
use crate::screens::conversation::prompt;
use crate::state::{AppState, Dialog, NOT_AVAILABLE};
use crate::themes::ThemeId;
use craft_protocol::dto::ApprovalScope;

/// Options of the approval prompt that have a digit key.
pub const PROMPT_DIGITS: usize = 5;

fn need_session(state: &AppState) -> Result<(), String> {
    state
        .view()
        .map(|_| ())
        .ok_or_else(|| "open a session first (/sessions)".to_owned())
}

fn can_create(state: &AppState) -> Result<(), String> {
    if state.client.caps.create {
        Ok(())
    } else {
        Err(format!("creating sessions is {NOT_AVAILABLE}"))
    }
}

fn dialog_approval(ctx: &CommandContext<'_>) -> Result<craft_protocol::ids::ApprovalId, String> {
    match &ctx.state.ui.overlays.dialog {
        Some(Dialog::Approval(id)) => Ok(id.clone()),
        _ => Err("no approval is shown".to_owned()),
    }
}

fn comment(ctx: &CommandContext<'_>) -> Option<String> {
    let text = ctx.state.ui.conversation.prompt.comment.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn mode_command(id: &str, slash: &str, title: &str, mode: ExecutionMode) -> CommandDefinition {
    CommandDefinition::simple(
        id,
        title,
        Cat::Session,
        vec![TuiAction::App(AppCommand::SetMode(mode))],
    )
    .slash(slash)
    .describe(match mode {
        ExecutionMode::Background => "keep the session working while no client is attached",
        _ => "run the session in the foreground again",
    })
    .available(need_session)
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
    let screen = |id: &str, title: &str, name: &str| {
        CommandDefinition::simple(id, title, Cat::Interface, vec![TuiAction::screen(name)])
    };
    let mut commands = vec![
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
            "nav.palette",
            "Command palette",
            Cat::Navigation,
            vec![TuiAction::navigate(routes::PALETTE)],
        )
        .describe("search and run any command"),
        CommandDefinition::simple(
            "nav.sessions",
            "Browse sessions",
            Cat::Navigation,
            vec![TuiAction::navigate(routes::SESSIONS)],
        )
        .slash("sessions")
        .describe("recent, active, waiting and background sessions"),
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
            "nav.executions",
            "Background tasks",
            Cat::Navigation,
            vec![
                TuiAction::navigate(routes::EXECUTIONS),
                TuiAction::screen("processes"),
            ],
        )
        .slash("tasks")
        .alias("bashes")
        .describe("shells and child agents of this session: view, stop, foreground")
        .available(need_session),
        CommandDefinition::simple(
            "agents.show",
            "Agent hub",
            Cat::Navigation,
            vec![TuiAction::Client(ClientAction::LeaveToHub)],
        )
        .slash("hub")
        .describe(
            "every session at a glance (Left twice on an empty composer); the open session \
             keeps running",
        ),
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
            if ctx.args.is_empty() {
                return Ok(vec![TuiAction::navigate(routes::NEW_SESSION)]);
            }
            Ok(vec![TuiAction::App(AppCommand::CreateSession(Box::new(
                SessionCreateParams {
                    title: Some(ctx.args.to_owned()),
                    ..SessionCreateParams::default()
                },
            )))])
        })
        .slash("new")
        .args("[title]")
        .describe("create a session (no argument: a form with workspace, mode, first message)")
        .available(can_create),
        CommandDefinition::new(
            "nav.new-session",
            "New session form",
            Cat::Interface,
            |_| Ok(vec![TuiAction::navigate(routes::NEW_SESSION)]),
        )
        .available(can_create),
        CommandDefinition::new("session.clear", "Start over", Cat::Session, |ctx| {
            let view = ctx.state.view().ok_or("no session is open")?;
            Ok(vec![TuiAction::App(AppCommand::CreateSession(Box::new(
                SessionCreateParams {
                    project_id: view.session.project_id.clone(),
                    workspace_id: view.session.workspace_id.clone(),
                    execution_mode: Some(view.session.execution_mode),
                    ..SessionCreateParams::default()
                },
            )))])
        })
        .slash("clear")
        .describe(
            "start a new session in the same workspace (history is durable: this one stays in /sessions)",
        )
        .available(|state| need_session(state).and_then(|()| can_create(state))),
        CommandDefinition::simple(
            "session.back",
            "Back to the parent session",
            Cat::Session,
            vec![TuiAction::Client(ClientAction::Back)],
        )
        .slash("back")
        .describe("return from a child session to the session it was opened from")
        .available(|state| {
            if state.ui.conversation.session_stack.is_empty() {
                Err("no child session was opened from another session".to_owned())
            } else {
                Ok(())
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
        .describe("cancel the running turn and the turns queued on the server")
        .available(need_session),
        CommandDefinition::new(
            "session.steer",
            "Steer the running turn",
            Cat::Conversation,
            |ctx| {
                if ctx.args.is_empty() {
                    // Without text: send the queued inputs now.
                    return Ok(vec![TuiAction::Ui(UiAction::Composer(
                        ComposerAction::Steer,
                    ))]);
                }
                Ok(vec![TuiAction::App(AppCommand::Steer(ctx.args.to_owned()))])
            },
        )
        .slash("steer")
        .args("[text]")
        .describe("send guidance to the running turn now (no text: every queued input)")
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
        .describe("remove this session from the active listings (asks first)")
        .available(need_session),
        CommandDefinition::new("session.rename", "Rename this session", Cat::Session, |ctx| {
            let title = ctx.args.trim();
            if title.is_empty() {
                return Err("the new name is missing: /rename <name>".to_owned());
            }
            if title.chars().count() > 200 {
                return Err("a session name has at most 200 characters".to_owned());
            }
            Ok(vec![TuiAction::App(AppCommand::Rename(title.to_owned()))])
        })
        .slash("rename")
        .args("<name>")
        .describe("give this session a new title (all clients see it)")
        .available(need_session),
        CommandDefinition::new("session.fork", "Fork this session", Cat::Session, |ctx| {
            Ok(vec![TuiAction::App(AppCommand::Fork {
                title: (!ctx.args.is_empty()).then(|| ctx.args.to_owned()),
            })])
        })
        .slash("fork")
        .args("[title]")
        .describe("continue in a copy of this session")
        .available(need_session),
        CommandDefinition::new(
            "session.rewind",
            "Rewind to a prompt",
            Cat::Session,
            |_| Ok(vec![TuiAction::App(AppCommand::OpenRewind)]),
        )
        .slash("rewind")
        .alias("checkpoint")
        .alias("undo")
        .describe("restore files and/or the conversation to before a prompt (also Esc Esc)")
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
        .describe("change the execution mode of this session")
        .completer(|_, _| vec!["foreground".to_owned(), "background".to_owned()])
        .available(need_session),
        mode_command(
            "session.background",
            "background",
            "Move to the background",
            ExecutionMode::Background,
        ),
        mode_command(
            "session.foreground",
            "foreground",
            "Move to the foreground",
            ExecutionMode::Foreground,
        ),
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
        .describe("load one more page of older conversation")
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
        CommandDefinition::new("transcript.copy", "Copy a response", Cat::Conversation, |ctx| {
            let view = ctx.state.view().ok_or("no session is open")?;
            let nth: usize = if ctx.args.is_empty() {
                1
            } else {
                ctx.args
                    .parse()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| format!("`{}` is not a positive number", ctx.args))?
            };
            let text = view
                .items
                .iter()
                .rev()
                .filter(|item| item.item.kind == craft_protocol::dto::ItemKind::AssistantMessage)
                .filter_map(|item| item.text())
                .filter(|text| !text.trim().is_empty())
                .nth(nth - 1)
                .ok_or_else(|| {
                    if nth == 1 {
                        "there is no response to copy yet".to_owned()
                    } else {
                        format!("there are fewer than {nth} responses")
                    }
                })?;
            Ok(vec![TuiAction::Ui(UiAction::Copy(text.to_owned()))])
        })
        .slash("copy")
        .args("[N]")
        .describe("copy the latest response (or the Nth latest) to the clipboard as Markdown")
        .available(need_session),
        CommandDefinition::simple(
            "transcript.detail",
            "Toggle the detailed view",
            Cat::Conversation,
            vec![TuiAction::screen("detail")],
        )
        .describe("expand every item and show hidden ones (reasoning, approvals)"),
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
        CommandDefinition::simple(
            "nav.settings",
            "Show status",
            Cat::System,
            vec![
                TuiAction::navigate(routes::SETTINGS),
                TuiAction::screen("status"),
            ],
        )
        .slash("status")
        .describe("connection, session, pending work and recent notifications"),
        CommandDefinition::simple(
            "app.config",
            "Show configuration",
            Cat::System,
            vec![
                TuiAction::navigate(routes::SETTINGS),
                TuiAction::screen("config"),
            ],
        )
        .slash("config")
        .describe("the TUI configuration in effect (set by the host; read-only here)"),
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
        CommandDefinition::simple(
            "app.clear_or_quit",
            "Clear the draft, then leave",
            Cat::Interface,
            vec![TuiAction::Ui(UiAction::ClearOrQuit)],
        ),
        // ----- interface primitives (bound to keys) -----
        ui("ui.up", "Up", UiAction::Move(-1)),
        ui("ui.down", "Down", UiAction::Move(1)),
        ui("ui.page_up", "Page up", UiAction::Page(-1)),
        ui("ui.page_down", "Page down", UiAction::Page(1)),
        ui("ui.first", "First / oldest", UiAction::First),
        ui("ui.last", "Last / newest", UiAction::Last),
        ui("ui.activate", "Activate", UiAction::Activate),
        ui("ui.cancel", "Cancel / close", UiAction::Cancel),
        ui("ui.next_tab", "Next tab or choice", UiAction::NextTab),
        ui("ui.prev_tab", "Previous tab or choice", UiAction::PrevTab),
        screen("ui.search", "Search", "search"),
        screen("ui.archive", "Archive selected", "archive"),
        ui("dialog.yes", "Confirm", UiAction::ConfirmYes),
        composer("composer.submit", "Send / run", ComposerAction::Submit),
        composer("composer.newline", "New line", ComposerAction::Newline),
        composer(
            "composer.complete",
            "Complete command or path",
            ComposerAction::Complete,
        ),
        composer(
            "composer.up",
            "Up (popup, focus, queued inputs, text, history)",
            ComposerAction::Up,
        )
        .describe(
            "move in the popup or the text; from the first row take the queued inputs back, \
             else browse the history",
        ),
        composer(
            "composer.down",
            "Down (popup, focus, text, history)",
            ComposerAction::Down,
        ),
        composer(
            "composer.escape",
            "Close popup / interrupt the turn / twice: clear the draft",
            ComposerAction::Escape,
        )
        .describe(
            "interrupting sends the queued inputs next and keeps the draft; \
             twice with a draft clears it (Up brings it back), twice on an empty composer rewinds",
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
        screen(
            "composer.history_search",
            "Search the input history",
            "history_search",
        ),
        composer(
            "composer.edit_queued",
            "Take back the queued inputs",
            ComposerAction::EditQueued,
        )
        .describe("move every queued input into the composer, one per line, ahead of the draft"),
        composer(
            "composer.steer",
            "Send queued input now",
            ComposerAction::Steer,
        )
        .describe(
            "send the queued inputs to the running turn now and queue the draft behind them \
             (nothing queued: send the draft)",
        ),
        composer(
            "composer.prefix",
            "Key prefix (then Ctrl+S: send now)",
            ComposerAction::Prefix,
        ),
        composer(
            "conversation.leave_to_hub",
            "Cursor left; twice on an empty composer: the agent hub",
            ComposerAction::LeaveLeft,
        ),
        screen(
            "agents.enter",
            "Open the row, fold the group, or start the typed task",
            "hub:enter",
        ),
        screen("agents.open", "Open the selected session", "hub:open"),
        screen("agents.peek", "Peek at the selected session", "hub:peek"),
        screen("agents.group_prev", "Previous group", "hub:group_prev"),
        screen("agents.group_next", "Next group", "hub:group_next"),
        screen("agents.pin", "Pin or unpin the session", "hub:pin"),
        screen(
            "agents.move_up",
            "Move the row up in its group (saved for every client)",
            "hub:move_up",
        ),
        screen(
            "agents.move_down",
            "Move the row down in its group (saved for every client)",
            "hub:move_down",
        ),
        screen("agents.rename", "Rename the session", "hub:rename"),
        screen("agents.find", "Filter the sessions", "hub:find"),
        screen(
            "agents.stop",
            "Interrupt the session; again: archive",
            "hub:stop",
        ),
        screen(
            "agents.children",
            "List the child sessions under the row",
            "hub:children",
        ),
        screen("agents.help", "Help (input empty)", "hub:help"),
        screen(
            "composer.expand_pastes",
            "Show collapsed pastes",
            "expand_pastes",
        ),
        composer(
            "composer.stash",
            "Stash or restore the draft",
            ComposerAction::Stash,
        )
        .describe("put the draft aside and bring it back (nothing to stash: browse sessions)"),
        composer(
            "composer.external_editor",
            "Edit in $EDITOR",
            ComposerAction::ExternalEditor,
        )
        .describe("edit the draft in $VISUAL or $EDITOR"),
        composer(
            "composer.shortcuts",
            "Show shortcuts",
            ComposerAction::Shortcuts,
        )
        .describe("the most used keys, under the composer"),
        screen(
            "composer.history_scope",
            "Search this session, workspace or all",
            "history_scope",
        ),
        screen(
            "transcript.search",
            "Search the transcript",
            "transcript_search",
        )
        .describe("find text in the conversation; Enter goes to older matches"),
        screen(
            "transcript.search_next",
            "Next (older) match",
            "transcript_search_next",
        ),
        screen(
            "transcript.prev_prompt",
            "Jump to the previous prompt",
            "prev_prompt",
        ),
        screen(
            "transcript.next_prompt",
            "Jump to the next prompt",
            "next_prompt",
        ),
        screen(
            "transcript.focus_prev",
            "Focus the previous item",
            "focus_prev",
        ),
        screen("transcript.focus_next", "Focus the next item", "focus_next"),
        screen(
            "transcript.toggle",
            "Expand / collapse the focused item",
            "toggle",
        ),
        screen(
            "transcript.open_child",
            "Open the child session",
            "open_child",
        ),
        ui(
            "prompt.confirm",
            "Confirm the focused option",
            UiAction::Prompt(PromptAction::Confirm),
        ),
        ui(
            "prompt.comment",
            "Add a comment",
            UiAction::Prompt(PromptAction::Comment),
        ),
        ui(
            "prompt.comment_done",
            "Keep the comment",
            UiAction::Prompt(PromptAction::EndComment(true)),
        ),
        ui(
            "prompt.comment_cancel",
            "Discard the comment",
            UiAction::Prompt(PromptAction::EndComment(false)),
        ),
        CommandDefinition::new("dialog.approve", "Approve once", Cat::Interface, |ctx| {
            Ok(vec![TuiAction::App(AppCommand::Approve {
                approval_id: dialog_approval(ctx)?,
                scope: ApprovalScope::Once,
                comment: comment(ctx),
            })])
        }),
        CommandDefinition::new(
            "dialog.approve_session",
            "Approve for the session",
            Cat::Interface,
            |ctx| {
                let approval_id = dialog_approval(ctx)?;
                let offered = ctx.state.approval(&approval_id).is_some_and(|approval| {
                    prompt::offered_scopes(approval).contains(&ApprovalScope::Session)
                });
                if !offered {
                    return Err(
                        "the server does not offer \"approve for this session\" here".to_owned(),
                    );
                }
                Ok(vec![TuiAction::App(AppCommand::Approve {
                    approval_id,
                    scope: ApprovalScope::Session,
                    comment: comment(ctx),
                })])
            },
        ),
        CommandDefinition::new("dialog.reject", "Reject", Cat::Interface, |ctx| {
            Ok(vec![TuiAction::App(AppCommand::Reject {
                approval_id: dialog_approval(ctx)?,
                comment: comment(ctx),
            })])
        }),
    ];
    commands.extend(super::controls::definitions());
    commands.extend(super::permissions::definitions());
    commands.extend(super::subagents::definitions());
    for number in 1..=PROMPT_DIGITS {
        commands.push(ui(
            &format!("prompt.pick{number}"),
            &format!("Option {number}"),
            UiAction::Prompt(PromptAction::Pick(number)),
        ));
    }
    commands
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
    use KeyCode::{
        BackTab, Char, Down, End, Enter, Esc, F, Home, Left, PageDown, PageUp, Right, Tab, Up,
    };
    let plain = KeyChord::plain;
    let ctrl = KeyChord::ctrl;
    let alt = KeyChord::alt;
    let shift = |code| KeyChord {
        code,
        modifiers: KeyModifiers::SHIFT,
    };
    let global = || KeyScope::Global;
    let composer = || KeyScope::component("composer");
    let composer_empty = || KeyScope::component("composer-empty");
    // The scope of the key after the prefix key (`composer::PREFIX_SCOPE`).
    let composer_prefix = || KeyScope::component("composer-prefix");
    let history_search = || KeyScope::component("history-search");
    let transcript_search = || KeyScope::component("transcript-search");
    let transcript = || KeyScope::component("transcript");
    let list = || KeyScope::component("list");
    let search = || KeyScope::component("search");
    let dialog = || KeyScope::component("dialog");
    let approval = || KeyScope::component("approval");
    let approval_comment = || KeyScope::component("approval-comment");
    let palette = || KeyScope::component("palette");
    let form = || KeyScope::component("form");
    let sessions = || KeyScope::screen(routes::SESSIONS);
    let hub = || KeyScope::screen(routes::AGENTS);
    let table: Vec<(KeyScope, KeyChord, &str)> = vec![
        // ----- global -----
        (global(), ctrl(Char('q')), "app.exit"),
        (global(), ctrl(Char('c')), "app.clear_or_quit"),
        (global(), plain(F(1)), "nav.help"),
        (global(), plain(F(2)), "nav.palette"),
        (global(), ctrl(Char('g')), "nav.palette"),
        (global(), ctrl(Char('s')), "nav.sessions"),
        (global(), ctrl(Char('t')), "nav.executions"),
        (global(), alt(Char('a')), "nav.approvals"),
        (global(), ctrl(Char('l')), "app.refresh"),
        // ----- composer (conversation) -----
        (composer(), plain(Enter), "composer.submit"),
        (composer(), ctrl(Char('j')), "composer.newline"),
        (composer(), alt(Enter), "composer.newline"),
        (composer(), shift(Enter), "composer.newline"),
        (composer(), ctrl(Enter), "composer.steer"),
        (composer(), alt(Char('s')), "composer.steer"),
        // Ctrl+X Ctrl+S: send now on every terminal (Ctrl+Enter needs one
        // that reports it).
        (composer(), ctrl(Char('x')), "composer.prefix"),
        (composer_prefix(), ctrl(Char('s')), "composer.steer"),
        (composer(), plain(Tab), "composer.complete"),
        (composer(), plain(Up), "composer.up"),
        (composer(), plain(Down), "composer.down"),
        // Ctrl+P and Ctrl+N are Up and Down (rows first, then the queue
        // and the history). `composer.history_prev` / `_next` stay
        // available to bind.
        (composer(), ctrl(Char('p')), "composer.up"),
        (composer(), ctrl(Char('n')), "composer.down"),
        (composer(), ctrl(Char('r')), "composer.history_search"),
        (composer(), alt(Up), "composer.edit_queued"),
        (composer(), alt(Char('v')), "composer.expand_pastes"),
        (composer(), plain(Esc), "composer.escape"),
        (composer(), plain(PageUp), "ui.page_up"),
        (composer(), plain(PageDown), "ui.page_down"),
        (composer(), ctrl(Home), "ui.first"),
        (composer(), ctrl(End), "ui.last"),
        (composer(), ctrl(Char('o')), "transcript.detail"),
        // Claude Code's keys; Ctrl+S and Ctrl+G keep their global meaning
        // (sessions, palette) everywhere but the composer.
        (composer(), ctrl(Char('s')), "composer.stash"),
        (composer(), ctrl(Char('g')), "composer.external_editor"),
        (composer(), ctrl(Char('f')), "transcript.search"),
        (composer(), alt(Char('{')), "transcript.prev_prompt"),
        (composer(), alt(Char('}')), "transcript.next_prompt"),
        (composer_empty(), plain(Char('?')), "composer.shortcuts"),
        (history_search(), ctrl(Char('s')), "composer.history_scope"),
        (transcript_search(), plain(Enter), "transcript.search_next"),
        (
            transcript_search(),
            ctrl(Char('f')),
            "transcript.search_next",
        ),
        (composer(), ctrl(Up), "transcript.focus_prev"),
        (composer(), ctrl(Down), "transcript.focus_next"),
        (composer(), alt(Char('k')), "transcript.focus_prev"),
        (composer(), alt(Char('j')), "transcript.focus_next"),
        (composer(), plain(Left), "conversation.leave_to_hub"),
        // ----- a focused transcript item -----
        (transcript(), plain(Enter), "transcript.toggle"),
        (transcript(), plain(Tab), "transcript.open_child"),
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
        (sessions(), plain(Char('n')), "nav.new-session"),
        (sessions(), plain(Char('x')), "ui.archive"),
        // ----- agent hub (the dispatch input has the focus) -----
        (hub(), plain(Up), "ui.up"),
        (hub(), plain(Down), "ui.down"),
        (hub(), plain(PageUp), "ui.page_up"),
        (hub(), plain(PageDown), "ui.page_down"),
        (hub(), plain(Home), "ui.first"),
        (hub(), plain(End), "ui.last"),
        (hub(), plain(Enter), "agents.enter"),
        (hub(), plain(Right), "agents.open"),
        (hub(), plain(Char(' ')), "agents.peek"),
        (hub(), plain(Esc), "ui.cancel"),
        (hub(), alt(Up), "agents.group_prev"),
        (hub(), alt(Down), "agents.group_next"),
        (hub(), alt(Char('p')), "agents.pin"),
        (hub(), shift(Up), "agents.move_up"),
        (hub(), shift(Down), "agents.move_down"),
        (hub(), alt(Char('r')), "agents.rename"),
        (hub(), ctrl(Char('f')), "agents.find"),
        (hub(), alt(Char('x')), "agents.stop"),
        (hub(), plain(Tab), "agents.children"),
        (hub(), plain(Char('?')), "agents.help"),
        // ----- search field -----
        (search(), plain(Enter), "ui.activate"),
        (search(), plain(Esc), "ui.cancel"),
        // ----- command palette -----
        (palette(), plain(Up), "ui.up"),
        (palette(), plain(Down), "ui.down"),
        (palette(), plain(PageUp), "ui.page_up"),
        (palette(), plain(PageDown), "ui.page_down"),
        (palette(), plain(Enter), "ui.activate"),
        (palette(), plain(Esc), "ui.cancel"),
        // ----- forms -----
        (form(), plain(Up), "ui.up"),
        (form(), plain(Down), "ui.down"),
        (form(), plain(Tab), "ui.down"),
        (form(), plain(BackTab), "ui.up"),
        (form(), plain(Left), "ui.prev_tab"),
        (form(), plain(Right), "ui.next_tab"),
        (form(), plain(Enter), "ui.activate"),
        (form(), plain(Esc), "ui.cancel"),
        // ----- confirmation dialog -----
        (dialog(), plain(Esc), "ui.cancel"),
        (dialog(), plain(Char('n')), "ui.cancel"),
        (dialog(), plain(Char('y')), "dialog.yes"),
        // ----- approval prompt -----
        (approval(), plain(Up), "ui.up"),
        (approval(), plain(Char('k')), "ui.up"),
        (approval(), plain(Down), "ui.down"),
        (approval(), plain(Char('j')), "ui.down"),
        (approval(), plain(Enter), "prompt.confirm"),
        (approval(), plain(Esc), "ui.cancel"),
        (approval(), plain(Char('c')), "prompt.comment"),
        (approval(), plain(Char('a')), "dialog.approve"),
        (approval(), plain(Char('s')), "dialog.approve_session"),
        (approval(), plain(Char('r')), "dialog.reject"),
        (approval_comment(), plain(Enter), "prompt.comment_done"),
        (approval_comment(), plain(Esc), "prompt.comment_cancel"),
    ];
    for (scope, chord, command) in table {
        keys.bind_default(scope, chord, command);
    }
    super::controls::register_keybindings(keys);
    super::permissions::register_keybindings(keys);
    super::subagents::register_keybindings(keys);
    for number in 1..=PROMPT_DIGITS {
        let digit = char::from_digit(u32::try_from(number).unwrap_or(0), 10).unwrap_or('0');
        keys.bind_default(
            approval(),
            plain(Char(digit)),
            &format!("prompt.pick{number}"),
        );
    }
}
