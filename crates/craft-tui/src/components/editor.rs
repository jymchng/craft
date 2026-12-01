//! The multiline composer: a small, dependency-free text editor model.
//!
//! It is pure state (no terminal access): keys are applied through methods and
//! the UI reads [`Editor::lines`] and [`Editor::cursor`]. Pasted text goes
//! through [`Editor::insert_str`], which normalises line endings and strips
//! control characters, so a bracketed paste can never inject key commands.
//!
//! Bounds: the text is capped at [`MAX_INPUT_BYTES`] and the history at
//! [`HISTORY_CAPACITY`] entries.

use crate::commands::keybindings::KeyChord;
use crate::state::ring::RingBuffer;
use crossterm::event::{KeyCode, KeyModifiers};

/// Hard cap on the composer content (bytes). Larger pastes are truncated.
pub const MAX_INPUT_BYTES: usize = 256 * 1024;
/// Submitted inputs remembered for history navigation.
pub const HISTORY_CAPACITY: usize = 200;
/// Undo steps kept.
pub const UNDO_CAPACITY: usize = 64;
/// Above this size no undo snapshots are taken (each one copies the text).
pub const UNDO_MAX_BYTES: usize = 64 * 1024;

/// The editing keys handled by [`Editor::handle_key`], for the help screen.
/// Commands (submit, new line, completion, ...) are bound in the keybinding
/// registry; these are the text-editing primitives of the composer.
pub const EDITING_KEYS: &[(&str, &str)] = &[
    ("Left / Right, Ctrl+B / Ctrl+F", "move by character"),
    ("Ctrl+Left / Ctrl+Right, Alt+B / Alt+F", "move by word"),
    ("Home / End, Ctrl+A / Ctrl+E", "start / end of the line"),
    (
        "Up / Down",
        "move by line; history at the first / last line",
    ),
    (
        "Backspace, Ctrl+H / Delete, Ctrl+D",
        "delete backward / forward",
    ),
    (
        "Ctrl+W, Alt+Backspace / Alt+D",
        "delete the word before / after the cursor",
    ),
    ("Ctrl+K / Ctrl+U", "delete to the end / start of the line"),
    (
        "Ctrl+Y",
        "paste what was last deleted with Ctrl+K, Ctrl+U, Ctrl+W or Alt+D",
    ),
    ("Ctrl+Z, Ctrl+_", "undo"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    lines: Vec<String>,
    row: usize,
    col: usize,
}

/// Multiline text buffer with a cursor and submission history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Editor {
    lines: Vec<String>,
    row: usize,
    /// Cursor column in characters (not bytes) within `lines[row]`.
    col: usize,
    history: RingBuffer<String>,
    /// Index into `history` while browsing; `None` when editing fresh text.
    history_pos: Option<usize>,
    /// The draft that was being typed when history browsing started.
    stash: Option<String>,
    /// What the last kill command removed (Ctrl+Y inserts it).
    kill: String,
    undo: Vec<Snapshot>,
    /// The previous edit was a typed character: consecutive ones share one
    /// undo step.
    typing: bool,
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            lines: vec![String::new()],
            row: 0,
            col: 0,
            history: RingBuffer::new(HISTORY_CAPACITY),
            history_pos: None,
            stash: None,
            kill: String::new(),
            undo: Vec::new(),
            typing: false,
        }
    }
}

fn byte_index(line: &str, col: usize) -> usize {
    line.char_indices().nth(col).map_or(line.len(), |(i, _)| i)
}

impl Editor {
    /// The lines of the buffer (always at least one).
    #[must_use]
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// Cursor position as `(row, column in characters)`.
    #[must_use]
    pub fn cursor(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    /// The whole text, lines joined with `\n`.
    #[must_use]
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    /// True when the buffer holds no character at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lines.len() == 1 && self.lines[0].is_empty()
    }

    /// Size of the text in bytes.
    #[must_use]
    pub fn len_bytes(&self) -> usize {
        self.lines.iter().map(String::len).sum::<usize>() + self.lines.len().saturating_sub(1)
    }

    /// Puts the cursor at `(row, column)`, clamped to the text.
    pub fn set_cursor(&mut self, row: usize, col: usize) {
        self.row = row.min(self.lines.len() - 1);
        self.col = col.min(self.line_chars(self.row));
    }

    /// Remembered inputs, oldest first.
    pub fn history(&self) -> impl DoubleEndedIterator<Item = &String> {
        self.history.iter()
    }

    /// The word-like token that ends at the cursor: the text between the
    /// previous whitespace and the cursor, with its start column.
    #[must_use]
    pub fn token_before_cursor(&self) -> (usize, String) {
        let chars: Vec<char> = self.lines[self.row].chars().collect();
        let end = self.col.min(chars.len());
        let mut start = end;
        while start > 0 && !chars[start - 1].is_whitespace() {
            start -= 1;
        }
        (start, chars[start..end].iter().collect())
    }

    /// Replaces the characters `from..cursor` of the current line by `text`.
    pub fn replace_before_cursor(&mut self, from: usize, text: &str) {
        self.checkpoint();
        let from = from.min(self.col);
        let start = byte_index(&self.lines[self.row], from);
        let end = byte_index(&self.lines[self.row], self.col);
        self.lines[self.row].replace_range(start..end, "");
        self.col = from;
        self.insert_str(text);
    }

    /// Records the current content as an undo step.
    fn checkpoint(&mut self) {
        self.typing = false;
        if self.len_bytes() > UNDO_MAX_BYTES {
            self.undo.clear();
            return;
        }
        let snapshot = Snapshot {
            lines: self.lines.clone(),
            row: self.row,
            col: self.col,
        };
        if self.undo.last() != Some(&snapshot) {
            if self.undo.len() >= UNDO_CAPACITY {
                self.undo.remove(0);
            }
            self.undo.push(snapshot);
        }
    }

    /// Reverts the last edit. Returns false when there is nothing to undo.
    pub fn undo(&mut self) -> bool {
        self.typing = false;
        let Some(snapshot) = self.undo.pop() else {
            return false;
        };
        self.lines = snapshot.lines;
        self.row = snapshot.row;
        self.col = snapshot.col;
        true
    }

    /// Replaces the content and puts the cursor at the end.
    pub fn set_text(&mut self, text: &str) {
        self.lines = vec![String::new()];
        self.row = 0;
        self.col = 0;
        self.insert_str(text);
    }

    /// Empties the buffer (history is kept).
    pub fn clear(&mut self) {
        self.lines = vec![String::new()];
        self.row = 0;
        self.col = 0;
        self.history_pos = None;
        self.stash = None;
        self.undo.clear();
        self.typing = false;
    }

    fn line_chars(&self, row: usize) -> usize {
        self.lines.get(row).map_or(0, |l| l.chars().count())
    }

    /// Inserts one character at the cursor. Control characters are ignored.
    /// Returns false when the size cap rejected it.
    pub fn insert_char(&mut self, ch: char) -> bool {
        if ch == '\n' {
            return self.newline();
        }
        if ch.is_control() || self.len_bytes() + ch.len_utf8() > MAX_INPUT_BYTES {
            return false;
        }
        let at = byte_index(&self.lines[self.row], self.col);
        self.lines[self.row].insert(at, ch);
        self.col += 1;
        true
    }

    /// Inserts text (typed or pasted). `\r\n` and `\r` become `\n`, tabs become
    /// four spaces and other control characters are dropped. Returns false when
    /// the size cap truncated the insertion.
    ///
    /// The text is spliced in one operation, so a large paste costs time
    /// proportional to its size (not quadratic).
    pub fn insert_str(&mut self, text: &str) -> bool {
        // Normalise first.
        let mut clean = String::with_capacity(text.len());
        let mut previous_cr = false;
        for ch in text.chars() {
            match ch {
                '\r' => clean.push('\n'),
                '\n' if previous_cr => {}
                '\n' => clean.push('\n'),
                '\t' => clean.push_str("    "),
                c if c.is_control() => {}
                c => clean.push(c),
            }
            previous_cr = ch == '\r';
        }
        // Then apply the size cap on a character boundary.
        let room = MAX_INPUT_BYTES.saturating_sub(self.len_bytes());
        let complete = clean.len() <= room;
        if !complete {
            let mut cut = room;
            while cut > 0 && !clean.is_char_boundary(cut) {
                cut -= 1;
            }
            clean.truncate(cut);
        }
        if clean.is_empty() {
            return complete;
        }
        // Splice: the first piece joins the current line, the last piece
        // takes the rest of the current line, the pieces between are new
        // lines.
        let at = byte_index(&self.lines[self.row], self.col);
        let tail = self.lines[self.row].split_off(at);
        let mut pieces = clean.split('\n');
        let first = pieces.next().unwrap_or_default();
        self.lines[self.row].push_str(first);
        let mut added: Vec<String> = pieces.map(str::to_owned).collect();
        match added.last_mut() {
            None => {
                self.col += first.chars().count();
                self.lines[self.row].push_str(&tail);
            }
            Some(last) => {
                self.col = last.chars().count();
                last.push_str(&tail);
                let count = added.len();
                let insert_at = self.row + 1;
                self.lines.splice(insert_at..insert_at, added);
                self.row += count;
            }
        }
        complete
    }

    /// Splits the current line at the cursor.
    pub fn newline(&mut self) -> bool {
        if self.len_bytes() + 1 > MAX_INPUT_BYTES {
            return false;
        }
        let at = byte_index(&self.lines[self.row], self.col);
        let rest = self.lines[self.row].split_off(at);
        self.lines.insert(self.row + 1, rest);
        self.row += 1;
        self.col = 0;
        true
    }

    /// Deletes the character before the cursor (joining lines at column 0).
    pub fn backspace(&mut self) {
        if self.col > 0 {
            let at = byte_index(&self.lines[self.row], self.col - 1);
            self.lines[self.row].remove(at);
            self.col -= 1;
        } else if self.row > 0 {
            let line = self.lines.remove(self.row);
            self.row -= 1;
            self.col = self.line_chars(self.row);
            self.lines[self.row].push_str(&line);
        }
    }

    /// Deletes the character under the cursor (joining lines at the end).
    pub fn delete(&mut self) {
        if self.col < self.line_chars(self.row) {
            let at = byte_index(&self.lines[self.row], self.col);
            self.lines[self.row].remove(at);
        } else if self.row + 1 < self.lines.len() {
            let next = self.lines.remove(self.row + 1);
            self.lines[self.row].push_str(&next);
        }
    }

    /// Deletes the word before the cursor (within the line).
    pub fn delete_word_back(&mut self) {
        if self.col == 0 {
            self.backspace();
            return;
        }
        let chars: Vec<char> = self.lines[self.row].chars().collect();
        let mut start = self.col;
        while start > 0 && chars[start - 1].is_whitespace() {
            start -= 1;
        }
        while start > 0 && !chars[start - 1].is_whitespace() {
            start -= 1;
        }
        let from = byte_index(&self.lines[self.row], start);
        let to = byte_index(&self.lines[self.row], self.col);
        self.kill = self.lines[self.row][from..to].to_owned();
        self.lines[self.row].replace_range(from..to, "");
        self.col = start;
    }

    /// Deletes from the cursor to the end of the line (the newline itself
    /// when the cursor is already there). The removed text can be pasted
    /// back with [`Self::yank`].
    pub fn kill_to_end(&mut self) {
        let at = byte_index(&self.lines[self.row], self.col);
        if at == self.lines[self.row].len() {
            if self.row + 1 < self.lines.len() {
                self.delete();
            }
            return;
        }
        self.kill = self.lines[self.row].split_off(at);
    }

    /// Deletes from the start of the line to the cursor.
    pub fn kill_to_start(&mut self) {
        let at = byte_index(&self.lines[self.row], self.col);
        if at == 0 {
            return;
        }
        let rest = self.lines[self.row].split_off(at);
        self.kill = std::mem::replace(&mut self.lines[self.row], rest);
        self.col = 0;
    }

    /// Deletes the word after the cursor (within the line).
    pub fn delete_word_forward(&mut self) {
        let chars: Vec<char> = self.lines[self.row].chars().collect();
        if self.col >= chars.len() {
            self.delete();
            return;
        }
        let mut end = self.col;
        while end < chars.len() && chars[end].is_whitespace() {
            end += 1;
        }
        while end < chars.len() && !chars[end].is_whitespace() {
            end += 1;
        }
        let from = byte_index(&self.lines[self.row], self.col);
        let to = byte_index(&self.lines[self.row], end);
        self.kill = self.lines[self.row][from..to].to_owned();
        self.lines[self.row].replace_range(from..to, "");
    }

    /// Inserts what the last kill command removed.
    pub fn yank(&mut self) {
        let text = self.kill.clone();
        self.insert_str(&text);
    }

    /// Moves the cursor one character left (wrapping to the previous line).
    pub fn move_left(&mut self) {
        if self.col > 0 {
            self.col -= 1;
        } else if self.row > 0 {
            self.row -= 1;
            self.col = self.line_chars(self.row);
        }
    }

    /// Moves the cursor one character right (wrapping to the next line).
    pub fn move_right(&mut self) {
        if self.col < self.line_chars(self.row) {
            self.col += 1;
        } else if self.row + 1 < self.lines.len() {
            self.row += 1;
            self.col = 0;
        }
    }

    /// Moves one line up. Returns false when already on the first line.
    pub fn move_up(&mut self) -> bool {
        if self.row == 0 {
            return false;
        }
        self.row -= 1;
        self.col = self.col.min(self.line_chars(self.row));
        true
    }

    /// Moves one line down. Returns false when already on the last line.
    pub fn move_down(&mut self) -> bool {
        if self.row + 1 >= self.lines.len() {
            return false;
        }
        self.row += 1;
        self.col = self.col.min(self.line_chars(self.row));
        true
    }

    /// Moves to the start of the previous word.
    pub fn move_word_left(&mut self) {
        if self.col == 0 {
            self.move_left();
            return;
        }
        let chars: Vec<char> = self.lines[self.row].chars().collect();
        let mut col = self.col;
        while col > 0 && chars[col - 1].is_whitespace() {
            col -= 1;
        }
        while col > 0 && !chars[col - 1].is_whitespace() {
            col -= 1;
        }
        self.col = col;
    }

    /// Moves past the end of the next word.
    pub fn move_word_right(&mut self) {
        let chars: Vec<char> = self.lines[self.row].chars().collect();
        if self.col >= chars.len() {
            self.move_right();
            return;
        }
        let mut col = self.col;
        while col < chars.len() && chars[col].is_whitespace() {
            col += 1;
        }
        while col < chars.len() && !chars[col].is_whitespace() {
            col += 1;
        }
        self.col = col;
    }

    /// Applies a key that no command claimed. This is the composer's keyboard
    /// contract (listed in [`EDITING_KEYS`]): printable characters insert,
    /// the readline/emacs keys move and delete, Ctrl+Y pastes the last kill
    /// and Ctrl+Z undoes. Up on the first line and Down on the last line
    /// browse the history. Returns false when the key means nothing here.
    pub fn handle_key(&mut self, chord: KeyChord) -> bool {
        let ctrl = chord.modifiers == KeyModifiers::CONTROL;
        let alt = chord.modifiers == KeyModifiers::ALT;
        let plain = chord.modifiers.is_empty();
        // Edits that change the text take an undo snapshot first; typing a
        // run of characters is one step.
        let typed = matches!(chord.code, KeyCode::Char(_)) && plain;
        let edits = typed
            || matches!(chord.code, KeyCode::Backspace | KeyCode::Delete)
            || (ctrl && matches!(chord.code, KeyCode::Char('w' | 'k' | 'u' | 'y' | 'h' | 'd')))
            || (alt && matches!(chord.code, KeyCode::Char('d')));
        if edits && !(typed && self.typing) {
            self.checkpoint();
        }
        self.typing = typed;
        match chord.code {
            KeyCode::Char(c) if plain => {
                self.insert_char(c);
            }
            KeyCode::Char('w') if ctrl => self.delete_word_back(),
            KeyCode::Char('k') if ctrl => self.kill_to_end(),
            KeyCode::Char('u') if ctrl => self.kill_to_start(),
            KeyCode::Char('y') if ctrl => self.yank(),
            KeyCode::Char('a') if ctrl => self.move_home(),
            KeyCode::Char('e') if ctrl => self.move_end(),
            KeyCode::Char('b') if ctrl => self.move_left(),
            KeyCode::Char('f') if ctrl => self.move_right(),
            KeyCode::Char('h') if ctrl => self.backspace(),
            KeyCode::Char('d') if ctrl => self.delete(),
            KeyCode::Char('z' | '_' | '7') if ctrl => {
                self.undo();
            }
            KeyCode::Left if ctrl => self.move_word_left(),
            KeyCode::Right if ctrl => self.move_word_right(),
            KeyCode::Char('b') if alt => self.move_word_left(),
            KeyCode::Char('f') if alt => self.move_word_right(),
            KeyCode::Char('d') if alt => self.delete_word_forward(),
            KeyCode::Backspace if alt || ctrl => self.delete_word_back(),
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete(),
            KeyCode::Left if plain => self.move_left(),
            KeyCode::Right if plain => self.move_right(),
            KeyCode::Up if plain => {
                if !self.move_up() {
                    self.history_prev();
                }
            }
            KeyCode::Down if plain => {
                if !self.move_down() {
                    self.history_next();
                }
            }
            KeyCode::Home => self.move_home(),
            KeyCode::End => self.move_end(),
            _ => return false,
        }
        true
    }

    /// Moves to the start of the line.
    pub fn move_home(&mut self) {
        self.col = 0;
    }

    /// Moves to the end of the line.
    pub fn move_end(&mut self) {
        self.col = self.line_chars(self.row);
    }

    /// Takes the text out of the editor (leaving it empty) and records it in
    /// the history. Returns `None` when the text is blank.
    pub fn take(&mut self) -> Option<String> {
        let text = self.text();
        if text.trim().is_empty() {
            return None;
        }
        self.remember(&text);
        self.clear();
        Some(text)
    }

    /// Adds an entry to the history (consecutive duplicates are skipped).
    pub fn remember(&mut self, text: &str) {
        if self.history.back().is_none_or(|last| last != text) {
            self.history.push(text.to_owned());
        }
    }

    /// Number of remembered inputs.
    #[must_use]
    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    /// Replaces the content with the previous history entry. Returns false at
    /// the oldest entry or when the history is empty.
    pub fn history_prev(&mut self) -> bool {
        let next = match self.history_pos {
            None if self.history.is_empty() => return false,
            None => self.history.len() - 1,
            Some(0) => return false,
            Some(pos) => pos - 1,
        };
        if self.history_pos.is_none() {
            self.stash = Some(self.text());
        }
        self.show_history(next);
        true
    }

    /// Moves towards newer history; past the newest entry the stashed draft is
    /// restored. Returns false when not browsing.
    pub fn history_next(&mut self) -> bool {
        let Some(pos) = self.history_pos else {
            return false;
        };
        if pos + 1 < self.history.len() {
            self.show_history(pos + 1);
        } else {
            let draft = self.stash.take().unwrap_or_default();
            self.set_text(&draft);
            self.history_pos = None;
        }
        true
    }

    fn show_history(&mut self, pos: usize) {
        let text = self.history.get(pos).cloned().unwrap_or_default();
        self.set_text(&text);
        self.history_pos = Some(pos);
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn typing_and_multiline_editing() {
        let mut editor = Editor::default();
        assert!(editor.is_empty());
        editor.insert_str("héllo");
        editor.newline();
        editor.insert_str("world");
        assert_eq!(editor.text(), "héllo\nworld");
        assert_eq!(editor.cursor(), (1, 5));
        editor.move_up();
        editor.move_home();
        editor.delete();
        assert_eq!(editor.text(), "éllo\nworld");
        editor.move_end();
        editor.delete();
        assert_eq!(editor.text(), "élloworld");
        editor.backspace();
        assert_eq!(editor.text(), "éllworld");
    }

    #[test]
    fn backspace_joins_lines() {
        let mut editor = Editor::default();
        editor.insert_str("ab\ncd");
        editor.move_home();
        editor.backspace();
        assert_eq!(editor.text(), "abcd");
        assert_eq!(editor.cursor(), (0, 2));
    }

    #[test]
    fn paste_normalises_newlines_and_strips_controls() {
        let mut editor = Editor::default();
        assert!(editor.insert_str("a\r\nb\rc\td\u{1b}[31m\u{7}"));
        assert_eq!(editor.text(), "a\nb\nc    d[31m");
    }

    #[test]
    fn paste_is_capped() {
        let mut editor = Editor::default();
        let big = "x".repeat(MAX_INPUT_BYTES + 10);
        assert!(!editor.insert_str(&big));
        assert_eq!(editor.len_bytes(), MAX_INPUT_BYTES);
    }

    #[test]
    fn word_and_line_kill() {
        let mut editor = Editor::default();
        editor.insert_str("cargo test --all");
        editor.delete_word_back();
        assert_eq!(editor.text(), "cargo test ");
        editor.delete_word_back();
        assert_eq!(editor.text(), "cargo ");
        editor.move_home();
        editor.kill_to_end();
        assert!(editor.is_empty());
    }

    #[test]
    fn emacs_keys_kill_yank_and_undo() {
        use crossterm::event::KeyCode::Char;
        let ctrl = |c| KeyChord::ctrl(Char(c));
        let mut editor = Editor::default();
        for c in "alpha beta gamma".chars() {
            editor.handle_key(KeyChord::plain(Char(c)));
        }
        editor.handle_key(ctrl('a'));
        assert_eq!(editor.cursor(), (0, 0));
        editor.handle_key(KeyChord::alt(Char('f')));
        assert_eq!(editor.cursor(), (0, 5));
        editor.handle_key(KeyChord::alt(Char('d')));
        assert_eq!(editor.text(), "alpha gamma");
        editor.handle_key(ctrl('e'));
        editor.handle_key(ctrl('y'));
        assert_eq!(editor.text(), "alpha gamma beta");
        editor.handle_key(ctrl('u'));
        assert_eq!(editor.text(), "", "Ctrl+U deletes to the start of the line");
        editor.handle_key(ctrl('y'));
        assert_eq!(editor.text(), "alpha gamma beta");
        editor.handle_key(ctrl('b'));
        editor.handle_key(ctrl('d'));
        assert_eq!(editor.text(), "alpha gamma bet");
        editor.handle_key(ctrl('h'));
        assert_eq!(editor.text(), "alpha gamma be");
        // Undo walks back through the edits; a typed run is one step.
        assert!(editor.undo());
        assert_eq!(editor.text(), "alpha gamma bet");
        editor.handle_key(ctrl('z'));
        assert_eq!(editor.text(), "alpha gamma beta");
        while editor.undo() {}
        assert_eq!(editor.text(), "", "the typed run was a single step");
    }

    #[test]
    fn ctrl_u_and_ctrl_k_work_per_line() {
        let mut editor = Editor::default();
        editor.insert_str("one\ntwo three");
        editor.set_cursor(1, 4);
        editor.kill_to_start();
        assert_eq!(editor.text(), "one\nthree");
        editor.set_cursor(0, 3);
        editor.kill_to_end();
        assert_eq!(
            editor.text(),
            "onethree",
            "at the end of a line Ctrl+K joins"
        );
    }

    #[test]
    fn tokens_before_the_cursor_can_be_replaced() {
        let mut editor = Editor::default();
        editor.insert_str("look at @src/ma");
        assert_eq!(editor.token_before_cursor(), (8, "@src/ma".to_owned()));
        editor.replace_before_cursor(8, "@src/main.rs ");
        assert_eq!(editor.text(), "look at @src/main.rs ");
        assert_eq!(editor.history().count(), 0);
    }

    #[test]
    fn history_round_trip_restores_draft() {
        let mut editor = Editor::default();
        editor.insert_str("first");
        assert_eq!(editor.take().as_deref(), Some("first"));
        editor.insert_str("second");
        assert_eq!(editor.take().as_deref(), Some("second"));
        editor.insert_str("draft");
        assert!(editor.history_prev());
        assert_eq!(editor.text(), "second");
        assert!(editor.history_prev());
        assert_eq!(editor.text(), "first");
        assert!(!editor.history_prev());
        assert!(editor.history_next());
        assert!(editor.history_next());
        assert_eq!(editor.text(), "draft");
        assert!(!editor.history_next());
    }

    #[test]
    fn blank_input_is_not_taken() {
        let mut editor = Editor::default();
        editor.insert_str("  \n ");
        assert_eq!(editor.take(), None);
        assert_eq!(editor.history_len(), 0);
    }

    #[derive(Debug, Clone)]
    enum Op {
        Char(char),
        Paste(String),
        Newline,
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        Home,
        End,
        WordBack,
        Kill,
        Take,
        Prev,
        Next,
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            any::<char>().prop_map(Op::Char),
            ".{0,12}".prop_map(Op::Paste),
            Just(Op::Newline),
            Just(Op::Backspace),
            Just(Op::Delete),
            Just(Op::Left),
            Just(Op::Right),
            Just(Op::Up),
            Just(Op::Down),
            Just(Op::Home),
            Just(Op::End),
            Just(Op::WordBack),
            Just(Op::Kill),
            Just(Op::Take),
            Just(Op::Prev),
            Just(Op::Next),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn cursor_stays_inside_the_text(ops in proptest::collection::vec(op(), 0..120)) {
            let mut editor = Editor::default();
            for op in ops {
                match op {
                    Op::Char(c) => { editor.insert_char(c); }
                    Op::Paste(s) => { editor.insert_str(&s); }
                    Op::Newline => { editor.newline(); }
                    Op::Backspace => editor.backspace(),
                    Op::Delete => editor.delete(),
                    Op::Left => editor.move_left(),
                    Op::Right => editor.move_right(),
                    Op::Up => { editor.move_up(); }
                    Op::Down => { editor.move_down(); }
                    Op::Home => editor.move_home(),
                    Op::End => editor.move_end(),
                    Op::WordBack => editor.delete_word_back(),
                    Op::Kill => editor.kill_to_end(),
                    Op::Take => { editor.take(); }
                    Op::Prev => { editor.history_prev(); }
                    Op::Next => { editor.history_next(); }
                }
                let (row, col) = editor.cursor();
                prop_assert!(row < editor.lines().len());
                prop_assert!(col <= editor.lines()[row].chars().count());
                prop_assert!(editor.lines().iter().all(|l| !l.contains('\n')));
            }
        }
    }
}
