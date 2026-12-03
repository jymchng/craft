//! Optional vim editing for the composer (`editor_mode = "vim"`, Claude
//! Code's `editorMode`).
//!
//! A small, deliberate subset, matching what Claude Code's vim mode was seen
//! to do (hands-on journal T-CFG-01: `0 dw u v e x i A`) plus the everyday
//! rest:
//!
//! * modes: insert (the default, so typing works at once), normal, visual
//!   (character-wise);
//! * motions: `h l j k w b e 0 ^ $ gg G`, Left/Right, Backspace; a count in
//!   front repeats (`3w`);
//! * operators `d c y` with a motion, doubled for whole lines (`dd cc yy`);
//!   `x X D C s S r p P u`; `i a I A o O` enter insert mode;
//! * visual mode: motions extend, `d x y c` act on the selection.
//!
//! `j` and `k` at the first and last line are the composer's Up and Down
//! (queued inputs, then the history): [`VimOutcome::Vertical`].
//! Keys with Ctrl or Alt pass through to the usual editing keys; any
//! other unknown key in normal mode is ignored (never typed). Esc leaves
//! insert or visual mode; in normal mode the caller gives Esc its usual
//! meaning (interrupt the turn).
//!
//! The model is pure: it changes an [`Editor`] through its public methods.

use crossterm::event::KeyCode;

use super::editor::Editor;
use crate::commands::keybindings::KeyChord;

/// Largest count accepted in front of a command.
const MAX_COUNT: usize = 999;

/// The vim mode of the composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VimMode {
    /// Typing inserts text.
    #[default]
    Insert,
    /// Keys are motions and operators.
    Normal,
    /// A character-wise selection is being extended.
    Visual,
}

/// What [`Vim::handle_key`] did with a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VimOutcome {
    /// The key was consumed (motion, operator, mode change, pending key).
    Handled,
    /// Not a vim key in this mode: the caller applies its usual editing.
    PassThrough,
    /// `k` on the first line or `j` on the last one in normal mode: the
    /// caller applies its Up (`true`) or Down, which knows about queued
    /// inputs and the history.
    Vertical(bool),
    /// `/` in normal mode: the caller opens its history search (Claude
    /// Code's vim mode; spec cell K6).
    Search,
}

/// Vim state of the composer: mode, pending operator, count, register.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Vim {
    mode: VimMode,
    /// `d`, `c`, `y` waiting for a motion, `g` for the second `g`, `r` for
    /// the replacement character.
    pending: Option<char>,
    count: Option<usize>,
    /// What the last delete or yank took, and whether it was whole lines.
    register: String,
    linewise: bool,
    /// Where the visual selection started.
    anchor: (usize, usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Blank,
    Word,
    Punct,
}

fn class(c: char) -> Class {
    if c.is_whitespace() {
        Class::Blank
    } else if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

fn chars(editor: &Editor, row: usize) -> Vec<char> {
    editor
        .lines()
        .get(row)
        .map(|line| line.chars().collect())
        .unwrap_or_default()
}

fn line_len(editor: &Editor, row: usize) -> usize {
    editor
        .lines()
        .get(row)
        .map_or(0, |line| line.chars().count())
}

/// Start of the next word (may move to the next line).
fn word_forward(editor: &Editor, (row, col): (usize, usize)) -> (usize, usize) {
    let line = chars(editor, row);
    let mut col = col;
    if let Some(&c) = line.get(col) {
        let start = class(c);
        if start != Class::Blank {
            while line.get(col).is_some_and(|c| class(*c) == start) {
                col += 1;
            }
        }
    }
    while line.get(col).is_some_and(|c| class(*c) == Class::Blank) {
        col += 1;
    }
    if col >= line.len() && row + 1 < editor.lines().len() {
        let next = chars(editor, row + 1);
        let first = next.iter().take_while(|c| c.is_whitespace()).count();
        return (row + 1, first);
    }
    (row, col.min(line.len()))
}

/// Start of the previous word (may move to the previous line).
fn word_back(editor: &Editor, (row, col): (usize, usize)) -> (usize, usize) {
    let (mut row, mut col) = (row, col);
    let mut line = chars(editor, row);
    loop {
        while col > 0 && class(line[col - 1]) == Class::Blank {
            col -= 1;
        }
        if col > 0 || row == 0 {
            break;
        }
        row -= 1;
        line = chars(editor, row);
        col = line.len();
    }
    if col == 0 {
        return (row, 0);
    }
    let kind = class(line[col - 1]);
    while col > 0 && class(line[col - 1]) == kind {
        col -= 1;
    }
    (row, col)
}

/// Last character of the current or next word.
fn word_end(editor: &Editor, (row, col): (usize, usize)) -> (usize, usize) {
    let (mut row, mut col) = (row, col + 1);
    let mut line = chars(editor, row);
    loop {
        while line.get(col).is_some_and(|c| class(*c) == Class::Blank) {
            col += 1;
        }
        if col < line.len() || row + 1 >= editor.lines().len() {
            break;
        }
        row += 1;
        col = 0;
        line = chars(editor, row);
    }
    let Some(&c) = line.get(col) else {
        return (row, line.len().saturating_sub(1));
    };
    let kind = class(c);
    while line.get(col + 1).is_some_and(|c| class(*c) == kind) {
        col += 1;
    }
    (row, col)
}

impl Vim {
    /// The current mode.
    #[must_use]
    pub const fn mode(&self) -> VimMode {
        self.mode
    }

    /// The label shown on the composer rule.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self.mode {
            VimMode::Insert => "-- INSERT --",
            VimMode::Normal => "-- NORMAL --",
            VimMode::Visual => "-- VISUAL --",
        }
    }

    /// Esc: leaves insert or visual mode, or drops a pending operator or
    /// count (true). Returns false in plain normal mode, so the caller can
    /// apply its own Esc (interrupt the turn).
    pub fn escape(&mut self, editor: &mut Editor) -> bool {
        let pending = self.pending.take().is_some() | self.count.take().is_some();
        match self.mode {
            VimMode::Insert => {
                self.mode = VimMode::Normal;
                // Like vim, the cursor steps back onto the last character.
                let (row, col) = editor.cursor();
                editor.set_cursor(row, col.saturating_sub(1));
                true
            }
            VimMode::Visual => {
                self.mode = VimMode::Normal;
                true
            }
            VimMode::Normal => pending,
        }
    }

    /// Back to insert mode with nothing pending (after a submit or a clear).
    pub fn reset(&mut self) {
        self.mode = VimMode::Insert;
        self.pending = None;
        self.count = None;
    }

    /// The selected range in visual mode, as ordered `(row, column)`
    /// positions with the end exclusive.
    #[must_use]
    pub fn selection(&self, editor: &Editor) -> Option<((usize, usize), (usize, usize))> {
        if self.mode != VimMode::Visual {
            return None;
        }
        let cursor = editor.cursor();
        let (from, to) = if self.anchor <= cursor {
            (self.anchor, cursor)
        } else {
            (cursor, self.anchor)
        };
        Some((from, (to.0, (to.1 + 1).min(line_len(editor, to.0)))))
    }

    /// Applies a key that no command claimed.
    pub fn handle_key(&mut self, editor: &mut Editor, chord: KeyChord) -> VimOutcome {
        if self.mode == VimMode::Insert || !chord.modifiers.is_empty() {
            return VimOutcome::PassThrough;
        }
        let key = match chord.code {
            KeyCode::Char(c) => c,
            KeyCode::Left | KeyCode::Backspace => 'h',
            KeyCode::Right => 'l',
            KeyCode::Delete if self.mode == VimMode::Normal => 'x',
            KeyCode::Home => '0',
            KeyCode::End => '$',
            _ => return VimOutcome::PassThrough,
        };
        match self.pending.take() {
            Some('r') => {
                self.replace_chars(editor, key);
                self.count = None;
                return VimOutcome::Handled;
            }
            Some('g') => {
                if key == 'g' {
                    self.motion(editor, 'G', Some(0));
                }
                return VimOutcome::Handled;
            }
            Some(operator) => {
                self.operate(editor, operator, key);
                return VimOutcome::Handled;
            }
            None => {}
        }
        // A count: digits, except a leading 0 (start of the line).
        if let Some(digit) = key.to_digit(10)
            && (digit > 0 || self.count.is_some())
        {
            let count = self.count.unwrap_or(0) * 10 + digit as usize;
            self.count = Some(count.min(MAX_COUNT));
            return VimOutcome::Handled;
        }
        if self.mode == VimMode::Normal && key == '/' {
            self.count = None;
            return VimOutcome::Search;
        }
        // At the first or last line `k` and `j` are the composer's Up and
        // Down (queued inputs, then the history).
        if self.mode == VimMode::Normal && matches!(key, 'k' | 'j') {
            let (row, _) = editor.cursor();
            let up = key == 'k';
            if (up && row == 0) || (!up && row + 1 >= editor.lines().len()) {
                self.count = None;
                return VimOutcome::Vertical(up);
            }
        }
        if self.mode == VimMode::Visual {
            self.visual(editor, key);
        } else {
            self.normal(editor, key);
        }
        VimOutcome::Handled
    }

    fn take_count(&mut self) -> usize {
        self.count.take().unwrap_or(1).max(1)
    }

    /// Where `motion` leads from the cursor, `count` times. `None` for a key
    /// that is not a motion.
    fn target(editor: &Editor, motion: char, count: usize) -> Option<(usize, usize)> {
        let (row, col) = editor.cursor();
        let last_row = editor.lines().len() - 1;
        let mut at = (row, col);
        match motion {
            'h' => at.1 = col.saturating_sub(count),
            'l' => at.1 = (col + count).min(line_len(editor, row)),
            '0' => at.1 = 0,
            '^' => {
                at.1 = chars(editor, row)
                    .iter()
                    .take_while(|c| c.is_whitespace())
                    .count();
            }
            '$' => at.1 = line_len(editor, row),
            'w' => (0..count).for_each(|_| at = word_forward(editor, at)),
            'b' => (0..count).for_each(|_| at = word_back(editor, at)),
            'e' => (0..count).for_each(|_| at = word_end(editor, at)),
            'j' => at = ((row + count).min(last_row), col),
            'k' => at = (row.saturating_sub(count), col),
            'G' => at = (last_row, 0),
            _ => return None,
        }
        Some(at)
    }

    /// Moves the cursor; `line` is an explicit line for `G` and `gg`.
    fn motion(&mut self, editor: &mut Editor, motion: char, line: Option<usize>) {
        let count = self.take_count();
        if let Some(row) = line {
            editor.set_cursor(row, 0);
            return;
        }
        if let Some((row, col)) = Self::target(editor, motion, count) {
            editor.set_cursor(row, col);
        }
    }

    /// Keeps the normal-mode cursor on a character, as vim does.
    fn settle(editor: &mut Editor) {
        let (row, col) = editor.cursor();
        let len = line_len(editor, row);
        if len > 0 && col >= len {
            editor.set_cursor(row, len - 1);
        }
    }

    fn normal(&mut self, editor: &mut Editor, key: char) {
        match key {
            'd' | 'c' | 'y' | 'g' | 'r' => {
                self.pending = Some(key);
                return;
            }
            'i' => self.mode = VimMode::Insert,
            'a' => {
                let (row, col) = editor.cursor();
                editor.set_cursor(row, (col + 1).min(line_len(editor, row)));
                self.mode = VimMode::Insert;
            }
            'I' => {
                self.motion(editor, '^', None);
                self.mode = VimMode::Insert;
            }
            'A' => {
                editor.move_end();
                self.mode = VimMode::Insert;
            }
            'o' | 'O' => {
                editor.begin_change();
                if key == 'o' {
                    editor.move_end();
                } else {
                    editor.move_home();
                }
                editor.newline();
                if key == 'O' {
                    editor.move_up();
                }
                self.mode = VimMode::Insert;
            }
            'x' | 'X' | 's' => {
                let count = self.take_count();
                let (row, col) = editor.cursor();
                let (from, to) = if key == 'X' {
                    ((row, col.saturating_sub(count)), (row, col))
                } else {
                    ((row, col), (row, (col + count).min(line_len(editor, row))))
                };
                if from != to {
                    editor.begin_change();
                    self.store(editor.replace_range(from, to, ""), false);
                }
                if key == 's' {
                    self.mode = VimMode::Insert;
                }
            }
            'D' => self.operate(editor, 'd', '$'),
            'C' => self.operate(editor, 'c', '$'),
            'S' => self.operate(editor, 'c', 'c'),
            'p' | 'P' => self.put(editor, key == 'p'),
            'u' => {
                self.count = None;
                editor.undo();
            }
            'v' => {
                self.count = None;
                self.anchor = editor.cursor();
                self.mode = VimMode::Visual;
            }
            motion => self.motion(editor, motion, None),
        }
        if self.mode == VimMode::Normal {
            Self::settle(editor);
        }
    }

    fn visual(&mut self, editor: &mut Editor, key: char) {
        match key {
            'd' | 'x' | 'y' | 'c' => {
                self.count = None;
                let Some((from, to)) = self.selection(editor) else {
                    return;
                };
                if key == 'y' {
                    self.store(editor.slice(from, to), false);
                    editor.set_cursor(from.0, from.1);
                    self.mode = VimMode::Normal;
                } else {
                    editor.begin_change();
                    self.store(editor.replace_range(from, to, ""), false);
                    self.mode = if key == 'c' {
                        VimMode::Insert
                    } else {
                        VimMode::Normal
                    };
                }
                if self.mode == VimMode::Normal {
                    Self::settle(editor);
                }
            }
            'v' => self.mode = VimMode::Normal,
            'g' => self.pending = Some('g'),
            motion => self.motion(editor, motion, None),
        }
    }

    fn store(&mut self, text: String, linewise: bool) {
        if !text.is_empty() {
            self.register = text;
            self.linewise = linewise;
        }
    }

    /// `d`, `c` or `y` followed by `key`.
    fn operate(&mut self, editor: &mut Editor, operator: char, key: char) {
        let count = self.take_count();
        if key == operator {
            self.operate_lines(editor, operator, count);
            return;
        }
        let Some(mut target) = Self::target(editor, key, count) else {
            return;
        };
        let cursor = editor.cursor();
        // `e` includes the character it lands on; `cw` acts like `ce`.
        if key == 'e' || (operator == 'c' && key == 'w') {
            let end = if key == 'w' {
                Self::target(editor, 'e', count).unwrap_or(target)
            } else {
                target
            };
            target = (end.0, (end.1 + 1).min(line_len(editor, end.0)));
        }
        if matches!(key, 'j' | 'k' | 'G') {
            // Line motions act on whole lines.
            let rows = cursor.0.abs_diff(target.0) + 1;
            editor.set_cursor(cursor.0.min(target.0), 0);
            self.operate_lines(editor, operator, rows);
            return;
        }
        if operator == 'y' {
            self.store(editor.slice(cursor, target), false);
            editor.set_cursor(cursor.0.min(target.0), cursor.1.min(target.1));
            return;
        }
        editor.begin_change();
        self.store(editor.replace_range(cursor, target, ""), false);
        if operator == 'c' {
            self.mode = VimMode::Insert;
        } else {
            Self::settle(editor);
        }
    }

    /// `dd`, `cc`, `yy` on `count` lines from the cursor's.
    fn operate_lines(&mut self, editor: &mut Editor, operator: char, count: usize) {
        let first = editor.cursor().0;
        let total = editor.lines().len();
        let last = (first + count - 1).min(total - 1);
        let text = editor.lines()[first..=last].join("\n");
        if operator == 'y' {
            self.store(text + "\n", true);
            return;
        }
        editor.begin_change();
        if operator == 'c' {
            // The lines become one empty line to type into.
            editor.replace_range((first, 0), (last, line_len(editor, last)), "");
            self.store(text + "\n", true);
            self.mode = VimMode::Insert;
            return;
        }
        let (from, to) = if last + 1 < total {
            ((first, 0), (last + 1, 0))
        } else if first > 0 {
            (
                (first - 1, line_len(editor, first - 1)),
                (last, line_len(editor, last)),
            )
        } else {
            ((first, 0), (last, line_len(editor, last)))
        };
        editor.replace_range(from, to, "");
        self.store(text + "\n", true);
        let row = editor.cursor().0;
        let indent = chars(editor, row)
            .iter()
            .take_while(|c| c.is_whitespace())
            .count();
        editor.set_cursor(row, indent);
    }

    /// `p` (after) or `P` (before) the register.
    fn put(&mut self, editor: &mut Editor, after: bool) {
        let count = self.take_count();
        if self.register.is_empty() {
            return;
        }
        editor.begin_change();
        let (row, col) = editor.cursor();
        if self.linewise {
            let body = self.register.trim_end_matches('\n').to_owned();
            let block = vec![body; count].join("\n");
            if after {
                editor.set_cursor(row, line_len(editor, row));
                editor.insert_str(&format!("\n{block}"));
                editor.set_cursor(row + 1, 0);
            } else {
                editor.set_cursor(row, 0);
                editor.insert_str(&format!("{block}\n"));
                editor.set_cursor(row, 0);
            }
            return;
        }
        let text = self.register.repeat(count);
        let at = if after && line_len(editor, row) > 0 {
            (col + 1).min(line_len(editor, row))
        } else {
            col
        };
        editor.set_cursor(row, at);
        editor.insert_str(&text);
        // The cursor rests on the last character put.
        let (row, col) = editor.cursor();
        editor.set_cursor(row, col.saturating_sub(1));
    }

    /// `r<c>`: replaces `count` characters under the cursor by `c`.
    fn replace_chars(&mut self, editor: &mut Editor, c: char) {
        let count = self.take_count();
        let (row, col) = editor.cursor();
        if col + count > line_len(editor, row) {
            return;
        }
        editor.begin_change();
        editor.replace_range((row, col), (row, col + count), &c.to_string().repeat(count));
        editor.set_cursor(row, col + count - 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An editor holding `text` with the cursor at `(row, col)` and vim in
    /// normal mode.
    fn setup(text: &str, row: usize, col: usize) -> (Editor, Vim) {
        let mut editor = Editor::default();
        editor.insert_str(text);
        editor.set_cursor(row, col);
        let vim = Vim {
            mode: VimMode::Normal,
            ..Vim::default()
        };
        (editor, vim)
    }

    fn keys(vim: &mut Vim, editor: &mut Editor, keys: &str) {
        for c in keys.chars() {
            let chord = if c == '\u{1b}' {
                vim.escape(editor);
                continue;
            } else {
                KeyChord::plain(KeyCode::Char(c))
            };
            assert_eq!(vim.handle_key(editor, chord), VimOutcome::Handled, "{c}");
        }
    }

    #[test]
    fn insert_mode_passes_keys_through_and_esc_enters_normal_mode() {
        let mut editor = Editor::default();
        let mut vim = Vim::default();
        assert_eq!(vim.mode(), VimMode::Insert);
        assert_eq!(
            vim.handle_key(&mut editor, KeyChord::plain(KeyCode::Char('x'))),
            VimOutcome::PassThrough
        );
        editor.insert_str("abc");
        assert!(vim.escape(&mut editor));
        assert_eq!(vim.mode(), VimMode::Normal);
        assert_eq!(vim.label(), "-- NORMAL --");
        assert_eq!(editor.cursor(), (0, 2), "the cursor steps back");
        assert!(
            !vim.escape(&mut editor),
            "Esc in normal mode is the caller's"
        );
        // Modified keys are never vim's.
        assert_eq!(
            vim.handle_key(&mut editor, KeyChord::ctrl(KeyCode::Char('w'))),
            VimOutcome::PassThrough
        );
    }

    #[test]
    fn the_journal_sequence_works() {
        // T-CFG-01: `0 dw u v e x i A` were confirmed in Claude Code.
        let (mut editor, mut vim) = setup("alpha beta gamma", 0, 9);
        keys(&mut vim, &mut editor, "0");
        assert_eq!(editor.cursor(), (0, 0));
        keys(&mut vim, &mut editor, "dw");
        assert_eq!(editor.text(), "beta gamma");
        keys(&mut vim, &mut editor, "u");
        assert_eq!(editor.text(), "alpha beta gamma");
        keys(&mut vim, &mut editor, "ve");
        assert_eq!(vim.label(), "-- VISUAL --");
        assert_eq!(vim.selection(&editor), Some(((0, 0), (0, 5))));
        keys(&mut vim, &mut editor, "x");
        assert_eq!(editor.text(), " beta gamma");
        assert_eq!(vim.mode(), VimMode::Normal);
        keys(&mut vim, &mut editor, "i");
        assert_eq!(vim.mode(), VimMode::Insert);
        vim.escape(&mut editor);
        keys(&mut vim, &mut editor, "A");
        assert_eq!(editor.cursor(), (0, 11));
        assert_eq!(vim.mode(), VimMode::Insert);
    }

    #[test]
    fn motions_move_by_words_lines_and_counts() {
        let (mut editor, mut vim) = setup("one two, three\n  four five", 0, 0);
        keys(&mut vim, &mut editor, "w");
        assert_eq!(editor.cursor(), (0, 4));
        keys(&mut vim, &mut editor, "w");
        assert_eq!(editor.cursor(), (0, 7), "punctuation is its own word");
        keys(&mut vim, &mut editor, "2w");
        assert_eq!(editor.cursor(), (1, 2), "into the next line's first word");
        keys(&mut vim, &mut editor, "b");
        assert_eq!(editor.cursor(), (0, 9));
        keys(&mut vim, &mut editor, "e");
        assert_eq!(editor.cursor(), (0, 13));
        keys(&mut vim, &mut editor, "$");
        assert_eq!(editor.cursor(), (0, 13), "on the last character");
        keys(&mut vim, &mut editor, "j^");
        assert_eq!(editor.cursor(), (1, 2));
        keys(&mut vim, &mut editor, "gg");
        assert_eq!(editor.cursor(), (0, 0));
        keys(&mut vim, &mut editor, "G");
        assert_eq!(editor.cursor(), (1, 0));
        keys(&mut vim, &mut editor, "3l");
        assert_eq!(editor.cursor(), (1, 3));
        keys(&mut vim, &mut editor, "h");
        assert_eq!(editor.cursor(), (1, 2));
    }

    #[test]
    fn operators_delete_change_yank_and_put() {
        let (mut editor, mut vim) = setup("keep this line\nsecond\nthird", 0, 5);
        keys(&mut vim, &mut editor, "D");
        assert_eq!(editor.lines()[0], "keep ");
        keys(&mut vim, &mut editor, "j0yyp");
        assert_eq!(editor.text(), "keep \nsecond\nsecond\nthird");
        assert_eq!(editor.cursor(), (2, 0));
        keys(&mut vim, &mut editor, "dd");
        assert_eq!(editor.text(), "keep \nsecond\nthird");
        keys(&mut vim, &mut editor, "P");
        assert_eq!(editor.text(), "keep \nsecond\nsecond\nthird");
        keys(&mut vim, &mut editor, "Gdk");
        assert_eq!(editor.text(), "keep \nsecond");
        keys(&mut vim, &mut editor, "cw");
        // `c` entered insert mode: the letters are the caller's to type.
        assert_eq!(vim.mode(), VimMode::Insert);
        editor.insert_str("first");
        assert_eq!(editor.text(), "keep \nfirst");
        vim.escape(&mut editor);
        keys(&mut vim, &mut editor, "0x");
        assert_eq!(editor.text(), "keep \nirst");
        keys(&mut vim, &mut editor, "rF");
        assert_eq!(editor.text(), "keep \nFrst");
        keys(&mut vim, &mut editor, "ywP");
        assert_eq!(editor.text(), "keep \nFrstFrst");
        keys(&mut vim, &mut editor, "u");
        assert_eq!(editor.text(), "keep \nFrst");
    }

    #[test]
    fn open_lines_and_insert_positions() {
        let (mut editor, mut vim) = setup("  indented", 0, 5);
        keys(&mut vim, &mut editor, "I");
        assert_eq!(editor.cursor(), (0, 2));
        vim.escape(&mut editor);
        keys(&mut vim, &mut editor, "o");
        assert_eq!(editor.text(), "  indented\n");
        assert_eq!(editor.cursor(), (1, 0));
        vim.escape(&mut editor);
        keys(&mut vim, &mut editor, "O");
        assert_eq!(editor.text(), "  indented\n\n");
        assert_eq!(editor.cursor(), (1, 0));
        vim.escape(&mut editor);
        keys(&mut vim, &mut editor, "gga");
        assert_eq!(editor.cursor(), (0, 1));
    }

    #[test]
    fn unknown_keys_are_swallowed_and_pending_operators_cancel() {
        let (mut editor, mut vim) = setup("abc", 0, 0);
        keys(&mut vim, &mut editor, "qz");
        assert_eq!(editor.text(), "abc", "nothing is typed in normal mode");
        // `/` is not unknown: it is the composer's history search (Δ20).
        assert_eq!(
            vim.handle_key(&mut editor, KeyChord::plain(KeyCode::Char('/'))),
            VimOutcome::Search
        );
        assert_eq!(editor.text(), "abc");
        keys(&mut vim, &mut editor, "d");
        assert!(vim.escape(&mut editor), "Esc drops the pending `d`");
        keys(&mut vim, &mut editor, "l");
        assert_eq!(editor.text(), "abc");
        assert_eq!(editor.cursor(), (0, 1));
    }

    // `k` and `j` at the edges used to call the editor's history directly.
    // They are now handed to the composer, whose Up and Down take queued
    // inputs back before they browse the history (composer-keys spec
    // difference 20); the end-to-end case is
    // `vim_k_and_j_at_the_edges_are_up_and_down` in the dispatcher tests.
    #[test]
    fn j_and_k_at_the_edges_are_the_composers_up_and_down() {
        let mut editor = Editor::default();
        editor.insert_str("older");
        editor.take();
        editor.insert_str("one\ntwo");
        editor.set_cursor(0, 0);
        let mut vim = Vim {
            mode: VimMode::Normal,
            ..Vim::default()
        };
        let press = |vim: &mut Vim, editor: &mut Editor, c: char| {
            vim.handle_key(editor, KeyChord::plain(KeyCode::Char(c)))
        };
        assert_eq!(
            press(&mut vim, &mut editor, 'k'),
            VimOutcome::Vertical(true)
        );
        assert_eq!(editor.text(), "one\ntwo", "vim itself recalls nothing");
        assert_eq!(press(&mut vim, &mut editor, 'j'), VimOutcome::Handled);
        assert_eq!(editor.cursor(), (1, 0), "inside the text j moves");
        assert_eq!(press(&mut vim, &mut editor, '3'), VimOutcome::Handled);
        assert_eq!(
            press(&mut vim, &mut editor, 'j'),
            VimOutcome::Vertical(false)
        );
        assert_eq!(press(&mut vim, &mut editor, 'k'), VimOutcome::Handled);
        assert_eq!(editor.cursor(), (0, 0), "the count did not linger");
    }
}
