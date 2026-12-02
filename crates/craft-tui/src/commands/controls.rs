//! Commands of the session controls: `/model`, `/compact`, `/context`,
//! `/usage` (`/cost`) and `/diff`.
//!
//! Each is offered only when the server lists the method it needs
//! (`Caps::controls`, from `system.capabilities`); otherwise it stays listed,
//! dimmed, with the method that is missing. Handlers only emit actions.

use crossterm::event::KeyCode;

use super::keybindings::{KeyChord, KeyScope, KeybindingRegistry};
use super::{CommandCategory as Cat, CommandDefinition};
use crate::actions::{AppCommand, ModelChange, TuiAction};
use crate::navigation::routes;
use crate::state::controls::EFFORTS;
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

/// Parses the arguments of `/model`: `default`, `<model>`,
/// `<provider>/<model>`, optionally followed by an effort.
///
/// # Errors
///
/// A message for the user when the arguments make no sense.
pub fn parse_model(state: &AppState, args: &str) -> Result<ModelChange, String> {
    let mut words = args.split_whitespace();
    let Some(name) = words.next() else {
        return Err("the model is missing".to_owned());
    };
    let effort = words.next();
    if words.next().is_some() {
        return Err("too many arguments".to_owned());
    }
    let mut change = ModelChange::default();
    if name == "default" {
        change.provider = Some(None);
        change.model = Some(None);
        change.effort = Some(None);
    } else if let Some((provider, model)) = name.split_once('/') {
        if provider.is_empty() || model.is_empty() {
            return Err(format!("`{name}` is not <provider>/<model>"));
        }
        change.provider = Some(Some(provider.to_owned()));
        change.model = Some(Some(model.to_owned()));
    } else {
        // A known model brings its provider along, so that the daemon does
        // not combine it with another provider's override.
        let provider = state
            .app
            .controls
            .models
            .iter()
            .flatten()
            .find(|m| m.id == name)
            .map(|m| m.provider_id.clone());
        if let Some(provider) = provider {
            change.provider = Some(Some(provider));
        }
        change.model = Some(Some(name.to_owned()));
    }
    if let Some(effort) = effort {
        if !EFFORTS.contains(&effort) {
            return Err(format!(
                "`{effort}` is not an effort ({})",
                EFFORTS.join(", ")
            ));
        }
        change.effort = Some((effort != "default").then(|| effort.to_owned()));
    }
    Ok(change)
}

/// The command definitions.
#[must_use]
pub fn definitions() -> Vec<CommandDefinition> {
    vec![
        CommandDefinition::new("session.model", "Select the model", Cat::Session, |ctx| {
            if ctx.args.is_empty() {
                if !ctx.state.client.caps.controls.model_list {
                    return Err(format!(
                        "the model list is {NOT_AVAILABLE}; name the model: /model <model>"
                    ));
                }
                return Ok(vec![TuiAction::navigate(routes::MODEL)]);
            }
            let change = parse_model(ctx.state, ctx.args)?;
            Ok(vec![TuiAction::App(AppCommand::SetModel(change))])
        })
        .slash("model")
        .args("[[provider/]model [effort] | default]")
        .describe("choose the model of this session (applies from the next turn)")
        .completer(|state, _| {
            let mut names: Vec<String> = state
                .app
                .controls
                .models
                .iter()
                .flatten()
                .take(100)
                .map(|m| format!("{}/{}", m.provider_id, m.id))
                .collect();
            names.push("default".to_owned());
            names
        })
        .available(|state| {
            need_session(state)
                .and_then(|()| method(state.client.caps.controls.set_model, "session.set_model"))
        }),
        CommandDefinition::new(
            "session.compact",
            "Compact the conversation",
            Cat::Session,
            |ctx| {
                let instructions = (!ctx.args.is_empty()).then(|| ctx.args.to_owned());
                Ok(vec![TuiAction::App(AppCommand::Compact(instructions))])
            },
        )
        .slash("compact")
        .args("[instructions]")
        .describe("summarise older conversation to free context (history is kept)")
        .available(|state| {
            need_session(state)
                .and_then(|()| method(state.client.caps.controls.compact, "session.compact"))
        }),
        CommandDefinition::simple(
            "session.context",
            "Context usage",
            Cat::Session,
            vec![
                TuiAction::navigate(routes::USAGE),
                TuiAction::screen("context"),
            ],
        )
        .slash("context")
        .describe("context window, last request size and compaction of this session")
        .available(|state| {
            need_session(state)
                .and_then(|()| method(state.client.caps.controls.context, "session.context"))
        }),
        CommandDefinition::simple(
            "session.usage",
            "Usage and cost",
            Cat::Session,
            vec![
                TuiAction::navigate(routes::USAGE),
                TuiAction::screen("usage"),
            ],
        )
        .slash("usage")
        .alias("cost")
        .describe("tokens, requests and cost of this session, per model")
        .available(|state| {
            need_session(state)
                .and_then(|()| method(state.client.caps.controls.usage, "session.usage"))
        }),
        CommandDefinition::simple(
            "workspace.diff",
            "Uncommitted changes",
            Cat::Session,
            vec![TuiAction::navigate(routes::DIFF)],
        )
        .slash("diff")
        .describe("the workspace's uncommitted changes against HEAD, file by file")
        .available(|state| {
            let caps = state.client.caps.controls;
            need_session(state)
                .and_then(|()| method(caps.workspace_status, "workspace.status"))
                .and_then(|()| method(caps.workspace_diff, "workspace.diff"))
        }),
    ]
}

/// Default keys of the session-control overlays.
pub fn register_keybindings(keys: &mut KeybindingRegistry) {
    let plain = KeyChord::plain;
    let table = [
        (
            KeyScope::component("composer"),
            KeyChord::alt(KeyCode::Char('p')),
            "session.model",
        ),
        (
            KeyScope::screen(routes::MODEL),
            plain(KeyCode::Left),
            "ui.prev_tab",
        ),
        (
            KeyScope::screen(routes::MODEL),
            plain(KeyCode::Right),
            "ui.next_tab",
        ),
        (
            KeyScope::screen(routes::DIFF),
            plain(KeyCode::Left),
            "ui.prev_tab",
        ),
        (
            KeyScope::screen(routes::DIFF),
            plain(KeyCode::Right),
            "ui.next_tab",
        ),
        (
            KeyScope::screen(routes::USAGE),
            plain(KeyCode::Left),
            "ui.prev_tab",
        ),
        (
            KeyScope::screen(routes::USAGE),
            plain(KeyCode::Right),
            "ui.next_tab",
        ),
    ];
    for (scope, chord, command) in table {
        keys.bind_default(scope, chord, command);
    }
}
