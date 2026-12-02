//! The rewind picker (`/rewind`, Esc Esc on an empty composer): a dialog
//! listing the user turns of the open session with their change counts, then
//! the restore choices for the picked turn (ADR 0021, Claude Code parity
//! T-EDIT-01).
//!
//! Like Claude Code, picking a prompt restores to the point **before** that
//! prompt was sent (boundary `before`): the prompt's own changes and every
//! later change are undone, and the prompt text returns to the composer.
//!
//! The picker is plain data plus a pure reducer ([`RewindPicker::reduce`]),
//! so it is tested without a terminal; the dispatcher owns the requests.

use craft_protocol::ids::{SessionId, TurnId};
use craft_protocol::methods::{RewindMode, TurnCheckpoint};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use crate::actions::UiAction;
use crate::components::{text, widgets};
use crate::layouts::dialog_area;
use crate::screens::RenderContext;

/// The restore choices, in Claude Code's order. "Summarize from here" and
/// "Summarize up to here" need ranged compaction, which Craft does not have
/// yet; they are not offered.
pub const CHOICES: [RewindChoice; 4] = [
    RewindChoice::Restore(RewindMode::Both),
    RewindChoice::Restore(RewindMode::Conversation),
    RewindChoice::Restore(RewindMode::Code),
    RewindChoice::Cancel,
];

/// One entry of the action list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewindChoice {
    /// Restore with this mode.
    Restore(RewindMode),
    /// Never mind.
    Cancel,
}

impl RewindChoice {
    /// Label shown in the action list.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Restore(RewindMode::Both) => "Restore code and conversation",
            Self::Restore(RewindMode::Conversation) => "Restore conversation",
            Self::Restore(RewindMode::Code) => "Restore code",
            Self::Restore(RewindMode::Unknown) | Self::Cancel => "Never mind",
        }
    }
}

/// Which list the picker shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// The user turns.
    Turns,
    /// The choices for the picked turn; the index into [`CHOICES`].
    Choices(usize),
}

/// What the dispatcher has to do after a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerOutcome {
    /// Nothing beyond redrawing.
    Stay,
    /// Close the dialog.
    Close,
    /// Close and rewind.
    Rewind {
        /// The picked turn.
        to_turn_id: TurnId,
        /// What to restore.
        mode: RewindMode,
    },
}

/// The picker's state (a dialog).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindPicker {
    /// The session being rewound.
    pub session_id: SessionId,
    /// User turns that carry a prompt, oldest first; `None` while loading.
    pub turns: Option<Vec<TurnCheckpoint>>,
    /// Selected turn (index into `turns`).
    pub selected: usize,
    /// Current list.
    pub stage: Stage,
}

impl RewindPicker {
    /// A picker waiting for `session.checkpoints.list`.
    #[must_use]
    pub fn loading(session_id: SessionId) -> Self {
        Self {
            session_id,
            turns: None,
            selected: 0,
            stage: Stage::Turns,
        }
    }

    /// Fill in the checkpoints. Turns without a prompt (no user message) are
    /// not offered; the newest turn is selected.
    pub fn loaded(&mut self, checkpoints: Vec<TurnCheckpoint>) {
        let turns: Vec<TurnCheckpoint> = checkpoints
            .into_iter()
            .filter(|c| c.prompt.as_deref().is_some_and(|p| !p.is_empty()))
            .collect();
        self.selected = turns.len().saturating_sub(1);
        self.turns = Some(turns);
        self.stage = Stage::Turns;
    }

    /// The selected turn.
    #[must_use]
    pub fn current(&self) -> Option<&TurnCheckpoint> {
        self.turns.as_ref()?.get(self.selected)
    }

    /// Turns undone when the selected one is picked (it and every later one).
    fn undone(&self) -> &[TurnCheckpoint] {
        self.turns
            .as_deref()
            .and_then(|t| t.get(self.selected..))
            .unwrap_or(&[])
    }

    /// Apply a presentation action.
    pub fn reduce(&mut self, action: &UiAction) -> PickerOutcome {
        match self.stage {
            Stage::Turns => {
                let len = self.turns.as_ref().map_or(0, Vec::len);
                match action {
                    UiAction::Move(d) | UiAction::Page(d) => {
                        self.selected = step(self.selected, *d, len);
                    }
                    UiAction::First => self.selected = 0,
                    UiAction::Last => self.selected = len.saturating_sub(1),
                    UiAction::Activate if len > 0 => self.stage = Stage::Choices(0),
                    UiAction::Cancel => return PickerOutcome::Close,
                    _ => {}
                }
                PickerOutcome::Stay
            }
            Stage::Choices(i) => match action {
                UiAction::Move(d) => {
                    self.stage = Stage::Choices(step(i, *d, CHOICES.len()));
                    PickerOutcome::Stay
                }
                UiAction::First => {
                    self.stage = Stage::Choices(0);
                    PickerOutcome::Stay
                }
                UiAction::Last => {
                    self.stage = Stage::Choices(CHOICES.len() - 1);
                    PickerOutcome::Stay
                }
                UiAction::Cancel => {
                    self.stage = Stage::Turns;
                    PickerOutcome::Stay
                }
                UiAction::Activate => match (CHOICES[i], self.current()) {
                    (RewindChoice::Restore(mode), Some(turn)) => PickerOutcome::Rewind {
                        to_turn_id: turn.turn_id.clone(),
                        mode,
                    },
                    _ => PickerOutcome::Close,
                },
                _ => PickerOutcome::Stay,
            },
        }
    }

    /// The dialog's text lines (also used by tests).
    #[must_use]
    pub fn lines(&self, pointer: &str) -> Vec<(String, bool)> {
        let Some(turns) = &self.turns else {
            return vec![("Loading checkpoints...".to_owned(), false)];
        };
        if turns.is_empty() {
            return vec![
                (
                    "Nothing to rewind: this session has no prompts yet.".to_owned(),
                    false,
                ),
                (String::new(), false),
                ("Esc close".to_owned(), false),
            ];
        }
        let blank = " ".repeat(text::width(pointer));
        match self.stage {
            Stage::Turns => {
                let mut out = vec![("Restore to the point before a prompt:".to_owned(), false)];
                for (i, t) in turns.iter().enumerate() {
                    let mark = if i == self.selected { pointer } else { &blank };
                    out.push((
                        format!(
                            "{mark} {}. {}{}",
                            t.ordinal,
                            t.prompt.as_deref().unwrap_or(""),
                            changes(t)
                        ),
                        i == self.selected,
                    ));
                }
                out.push((String::new(), false));
                out.push((
                    "Up/Down choose   Enter select   Esc close".to_owned(),
                    false,
                ));
                out
            }
            Stage::Choices(choice) => {
                let mut out = vec![("Restore to the point before:".to_owned(), false)];
                if let Some(t) = self.current() {
                    out.push((format!("  | {}", t.prompt.as_deref().unwrap_or("")), false));
                }
                out.push((String::new(), false));
                out.push((
                    "The conversation goes back to before this prompt (a new session; \
                     this one is kept)."
                        .to_owned(),
                    false,
                ));
                let undone = self.undone();
                let files: u32 = undone.iter().map(|t| t.files_changed).sum();
                let unrestorable: u32 = undone.iter().map(|t| t.not_restorable).sum();
                out.push((
                    if files == 0 {
                        "No file changes are recorded after this point.".to_owned()
                    } else {
                        format!("The code will be restored in {files} file change(s).")
                    },
                    false,
                ));
                if unrestorable > 0 {
                    out.push((
                        format!(
                            "{unrestorable} change(s) cannot be restored (too large or pruned)."
                        ),
                        false,
                    ));
                }
                out.push((String::new(), false));
                for (i, c) in CHOICES.iter().enumerate() {
                    let mark = if i == choice { pointer } else { &blank };
                    out.push((format!("{mark} {}. {}", i + 1, c.label()), i == choice));
                }
                out.push((String::new(), false));
                let shell = undone.iter().any(|t| t.shell_caveat);
                out.push((
                    format!(
                        "! Restored files go back whole, losing later changes by anyone.{}",
                        if shell {
                            " Shell commands ran after this point: their changes are not undone."
                        } else {
                            " Shell changes are not undone."
                        }
                    ),
                    false,
                ));
                out
            }
        }
    }
}

fn changes(t: &TurnCheckpoint) -> String {
    let mut parts = Vec::new();
    if t.files_changed > 0 {
        parts.push(format!("{} file(s)", t.files_changed));
    }
    if t.files_created > 0 {
        parts.push(format!("+{}", t.files_created));
    }
    if t.files_deleted > 0 {
        parts.push(format!("-{}", t.files_deleted));
    }
    if t.shell_caveat {
        parts.push("shell".to_owned());
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("  [{}]", parts.join(" "))
    }
}

fn step(i: usize, d: isize, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let max = len - 1;
    if d < 0 {
        i.saturating_sub(d.unsigned_abs())
    } else {
        i.saturating_add(d.unsigned_abs()).min(max)
    }
}

/// Draw the picker as a dialog over `area`.
pub fn render(picker: &RewindPicker, ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
    let rows = picker.lines(ctx.glyphs.pointer);
    let inner_width = usize::from(dialog_area(area, 0).width.saturating_sub(2));
    let mut wrapped: Vec<(String, bool)> = Vec::new();
    for (line, selected) in rows {
        let line = text::sanitize(&line);
        if selected {
            // Selected rows stay on one line so the highlight is readable.
            wrapped.push((
                text::truncate(&line, inner_width, ctx.glyphs.ellipsis),
                true,
            ));
        } else {
            wrapped.extend(
                text::wrap(&line, inner_width)
                    .into_iter()
                    .map(|l| (l, false)),
            );
        }
    }
    let inner = widgets::panel(
        frame,
        dialog_area(area, wrapped.len()),
        "Rewind",
        ctx.theme,
        ctx.glyphs,
    );
    // Keep the selected row visible.
    let height = usize::from(inner.height);
    let focus = wrapped.iter().position(|(_, s)| *s).unwrap_or(0);
    let skip = focus.saturating_sub(height.saturating_sub(2));
    let lines: Vec<Line<'_>> = wrapped
        .into_iter()
        .skip(skip)
        .map(|(line, selected)| {
            Line::styled(
                line,
                if selected {
                    ctx.theme.selection
                } else {
                    ctx.theme.base
                },
            )
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use chrono::Utc;
    use craft_protocol::dto::TurnStatus;

    fn cp(n: u64, prompt: Option<&str>, files: u32, shell: bool) -> TurnCheckpoint {
        TurnCheckpoint {
            turn_id: format!("trn_01926f1c-3b7a-7d2e-8c11-5a4b9e0f7d{n:02}")
                .parse()
                .unwrap(),
            ordinal: n,
            status: TurnStatus::Completed,
            prompt: prompt.map(str::to_owned),
            created_at: Utc::now(),
            files_changed: files,
            files_created: 0,
            files_deleted: 0,
            not_restorable: 0,
            shell_caveat: shell,
        }
    }

    fn picker() -> RewindPicker {
        let mut p =
            RewindPicker::loading("ses_01926f1c-3b7a-7d2e-8c11-5a4b9e0f7d21".parse().unwrap());
        p.loaded(vec![
            cp(1, Some("first"), 1, false),
            cp(2, None, 0, false),
            cp(3, Some("second"), 2, true),
        ]);
        p
    }

    #[test]
    fn turns_without_a_prompt_are_not_offered_and_the_newest_is_selected() {
        let p = picker();
        assert_eq!(p.turns.as_ref().unwrap().len(), 2);
        assert_eq!(p.current().unwrap().ordinal, 3);
    }

    #[test]
    fn picking_a_turn_and_a_choice_rewinds_before_it() {
        let mut p = picker();
        assert_eq!(p.reduce(&UiAction::Move(-1)), PickerOutcome::Stay);
        assert_eq!(p.current().unwrap().ordinal, 1);
        assert_eq!(p.reduce(&UiAction::Activate), PickerOutcome::Stay);
        assert_eq!(p.stage, Stage::Choices(0));
        p.reduce(&UiAction::Move(2));
        let out = p.reduce(&UiAction::Activate);
        assert_eq!(
            out,
            PickerOutcome::Rewind {
                to_turn_id: p.current().unwrap().turn_id.clone(),
                mode: RewindMode::Code
            }
        );
    }

    #[test]
    fn esc_goes_back_then_closes_and_never_mind_closes() {
        let mut p = picker();
        p.reduce(&UiAction::Activate);
        assert_eq!(p.reduce(&UiAction::Cancel), PickerOutcome::Stay);
        assert_eq!(p.stage, Stage::Turns);
        assert_eq!(p.reduce(&UiAction::Cancel), PickerOutcome::Close);
        p.reduce(&UiAction::Activate);
        p.reduce(&UiAction::Last);
        assert_eq!(p.reduce(&UiAction::Activate), PickerOutcome::Close);
    }

    #[test]
    fn selection_is_clamped() {
        let mut p = picker();
        p.reduce(&UiAction::Move(10));
        assert_eq!(p.selected, 1);
        p.reduce(&UiAction::Move(-10));
        assert_eq!(p.selected, 0);
    }

    #[test]
    fn lines_show_change_counts_choices_and_the_shell_caveat() {
        let mut p = picker();
        let rows: Vec<String> = p.lines(">").into_iter().map(|(l, _)| l).collect();
        assert!(
            rows.iter()
                .any(|l| l.contains("3. second") && l.contains("2 file(s)") && l.contains("shell"))
        );
        p.reduce(&UiAction::Move(-1));
        p.reduce(&UiAction::Activate);
        let rows: Vec<(String, bool)> = p.lines(">");
        assert!(
            rows.iter()
                .any(|(l, sel)| *sel && l.contains("Restore code and conversation"))
        );
        assert!(rows.iter().any(|(l, _)| l.contains("3 file change(s)")));
        assert!(
            rows.iter()
                .any(|(l, _)| l.contains("their changes are not undone"))
        );
        assert!(rows.iter().any(|(l, _)| l.contains("Never mind")));
    }

    #[test]
    fn an_empty_or_loading_picker_says_so() {
        let mut p =
            RewindPicker::loading("ses_01926f1c-3b7a-7d2e-8c11-5a4b9e0f7d21".parse().unwrap());
        assert!(p.lines(">")[0].0.contains("Loading"));
        assert_eq!(p.reduce(&UiAction::Activate), PickerOutcome::Stay);
        p.loaded(Vec::new());
        assert!(p.lines(">")[0].0.contains("Nothing to rewind"));
        assert_eq!(p.reduce(&UiAction::Cancel), PickerOutcome::Close);
    }
}
