//! Commands of the memory surfaces: `/memory` and `/remember`, and the keys
//! of the `/memory` overlay.
//!
//! Each is offered only when the server lists the methods it needs
//! (`Caps::memory`, from `system.capabilities`); otherwise it stays listed,
//! dimmed, with the method that is missing. Handlers only emit actions.

use crossterm::event::KeyCode;

use super::keybindings::{KeyChord, KeyScope, KeybindingRegistry};
use super::{CommandCategory as Cat, CommandDefinition};
use crate::actions::{TuiAction, UiAction};
use crate::navigation::routes;
use crate::state::memory::REMEMBER_TYPES;
use crate::state::{AppState, NOT_AVAILABLE};

fn need_session(state: &AppState) -> Result<(), String> {
    state
        .view()
        .map(|_| ())
        .ok_or_else(|| "open a session first (/sessions)".to_owned())
}

/// The actions of `/remember [type] <text>`: open the form, fill it, and
/// put the focus on Save when there is text.
#[must_use]
pub fn remember_actions(args: &str) -> Vec<TuiAction> {
    let mut actions = vec![
        TuiAction::navigate(routes::REMEMBER),
        TuiAction::screen("remember:new"),
    ];
    let mut text = args.trim();
    if let Some((first, rest)) = text.split_once(char::is_whitespace)
        && REMEMBER_TYPES.iter().any(|t| t.as_str() == first)
        && !rest.trim().is_empty()
    {
        actions.push(TuiAction::screen(&format!("remember:type:{first}")));
        text = rest.trim();
    }
    if !text.is_empty() {
        actions.push(TuiAction::Ui(UiAction::Paste(text.to_owned())));
        actions.push(TuiAction::screen("remember:ready"));
    }
    actions
}

/// The command definitions.
#[must_use]
pub fn definitions() -> Vec<CommandDefinition> {
    let screen = |id: &str, title: &str, name: &str| {
        CommandDefinition::simple(id, title, Cat::Interface, vec![TuiAction::screen(name)])
    };
    vec![
        CommandDefinition::new(
            "memory.open",
            "Instructions and memory",
            Cat::Session,
            |ctx| {
                let tab = match ctx.args.trim() {
                    "" | "instructions" => "instructions",
                    "memories" | "memory" => "memories",
                    other => {
                        return Err(format!("`{other}` is not a tab (instructions, memories)"));
                    }
                };
                Ok(vec![
                    TuiAction::navigate(routes::MEMORY),
                    TuiAction::screen(tab),
                ])
            },
        )
        .slash("memory")
        .args("[instructions|memories]")
        .describe("instruction files (CLAUDE.md, AGENTS.md, rules) and saved memories")
        .completer(|_, _| vec!["instructions".to_owned(), "memories".to_owned()])
        .available(|state| {
            need_session(state).and_then(|()| {
                if state.client.caps.memory.any_view() {
                    Ok(())
                } else {
                    Err(format!(
                        "`instructions.resolve` and `memory.list` are {NOT_AVAILABLE}"
                    ))
                }
            })
        }),
        CommandDefinition::new("memory.remember", "Remember", Cat::Session, |ctx| {
            Ok(remember_actions(ctx.args))
        })
        .slash("remember")
        .args("[type] <text>")
        .describe("save a memory yourself: pick its scope (project by default) and type")
        .completer(|_, _| {
            REMEMBER_TYPES
                .iter()
                .map(|t| t.as_str().to_owned())
                .collect()
        })
        .available(|state| {
            need_session(state).and_then(|()| {
                if state.client.caps.memory.save {
                    Ok(())
                } else {
                    Err(format!("`memory.save` is {NOT_AVAILABLE}"))
                }
            })
        }),
        screen("memory.edit", "Edit the memory (or open the file)", "edit"),
        screen("memory.delete", "Delete the memory", "delete"),
        screen("memory.restore", "Restore the selected revision", "restore"),
        screen("memory.scope", "Filter by scope", "scope"),
        screen("memory.type", "Filter by type", "type"),
        screen("memory.deleted", "Show or hide deleted memories", "deleted"),
    ]
}

/// Default keys of the `/memory` overlay.
pub fn register_keybindings(keys: &mut KeybindingRegistry) {
    let plain = KeyChord::plain;
    let memory = || KeyScope::screen(routes::MEMORY);
    let table = [
        (memory(), plain(KeyCode::Left), "ui.prev_tab"),
        (memory(), plain(KeyCode::Right), "ui.next_tab"),
        (memory(), plain(KeyCode::Char('e')), "memory.edit"),
        (memory(), plain(KeyCode::Char('d')), "memory.delete"),
        (memory(), plain(KeyCode::Char('r')), "memory.restore"),
        (memory(), plain(KeyCode::Char('s')), "memory.scope"),
        (memory(), plain(KeyCode::Char('t')), "memory.type"),
        (memory(), plain(KeyCode::Char('h')), "memory.deleted"),
    ];
    for (scope, chord, command) in table {
        keys.bind_default(scope, chord, command);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remember_takes_an_optional_type() {
        let actions = remember_actions("feedback always run clippy");
        assert!(actions.contains(&TuiAction::screen("remember:type:feedback")));
        assert!(actions.contains(&TuiAction::Ui(UiAction::Paste(
            "always run clippy".to_owned()
        ))));
        // A lone word that names a type is the text, not the type.
        let actions = remember_actions("project");
        assert!(actions.contains(&TuiAction::Ui(UiAction::Paste("project".to_owned()))));
        assert_eq!(remember_actions("").len(), 2);
    }
}
