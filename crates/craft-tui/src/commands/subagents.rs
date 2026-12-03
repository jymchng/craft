//! Commands and keys of the child-agent surfaces: `/agents`, the agent
//! footer under the composer (pill and panel), the tasks dialog and the
//! agent detail view.
//!
//! Panel keys live in the `component:agent-panel` scope, which is active
//! only while the footer has the focus (Down on an empty composer), so bare
//! `x` and `f` never leave the composer while you type (Claude Code A24).

use crossterm::event::KeyCode;

use super::keybindings::{KeyChord, KeyScope, KeybindingRegistry};
use super::{CommandCategory as Cat, CommandDefinition};
use crate::actions::TuiAction;
use crate::navigation::routes;

/// The commands.
#[must_use]
pub fn definitions() -> Vec<CommandDefinition> {
    let screen = |id: &str, title: &str, name: &str| {
        CommandDefinition::simple(id, title, Cat::Interface, vec![TuiAction::screen(name)])
    };
    vec![
        CommandDefinition::simple(
            "nav.agents",
            "Agent types",
            Cat::Navigation,
            vec![TuiAction::navigate(routes::AGENT_TYPES)],
        )
        .slash("agents")
        .describe("the agent types a child can be delegated to (running children: /tasks)"),
        screen("subagents.up", "Agent footer: previous row", "subagents:up"),
        screen("subagents.down", "Agent footer: next row", "subagents:down"),
        screen(
            "subagents.open",
            "View the selected agent (on the pill: the tasks)",
            "subagents:open",
        ),
        screen(
            "subagents.stop",
            "Stop the selected agent",
            "subagents:stop",
        ),
        screen(
            "subagents.foreground",
            "Move the selected agent to the foreground",
            "subagents:foreground",
        ),
        screen(
            "subagents.escape",
            "Return the focus to the composer",
            "subagents:escape",
        ),
        screen("subagents.back", "Back to the tasks", "subagents:back"),
    ]
}

/// The default keys.
pub fn register_keybindings(keys: &mut KeybindingRegistry) {
    use KeyCode::{Char, Down, Enter, Esc, Left, Up};
    let plain = KeyChord::plain;
    let panel = || KeyScope::component("agent-panel");
    let tasks = || KeyScope::screen(routes::EXECUTIONS);
    let detail = || KeyScope::screen(routes::AGENT_DETAIL);
    let table: Vec<(KeyScope, KeyChord, &str)> = vec![
        (panel(), plain(Up), "subagents.up"),
        (panel(), plain(Down), "subagents.down"),
        // Ctrl+P and Ctrl+N are Up and Down everywhere.
        (panel(), KeyChord::ctrl(Char('p')), "subagents.up"),
        (panel(), KeyChord::ctrl(Char('n')), "subagents.down"),
        (panel(), plain(Enter), "subagents.open"),
        (panel(), plain(Char('x')), "subagents.stop"),
        (panel(), plain(Char('f')), "subagents.foreground"),
        (panel(), plain(Esc), "subagents.escape"),
        (tasks(), plain(Char('x')), "subagents.stop"),
        (tasks(), plain(Char('f')), "subagents.foreground"),
        (detail(), plain(Char('x')), "subagents.stop"),
        (detail(), plain(Char('f')), "subagents.foreground"),
        (detail(), plain(Left), "subagents.back"),
        (detail(), plain(Char(' ')), "ui.activate"),
    ];
    for (scope, chord, command) in table {
        keys.bind_default(scope, chord, command);
    }
}
