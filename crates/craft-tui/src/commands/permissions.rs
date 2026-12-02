//! Commands of permission modes, rules and skills: Shift+Tab (the mode
//! cycle), `/plan`, `/permissions` and `/skills`.
//!
//! Each is offered only when the server lists the method it needs
//! (`Caps::controls`, from `system.capabilities`); otherwise it stays listed,
//! dimmed, with the method that is missing. Handlers only emit actions; the
//! daemon enforces the modes and decides who may change them.
//!
//! `/<skill-name> [arguments]` is not a registered command: the dispatcher
//! resolves a slash line that names no command against the installed skills
//! (commands win over skills of the same name).

use crossterm::event::KeyCode;

use super::keybindings::{KeyChord, KeyScope, KeybindingRegistry};
use super::{CommandCategory as Cat, CommandDefinition};
use crate::actions::{AppCommand, TuiAction};
use crate::navigation::routes;
use crate::screens::permissions::CYCLE_COMMAND;
use crate::state::{AppState, NOT_AVAILABLE};

fn need_session(state: &AppState) -> Result<(), String> {
    state
        .view()
        .map(|_| ())
        .ok_or_else(|| "open a session first (/sessions)".to_owned())
}

fn method(listed: bool, method: &str) -> Result<(), String> {
    if listed {
        Ok(())
    } else {
        Err(format!("`{method}` is {NOT_AVAILABLE}"))
    }
}

fn modes(state: &AppState) -> Result<(), String> {
    need_session(state).and_then(|()| {
        method(
            state.client.caps.controls.set_permission_mode,
            "session.set_permission_mode",
        )
    })
}

/// The command definitions.
#[must_use]
pub fn definitions() -> Vec<CommandDefinition> {
    vec![
        CommandDefinition::simple(
            CYCLE_COMMAND,
            "Cycle the permission mode",
            Cat::Session,
            vec![TuiAction::App(AppCommand::CyclePermissionMode)],
        )
        .describe("default, accept edits, plan (and bypass when the operator enabled it)")
        .available(modes),
        CommandDefinition::new("session.plan", "Plan mode", Cat::Session, |ctx| {
            let text = (!ctx.args.is_empty()).then(|| ctx.args.to_owned());
            Ok(vec![TuiAction::App(AppCommand::Plan(text))])
        })
        .slash("plan")
        .args("[description]")
        .describe("toggle plan mode (read and plan only); with a description, plan it")
        .available(modes),
        CommandDefinition::simple(
            "session.permissions",
            "Permission rules",
            Cat::Session,
            vec![TuiAction::navigate(routes::PERMISSIONS)],
        )
        .slash("permissions")
        .describe("permission mode and the rules in effect, by source; revoke grants")
        .available(|state| {
            need_session(state).and_then(|()| {
                method(
                    state.client.caps.controls.list_policies,
                    "permission.list_policies",
                )
            })
        }),
        CommandDefinition::simple(
            "session.skills",
            "Skills",
            Cat::Session,
            vec![TuiAction::navigate(routes::SKILLS)],
        )
        .slash("skills")
        .describe("installed skills: state, integrity, pre-approved tools; /<name> uses one")
        .available(|state| method(state.client.caps.controls.skill_list, "skill.list")),
        CommandDefinition::simple(
            "permissions.revoke",
            "Revoke the selected grant",
            Cat::Interface,
            vec![TuiAction::screen("revoke")],
        ),
        CommandDefinition::simple(
            "ui.reload",
            "Reload the list",
            Cat::Interface,
            vec![TuiAction::screen("reload")],
        ),
    ]
}

/// Default keys: Shift+Tab in the composer cycles the mode (Claude Code's
/// key); the overlays reload with `r`, `/permissions` revokes with `d`.
pub fn register_keybindings(keys: &mut KeybindingRegistry) {
    let plain = KeyChord::plain;
    let table = [
        (
            KeyScope::component("composer"),
            plain(KeyCode::BackTab),
            CYCLE_COMMAND,
        ),
        (
            KeyScope::screen(routes::PERMISSIONS),
            plain(KeyCode::Char('d')),
            "permissions.revoke",
        ),
        (
            KeyScope::screen(routes::PERMISSIONS),
            plain(KeyCode::Delete),
            "permissions.revoke",
        ),
        (
            KeyScope::screen(routes::PERMISSIONS),
            plain(KeyCode::Char('r')),
            "ui.reload",
        ),
        (
            KeyScope::screen(routes::SKILLS),
            plain(KeyCode::Char('r')),
            "ui.reload",
        ),
    ];
    for (scope, chord, command) in table {
        keys.bind_default(scope, chord, command);
    }
}
