//! Headless helpers (PRD 06 §16): render to text and build input events
//! without a terminal.
//!
//! These are part of the public API on purpose: hosts use
//! [`render_to_string`] as the non-interactive output mode, and tests of this
//! crate, of extensions and of the later visual phase use the same helpers.
//! Assertions should look for substrings in the rendered text rather than
//! compare whole screens, so that restyling does not break behaviour tests.

#[cfg(test)]
mod controls_snapshots;
#[cfg(test)]
pub(crate) mod fixtures;
#[cfg(test)]
mod permissions_snapshots;
#[cfg(test)]
mod snapshot_tests;
#[cfg(test)]
pub(crate) mod subagent_snapshots;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;

use crate::app::Registries;
use crate::events::{InputEvent, TuiEvent};
use crate::layouts;
use crate::state::AppState;

/// The text of a rendered buffer, one line per row, trailing spaces trimmed.
#[must_use]
pub fn buffer_text(buffer: &Buffer) -> String {
    let area = buffer.area;
    let mut out = String::new();
    for y in area.top()..area.bottom() {
        let mut line = String::new();
        for x in area.left()..area.right() {
            if let Some(cell) = buffer.cell((x, y)) {
                line.push_str(cell.symbol());
            }
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// Renders the whole interface at `width` x `height` and returns the buffer
/// (text and styles).
#[must_use]
pub fn render_buffer(state: &AppState, registries: &Registries, width: u16, height: u16) -> Buffer {
    let Ok(mut terminal) = Terminal::new(TestBackend::new(width, height));
    let Ok(_) = terminal.draw(|frame| layouts::render(state, registries, frame));
    terminal.backend().buffer().clone()
}

/// Renders the whole interface at `width` x `height` and returns it as text.
#[must_use]
pub fn render_to_string(
    state: &AppState,
    registries: &Registries,
    width: u16,
    height: u16,
) -> String {
    buffer_text(&render_buffer(state, registries, width, height))
}

/// A key press without modifiers.
#[must_use]
pub fn key(code: KeyCode) -> TuiEvent {
    TuiEvent::Input(InputEvent::Key(KeyEvent::new(code, KeyModifiers::NONE)))
}

/// A printable character key.
#[must_use]
pub fn char_key(c: char) -> TuiEvent {
    key(KeyCode::Char(c))
}

/// A key press with Ctrl.
#[must_use]
pub fn ctrl(code: KeyCode) -> TuiEvent {
    TuiEvent::Input(InputEvent::Key(KeyEvent::new(code, KeyModifiers::CONTROL)))
}

/// A key press with Alt.
#[must_use]
pub fn alt(code: KeyCode) -> TuiEvent {
    TuiEvent::Input(InputEvent::Key(KeyEvent::new(code, KeyModifiers::ALT)))
}

/// A key press with Shift.
#[must_use]
pub fn shift(code: KeyCode) -> TuiEvent {
    TuiEvent::Input(InputEvent::Key(KeyEvent::new(code, KeyModifiers::SHIFT)))
}

/// One key event per character of `text` (`\n` becomes Enter).
#[must_use]
pub fn typed(text: &str) -> Vec<TuiEvent> {
    text.chars()
        .map(|c| {
            if c == '\n' {
                key(KeyCode::Enter)
            } else {
                char_key(c)
            }
        })
        .collect()
}
