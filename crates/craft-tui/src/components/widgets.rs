//! Small shared widgets: panels, selectable lists, empty states, geometry.
//!
//! Deliberately plain. The visual phase replaces the look; the functions and
//! their contracts (pure, total for any `Rect`, themed through tokens) stay.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use super::text;
use crate::themes::{Glyphs, Theme};

/// A rectangle of at most `width` x `height` centered inside `area`.
#[must_use]
pub fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

/// The inner area of a bordered panel (zero-sized when `area` is too small).
#[must_use]
pub fn inner(area: Rect) -> Rect {
    Rect {
        x: area.x.saturating_add(1),
        y: area.y.saturating_add(1),
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(2),
    }
}

/// Draws a bordered, titled panel over `area` (clearing what is below) and
/// returns its inner area.
pub fn panel(
    frame: &mut Frame<'_>,
    area: Rect,
    title: &str,
    theme: &Theme,
    glyphs: Glyphs,
) -> Rect {
    if area.width < 2 || area.height < 2 {
        return Rect {
            width: 0,
            height: 0,
            ..area
        };
    }
    frame.render_widget(Clear, area);
    let title = text::truncate(
        title,
        usize::from(area.width.saturating_sub(4)),
        glyphs.ellipsis,
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(glyphs.border)
        .border_style(theme.focus)
        .style(theme.base)
        .title(Span::styled(format!(" {title} "), theme.accent));
    frame.render_widget(block, area);
    inner(area)
}

/// Renders a centered one-line message for an empty or unavailable view.
pub fn empty_state(frame: &mut Frame<'_>, area: Rect, message: &str, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let lines = text::wrap(message, usize::from(area.width));
    let height = u16::try_from(lines.len())
        .unwrap_or(u16::MAX)
        .min(area.height);
    let target = Rect {
        y: area.y + (area.height - height) / 2,
        height,
        ..area
    };
    let lines: Vec<Line<'_>> = lines
        .into_iter()
        .map(|l| Line::styled(l, theme.dim).centered())
        .collect();
    frame.render_widget(Paragraph::new(lines), target);
}

/// The first visible row so that `selected` stays inside a window of
/// `height` rows over `len` rows.
#[must_use]
pub fn window_start(selected: usize, len: usize, height: usize) -> usize {
    if height == 0 || len <= height {
        return 0;
    }
    selected.saturating_sub(height / 2).min(len - height)
}

/// Renders a selectable list: one row per entry, the selected row marked with
/// the pointer glyph *and* the selection style, scrolled to keep it visible.
pub fn list(
    frame: &mut Frame<'_>,
    area: Rect,
    rows: &[String],
    selected: usize,
    theme: &Theme,
    glyphs: Glyphs,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let height = usize::from(area.height);
    let start = window_start(selected, rows.len(), height);
    let marker_width = text::width(glyphs.pointer) + 1;
    let room = usize::from(area.width).saturating_sub(marker_width);
    let lines: Vec<Line<'_>> = rows
        .iter()
        .enumerate()
        .skip(start)
        .take(height)
        .map(|(index, row)| {
            let body = text::truncate(&text::sanitize(row), room, glyphs.ellipsis);
            if index == selected {
                Line::styled(format!("{} {body}", glyphs.pointer), theme.selection)
            } else {
                Line::styled(
                    format!("{} {body}", " ".repeat(marker_width - 1)),
                    theme.base,
                )
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}
