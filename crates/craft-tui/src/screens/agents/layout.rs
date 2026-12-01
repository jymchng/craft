//! Geometry of the hub, as pure functions of the terminal size and the hub
//! state (§10.11). Rendering, paging and the animation budget all use these
//! functions, so "which rows are visible" has a single answer.

use ratatui::layout::Rect;

use crate::navigation::routes;
use crate::state::hub::{self, HubLine, HubOrigin, HubRow};
use crate::state::{AppState, Dialog, UiState};

/// Terminal size classes of §10.11.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SizeClass {
    /// Under 80 columns or 24 rows: counts line only, no badge column.
    Small,
    /// 80x24 up to the wide class: counts and defaults lines.
    Medium,
    /// 120x40 and larger: three header lines, mode column.
    Wide,
    /// 160x50 and larger: workspace column as well.
    Huge,
}

impl SizeClass {
    /// The class of a `width` x `height` terminal.
    #[must_use]
    pub const fn of(width: u16, height: u16) -> Self {
        if width >= 160 && height >= 50 {
            Self::Huge
        } else if width >= 120 && height >= 40 {
            Self::Wide
        } else if width >= 80 && height >= 24 {
            Self::Medium
        } else {
            Self::Small
        }
    }

    /// Header lines above the list.
    #[must_use]
    pub const fn header_rows(self) -> u16 {
        match self {
            Self::Small => 1,
            Self::Medium => 2,
            Self::Wide | Self::Huge => 3,
        }
    }
}

/// What the panel above the input shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeekMode {
    /// Nothing.
    Closed,
    /// The peek panel of the selected row.
    Panel,
    /// The approval prompt (an approval of a peeked row is being decided).
    Prompt,
}

/// The regions of the hub inside the shell body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Areas {
    /// Header lines (counts, defaults).
    pub header: Rect,
    /// The "you left ..." banner.
    pub banner: Rect,
    /// The list.
    pub list: Rect,
    /// Peek panel or approval prompt.
    pub peek: Rect,
    /// Rule and dispatch input.
    pub input: Rect,
    /// Key hints.
    pub hints: Rect,
}

/// List rows kept above the approval prompt when there is room.
const LIST_ABOVE_PROMPT: u16 = 3;

/// Splits `body` for a terminal of `size`.
#[must_use]
pub fn areas(body: Rect, size: (u16, u16), banner: bool, peek: PeekMode) -> Areas {
    let class = SizeClass::of(size.0, size.1);
    let tall = size.1 >= 24;
    let mut left = body.height;
    let mut take = |want: u16| {
        let got = want.min(left);
        left -= got;
        got
    };
    // The input and hints are never pushed off screen; the header and the
    // banner go first when rows are short.
    let input = take(2);
    let hints = take(1);
    let header = take(class.header_rows());
    let banner = take(u16::from(banner && tall));
    let rest = left;
    let peek_rows = match peek {
        PeekMode::Closed => 0,
        _ if !tall => rest,
        PeekMode::Panel => (rest * 2 / 5).max(rest.min(4)),
        PeekMode::Prompt => rest.saturating_sub(LIST_ABOVE_PROMPT),
    };
    let list = rest - peek_rows;
    let mut y = body.y;
    let mut next = |height: u16| {
        let rect = Rect { y, height, ..body };
        y += height;
        rect
    };
    let header = next(header);
    let banner = next(banner);
    let list = next(list);
    let peek = next(peek_rows);
    let input = next(input);
    let hints = next(hints);
    Areas {
        header,
        banner,
        list,
        peek,
        input,
        hints,
    }
}

/// The panel mode the state asks for.
#[must_use]
pub fn peek_mode(ui: &UiState) -> PeekMode {
    if matches!(ui.overlays.dialog, Some(Dialog::Approval(_))) {
        PeekMode::Prompt
    } else if ui.hub.peek {
        PeekMode::Panel
    } else {
        PeekMode::Closed
    }
}

/// Whether the banner naming the session left with `←` is shown.
#[must_use]
pub fn shows_banner(ui: &UiState) -> bool {
    let hub = &ui.hub;
    hub.origin == HubOrigin::Conversation && hub.came_from.is_some()
}

/// The shell body for the current terminal size (the same computation as
/// the renderer's, notifications included).
#[must_use]
pub fn body(state: &AppState) -> Rect {
    let (width, height) = state.ui.terminal.size;
    let notices = crate::layouts::notice_lines(state, usize::from(width)).len();
    crate::layouts::shell(
        Rect::new(0, 0, width, height),
        u16::try_from(notices).unwrap_or(0),
    )
    .body
}

/// The hub regions of `body` for the current state.
#[must_use]
pub fn current(ui: &UiState, body: Rect) -> Areas {
    areas(body, ui.terminal.size, shows_banner(ui), peek_mode(ui))
}

/// The list lines, the selected line and the visible window.
#[must_use]
pub fn list_view(
    ui: &UiState,
    rows: &[HubRow<'_>],
    body: Rect,
) -> (Vec<HubLine>, usize, std::ops::Range<usize>) {
    list_view_in(ui, rows, usize::from(current(ui, body).list.height))
}

/// [`list_view`] for a list of `height` rows.
#[must_use]
pub fn list_view_in(
    ui: &UiState,
    rows: &[HubRow<'_>],
    height: usize,
) -> (Vec<HubLine>, usize, std::ops::Range<usize>) {
    let (width, rows_total) = ui.terminal.size;
    let small = SizeClass::of(width, rows_total) == SizeClass::Small;
    let lines = hub::plan(rows, &ui.hub, height, small);
    let selected = hub::selected_line(&lines, rows, &ui.hub);
    let window = hub::visible_window(selected, lines.len(), height);
    (lines, selected, window)
}

/// Sessions whose row animates right now: the hub is the current screen,
/// motion is allowed, and the row is visible, running and fresh.
#[must_use]
pub fn animated(state: &AppState) -> Vec<craft_protocol::ids::SessionId> {
    if state.ui.navigation.current().as_str() != routes::AGENTS
        || crate::layouts::too_small(Rect::new(
            0,
            0,
            state.ui.terminal.size.0,
            state.ui.terminal.size.1,
        ))
    {
        return Vec::new();
    }
    let rows = hub::rows(state);
    let (lines, _, window) = list_view(&state.ui, &rows, body(state));
    hub::animated_rows(&rows, &lines, window, state.now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_and_hints_always_fit_and_regions_do_not_overlap() {
        for (w, h) in [
            (60u16, 20u16),
            (80, 24),
            (120, 40),
            (160, 50),
            (40, 10),
            (200, 8),
        ] {
            for peek in [PeekMode::Closed, PeekMode::Panel, PeekMode::Prompt] {
                let body = Rect::new(0, 1, w, h.saturating_sub(2));
                let a = areas(body, (w, h), true, peek);
                let total = a.header.height
                    + a.banner.height
                    + a.list.height
                    + a.peek.height
                    + a.input.height
                    + a.hints.height;
                assert_eq!(total, body.height, "{w}x{h} {peek:?}");
                assert_eq!(a.hints.bottom(), body.bottom());
                if body.height >= 3 {
                    assert_eq!(a.input.height, 2);
                }
            }
        }
    }

    #[test]
    fn small_terminals_let_the_peek_replace_the_list() {
        let body = Rect::new(0, 1, 60, 18);
        let a = areas(body, (60, 20), false, PeekMode::Panel);
        assert_eq!(a.list.height, 0);
        assert!(a.peek.height > 0);
        let a = areas(Rect::new(0, 1, 80, 22), (80, 24), false, PeekMode::Panel);
        assert!(a.list.height > 0 && a.peek.height > 0);
    }
}
