//! The workspace diff (`/diff`): uncommitted changes of the session's
//! workspace against `HEAD`, as the daemon reports them.
//!
//! The file list comes from `workspace.status` (branch, ahead/behind, one
//! row per changed file with an `untracked` badge), the line counts and the
//! per-file text from `workspace.diff` (working tree and index against
//! `HEAD`, untracked files as additions, secrets already redacted by the
//! daemon). Enter (or →) opens a file's diff with numbered, coloured `+`/`-`
//! lines; ← or Esc goes back to the list and Esc there closes the overlay,
//! following Claude Code's `/diff` dialog. A diff cut at the daemon's size
//! cap says so, a binary file is marked as such, and a file the whole-tree
//! diff left out for lack of budget is fetched on its own when opened. A
//! workspace that is not a git repository shows the daemon's reason
//! (`-32009`).
//!
//! Owns `UiState::controls.diff`.

use craft_protocol::methods::{WorkspaceChangeKind, WorkspaceFileDiff, WorkspaceFileStatus};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{RenderContext, Screen, UpdateContext, move_selection};
use crate::actions::{ClientAction, NavAction, TuiAction, UiAction};
use crate::components::{diff, rich, widgets};
use crate::navigation::{RouteDefinition, routes};
use crate::state::{AppState, ApplicationCache, UiState};

/// The diff overlay.
#[derive(Debug, Clone, Copy, Default)]
pub struct DiffScreen;

/// Rows above the list (summary) and below it (key hint).
const CHROME_ROWS: u16 = 2;

/// One-letter code of a change, as `git status --short` writes it.
#[must_use]
pub const fn change_code(change: WorkspaceChangeKind) -> &'static str {
    match change {
        WorkspaceChangeKind::Added => "A",
        WorkspaceChangeKind::Modified => "M",
        WorkspaceChangeKind::Deleted => "D",
        WorkspaceChangeKind::Renamed => "R",
        WorkspaceChangeKind::Copied => "C",
        WorkspaceChangeKind::TypeChanged => "T",
        WorkspaceChangeKind::Untracked => "?",
        WorkspaceChangeKind::Conflicted => "U",
        _ => " ",
    }
}

fn files(app: &ApplicationCache) -> &[WorkspaceFileStatus] {
    app.controls
        .status
        .as_ref()
        .map_or(&[], |status| status.files.as_slice())
}

fn counts(diff: Option<&WorkspaceFileDiff>) -> String {
    let Some(diff) = diff else {
        return String::new();
    };
    if diff.binary {
        return "binary".to_owned();
    }
    let mut out = Vec::new();
    if let Some(added) = diff.additions.filter(|n| *n > 0) {
        out.push(format!("+{added}"));
    }
    if let Some(deleted) = diff.deletions.filter(|n| *n > 0) {
        out.push(format!("-{deleted}"));
    }
    out.join(" ")
}

/// The list row of a changed file.
#[must_use]
pub fn file_row(file: &WorkspaceFileStatus, diff: Option<&WorkspaceFileDiff>) -> String {
    let mut row = format!("{}  ", change_code(file.change));
    if let Some(original) = &file.original_path {
        row.push_str(&format!("{original} -> "));
    }
    row.push_str(&file.path);
    if file.change == WorkspaceChangeKind::Untracked {
        row.push_str("  untracked");
    }
    let counts = counts(diff);
    if !counts.is_empty() {
        row.push_str("  ");
        row.push_str(&counts);
    }
    row
}

fn selected_path(ui: &UiState, app: &ApplicationCache) -> Option<String> {
    let list = files(app);
    list.get(ui.controls.diff.selected.min(list.len().saturating_sub(1)))
        .map(|f| f.path.clone())
}

/// The file's diff still has to be fetched on its own.
fn needs_fetch(app: &ApplicationCache, path: &str) -> bool {
    let controls = &app.controls;
    if controls.diff.is_none() {
        return false; // the whole-tree diff is still on its way
    }
    match controls.file_diff(path) {
        None => true,
        Some(diff) => diff.diff.is_none() && !diff.binary && diff.truncated,
    }
}

/// The lines of the detail view of `path` at `width`.
#[must_use]
pub fn detail_lines(ctx: &RenderContext<'_>, path: &str, width: usize) -> Vec<Line<'static>> {
    let theme = ctx.theme;
    let glyphs = ctx.glyphs;
    let controls = &ctx.state.app.controls;
    let note = |text: &str| Line::styled(text.to_owned(), theme.dim);
    let Some(file) = controls.file_diff(path) else {
        return vec![note(if controls.diff.is_none() {
            "Loading the diff..."
        } else {
            "Loading this file's diff..."
        })];
    };
    let mut lines = Vec::new();
    if file.binary {
        lines.push(note("Binary file: no text diff."));
        return lines;
    }
    match &file.diff {
        Some(text) if !text.trim().is_empty() => {
            lines.extend(diff::render(text, width, theme, glyphs, None));
        }
        _ if file.change == WorkspaceChangeKind::Untracked => {
            lines.push(note("New file with no content to show."));
        }
        _ if file.truncated => lines.push(note("Loading this file's diff...")),
        _ => lines.push(note("No textual changes (mode or type change only).")),
    }
    if file.truncated && file.diff.is_some() {
        lines.push(Line::styled(
            format!(
                "{} diff truncated at the daemon's size cap",
                glyphs.ellipsis
            ),
            theme.warn,
        ));
    }
    lines
}

fn raw_rows(app: &ApplicationCache, path: &str) -> usize {
    app.controls
        .file_diff(path)
        .and_then(|d| d.diff.as_ref())
        .map_or(0, |text| text.lines().count())
}

impl Screen for DiffScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::DIFF,
            "Uncommitted changes (git diff HEAD)",
            "the workspace's changes against HEAD",
        )
        .needs_session()
        .parent(routes::CONVERSATION)
        .unlisted()
    }

    fn on_enter(&self, _state: &AppState) -> Vec<TuiAction> {
        vec![
            TuiAction::screen("reset"),
            TuiAction::Client(ClientAction::LoadWorkspaceDiff),
        ]
    }

    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        let len = files(ctx.app).len();
        let page = isize::try_from(ctx.page.saturating_sub(usize::from(CHROME_ROWS) + 1).max(1))
            .unwrap_or(1);
        let path = selected_path(ui, ctx.app);
        let state = &mut ui.controls.diff;
        if state.detail {
            let rows = path.as_deref().map_or(0, |p| raw_rows(ctx.app, p));
            let scroll = |by: isize, state: &mut crate::state::controls::DiffUi| {
                state.scroll = state.scroll.saturating_add_signed(by).min(rows);
            };
            match action {
                UiAction::Move(delta) => scroll(*delta, state),
                UiAction::Page(pages) => scroll(pages.saturating_mul(page), state),
                UiAction::First => state.scroll = 0,
                UiAction::Last => state.scroll = rows,
                UiAction::Cancel | UiAction::PrevTab => {
                    state.detail = false;
                    state.scroll = 0;
                }
                _ => {}
            }
            return Vec::new();
        }
        match action {
            UiAction::Screen(name) if name == "reset" => *state = Default::default(),
            UiAction::Move(delta) => state.selected = move_selection(state.selected, *delta, len),
            UiAction::Page(pages) => {
                state.selected = move_selection(state.selected, pages.saturating_mul(page), len);
            }
            UiAction::First => state.selected = 0,
            UiAction::Last => state.selected = len.saturating_sub(1),
            UiAction::Activate | UiAction::NextTab => {
                let Some(path) = path else {
                    return Vec::new();
                };
                state.detail = true;
                state.scroll = 0;
                if needs_fetch(ctx.app, &path) {
                    return vec![TuiAction::Client(ClientAction::LoadFileDiff(path))];
                }
            }
            UiAction::Cancel => return vec![TuiAction::Navigation(NavAction::Back)],
            _ => {}
        }
        Vec::new()
    }

    fn render(&self, ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let state = ctx.state;
        let theme = ctx.theme;
        let glyphs = ctx.glyphs;
        let width = usize::from(area.width);
        let controls = &state.app.controls;
        if let Some(error) = &controls.diff_error {
            widgets::empty_state(frame, area, error, theme);
            return;
        }
        let Some(status) = &controls.status else {
            widgets::empty_state(frame, area, "Loading the workspace status...", theme);
            return;
        };
        let list = files(&state.app);
        // Summary row: branch, ahead/behind, totals.
        let mut summary = Vec::new();
        match &status.branch {
            Some(branch) => summary.push(branch.clone()),
            None => summary.push("detached HEAD".to_owned()),
        }
        if let Some(ahead) = status.ahead.filter(|n| *n > 0) {
            summary.push(format!("{}{ahead}", glyphs.up));
        }
        if let Some(behind) = status.behind.filter(|n| *n > 0) {
            summary.push(format!("{}{behind}", glyphs.down));
        }
        let mut summary = summary.join(" ");
        if list.is_empty() {
            summary.push_str(&format!("{}working tree clean", glyphs.middot));
        } else {
            let noun = if list.len() == 1 { "file" } else { "files" };
            summary.push_str(&format!("{}{} {noun} changed", glyphs.middot, list.len()));
        }
        if let Some(diff) = &controls.diff {
            summary.push_str(&format!(
                "{}+{} -{}",
                glyphs.middot, diff.additions, diff.deletions
            ));
            if diff.truncated {
                summary.push_str(&format!("{}some text cut at the size cap", glyphs.middot));
            }
        }
        let ui = &state.ui.controls.diff;
        let selected = ui.selected.min(list.len().saturating_sub(1));
        let detail = ui.detail && !list.is_empty();
        let header = if detail {
            list.get(selected).map_or_else(String::new, |file| {
                file_row(file, controls.file_diff(&file.path))
            })
        } else {
            summary
        };
        frame.render_widget(
            Paragraph::new(Line::from(rich::truncate(
                vec![Span::styled(header, theme.accent)],
                width,
                glyphs.ellipsis,
            ))),
            Rect { height: 1, ..area },
        );
        if area.height <= CHROME_ROWS {
            return;
        }
        let body = Rect {
            y: area.y + 1,
            height: area.height - CHROME_ROWS,
            ..area
        };
        let hint = if detail {
            format!(
                "  {}/{} scroll{}{}/Esc back",
                glyphs.up,
                glyphs.down,
                glyphs.middot,
                if glyphs.up == "↑" { "←" } else { "Left" },
            )
        } else {
            format!(
                "  {}/{} select{}Enter view{}Esc close",
                glyphs.up, glyphs.down, glyphs.middot, glyphs.middot
            )
        };
        frame.render_widget(
            Paragraph::new(Line::from(rich::truncate(
                vec![Span::styled(hint, theme.dim)],
                width,
                glyphs.ellipsis,
            ))),
            Rect {
                y: area.y + area.height - 1,
                height: 1,
                ..area
            },
        );
        if list.is_empty() {
            widgets::empty_state(frame, body, "No uncommitted changes.", theme);
            return;
        }
        if detail {
            let path = &list[selected].path;
            let lines = detail_lines(ctx, path, width);
            let height = usize::from(body.height);
            let start = ui.scroll.min(lines.len().saturating_sub(height));
            let shown: Vec<Line<'static>> = lines.into_iter().skip(start).take(height).collect();
            frame.render_widget(Paragraph::new(shown), body);
            return;
        }
        let rows: Vec<String> = list
            .iter()
            .map(|file| file_row(file, controls.file_diff(&file.path)))
            .collect();
        widgets::list(frame, body, &rows, selected, theme, glyphs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(path: &str, change: WorkspaceChangeKind) -> WorkspaceFileStatus {
        WorkspaceFileStatus {
            path: path.to_owned(),
            original_path: None,
            change,
            staged: false,
            unstaged: true,
        }
    }

    #[test]
    fn rows_show_change_badges_and_counts() {
        let diff = WorkspaceFileDiff {
            path: "a.rs".into(),
            original_path: None,
            change: WorkspaceChangeKind::Modified,
            additions: Some(3),
            deletions: Some(1),
            binary: false,
            diff: None,
            truncated: false,
        };
        assert_eq!(
            file_row(&status("a.rs", WorkspaceChangeKind::Modified), Some(&diff)),
            "M  a.rs  +3 -1"
        );
        assert_eq!(
            file_row(&status("new.txt", WorkspaceChangeKind::Untracked), None),
            "?  new.txt  untracked"
        );
        let binary = WorkspaceFileDiff {
            binary: true,
            additions: None,
            deletions: None,
            ..diff
        };
        assert_eq!(
            file_row(
                &status("logo.png", WorkspaceChangeKind::Added),
                Some(&binary)
            ),
            "A  logo.png  binary"
        );
    }
}
