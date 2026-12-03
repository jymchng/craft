//! The multiline composer: a small, dependency-free text editor model.
//!
//! It is pure state (no terminal access): keys are applied through methods and
//! the UI reads [`Editor::lines`] and [`Editor::cursor`]. Pasted text goes
//! through [`Editor::insert_str`], which normalises line endings and strips
//! control characters, so a bracketed paste can never inject key commands.
//!
//! Bounds: the text is capped at [`MAX_INPUT_BYTES`] and the history at
//! [`HISTORY_CAPACITY`] entries.
//!
//! Up and Down move by *visual row*: the rows the text takes once it is
//! wrapped at [`Editor::wrap_width`] (the width of the field that shows it),
//! keeping the column they started from. History is reached only from the
//! first or the last visual row (Claude Code's rule; see
//! `docs/research/tui/claude-code-composer-keys.md`).

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use crate::commands::keybindings::KeyChord;
use crate::components::rich;
use crate::state::ring::RingBuffer;
use crossterm::event::{KeyCode, KeyModifiers};
use unicode_segmentation::UnicodeSegmentation;

/// Hard cap on the composer content (bytes). Larger pastes are truncated.
pub const MAX_INPUT_BYTES: usize = 256 * 1024;
/// Submitted inputs remembered for history navigation and search.
pub const HISTORY_CAPACITY: usize = 500;
/// Cleared drafts (Ctrl+C, Esc Esc) Up can bring back; older ones are out
/// of reach (Claude Code keeps ten for the session).
pub const CLEARED_DRAFTS: usize = 10;
/// Killed texts remembered for yank and yank-pop (Alt+Y).
pub const KILL_RING_CAPACITY: usize = 16;
/// Remembered inputs waiting to be handed to the host's history store.
pub const MAX_UNSAVED: usize = 64;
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
        "move by displayed row, keeping the column; history at the first / last row",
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
    (
        "Alt+Y",
        "right after Ctrl+Y: replace it with an earlier deletion",
    ),
    ("Ctrl+Z, Ctrl+_", "undo"),
];

/// One remembered input and where it was sent from. The tags decide which
/// entries history navigation and search look at ([`HistoryScope`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HistoryEntry {
    /// The input as it was submitted.
    pub text: String,
    /// The workspace (or, without one, the project) of the session.
    pub workspace: Option<String>,
    /// The session it was sent to.
    pub session: Option<String>,
}

/// Where the composer is right now: the tags given to new history entries
/// and the reference for [`HistoryScope`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HistoryContext {
    /// Workspace (or project) of the open session.
    pub workspace: Option<String>,
    /// The open session.
    pub session: Option<String>,
}

/// Which remembered inputs are browsed or searched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HistoryScope {
    /// Inputs sent to the open session.
    Session,
    /// Inputs sent in the open session's workspace (Up/Down use this).
    #[default]
    Workspace,
    /// Every remembered input.
    All,
}

impl HistoryScope {
    /// The scope after this one (Ctrl+S in history search).
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Workspace => Self::Session,
            Self::Session => Self::All,
            Self::All => Self::Workspace,
        }
    }

    /// Label for the search prompt.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Session => "this session",
            Self::Workspace => "this workspace",
            Self::All => "all sessions",
        }
    }

    /// Whether `entry` belongs to this scope seen from `context`. Without a
    /// workspace (or session) in the context the scope widens to every
    /// entry, so history never goes silent.
    #[must_use]
    pub fn admits(self, entry: &HistoryEntry, context: &HistoryContext) -> bool {
        match self {
            Self::All => true,
            Self::Workspace => context.workspace.is_none() || entry.workspace == context.workspace,
            Self::Session => context.session.is_none() || entry.session == context.session,
        }
    }
}

/// The text inserted by the last yank, so that Alt+Y can replace it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Yanked {
    /// Kill-ring position counted from the newest entry.
    depth: usize,
    from: (usize, usize),
    to: (usize, usize),
}

/// One visual row of a wrapped logical line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowSpan {
    /// First character of the row (index within the line).
    pub start: usize,
    /// One past its last character.
    pub end: usize,
    /// Display cells the row takes.
    pub cells: usize,
    /// The same range in bytes, for slicing the line.
    pub bytes: Range<usize>,
}

/// Splits `line` into the rows it takes in a field of `width` cells. A width
/// of 0 means "no wrapping": the line is one row. There is always at least
/// one row; a grapheme wider than the field gets a row of its own.
#[must_use]
pub fn wrap_line(line: &str, width: usize) -> Vec<RowSpan> {
    let mut rows = Vec::new();
    let mut row = RowSpan {
        start: 0,
        end: 0,
        cells: 0,
        bytes: 0..0,
    };
    for grapheme in line.graphemes(true) {
        let cells = rich::width(grapheme);
        if width > 0 && row.cells + cells > width && row.cells > 0 {
            let next = RowSpan {
                start: row.end,
                end: row.end,
                cells: 0,
                bytes: row.bytes.end..row.bytes.end,
            };
            rows.push(std::mem::replace(&mut row, next));
        }
        row.end += grapheme.chars().count();
        row.bytes.end += grapheme.len();
        row.cells += cells;
    }
    rows.push(row);
    rows
}

/// [`wrap_line`] for a line that holds the cursor at character `cursor`:
/// at the end of a line whose last row is full the cursor gets an empty row
/// of its own, so that it is never drawn outside the field.
#[must_use]
pub fn wrap_line_with_cursor(line: &str, width: usize, cursor: Option<usize>) -> Vec<RowSpan> {
    let mut rows = wrap_line(line, width);
    if let (Some(last), Some(col)) = (rows.last(), cursor)
        && width > 0
        && col >= last.end
        && last.cells >= width
    {
        let (end, bytes) = (last.end, last.bytes.end);
        rows.push(RowSpan {
            start: end,
            end,
            cells: 0,
            bytes: bytes..bytes,
        });
    }
    rows
}

/// The visual row of `rows` that holds character `col`, and the cell of that
/// character within the row.
#[must_use]
pub fn locate(line: &str, rows: &[RowSpan], col: usize) -> (usize, usize) {
    let index = rows
        .iter()
        .position(|row| col < row.end)
        .unwrap_or(rows.len().saturating_sub(1));
    let Some(row) = rows.get(index) else {
        return (0, 0);
    };
    let mut cell = 0;
    let mut at = row.start;
    for grapheme in line[row.bytes.clone()].graphemes(true) {
        if at >= col {
            break;
        }
        cell += rich::width(grapheme);
        at += grapheme.chars().count();
    }
    (index, cell)
}

/// The character of `row` that sits at display cell `goal` (the last one
/// that starts at or before it).
fn column_at(line: &str, row: &RowSpan, goal: usize) -> usize {
    let mut cell = 0;
    let mut at = row.start;
    for grapheme in line[row.bytes.clone()].graphemes(true) {
        let cells = rich::width(grapheme);
        if cell + cells > goal {
            break;
        }
        cell += cells;
        at += grapheme.chars().count();
    }
    at
}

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
    history: RingBuffer<HistoryEntry>,
    /// Tags for new entries and the reference for the browsing scope.
    context: HistoryContext,
    /// Index into `history` while browsing; `None` when editing fresh text.
    history_pos: Option<usize>,
    /// The draft that was being typed when history browsing started.
    stash: Option<String>,
    /// Edits made to recalled entries, by history index: an edit stays with
    /// its entry while Up/Down move on, until the input is sent or cleared.
    edits: BTreeMap<usize, String>,
    /// History indexes of cleared drafts: kept for this run only (never
    /// handed to the host's store), and only the newest
    /// [`CLEARED_DRAFTS`] are reachable.
    cleared: BTreeSet<usize>,
    /// Width of the field that shows the text, in cells (0: no wrapping).
    wrap: usize,
    /// The display cell vertical moves aim for, with the cursor position
    /// the last vertical move ended on. Any other cursor change voids it.
    goal: Option<((usize, usize), usize)>,
    /// What kill commands removed, newest last (Ctrl+Y inserts the newest).
    kills: RingBuffer<String>,
    /// The range the last yank inserted, while Alt+Y may still replace it.
    yanked: Option<Yanked>,
    /// Entries remembered since the host's store last took them.
    unsaved: Vec<HistoryEntry>,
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
            context: HistoryContext::default(),
            history_pos: None,
            stash: None,
            edits: BTreeMap::new(),
            cleared: BTreeSet::new(),
            wrap: 0,
            goal: None,
            kills: RingBuffer::new(KILL_RING_CAPACITY),
            yanked: None,
            unsaved: Vec::new(),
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
        self.history_entries().map(|entry| &entry.text)
    }

    /// Remembered inputs with their tags, oldest first. Cleared drafts
    /// older than the newest [`CLEARED_DRAFTS`] are out of reach, for the
    /// search as for Up and Down.
    pub fn history_entries(&self) -> impl DoubleEndedIterator<Item = &HistoryEntry> {
        self.history
            .iter()
            .enumerate()
            .filter(|(pos, _)| !self.expired(*pos))
            .map(|(_, entry)| entry)
    }

    /// Where the composer is (tags for new entries, reference for scopes).
    #[must_use]
    pub fn history_context(&self) -> &HistoryContext {
        &self.context
    }

    /// Sets the workspace and session that new entries are tagged with and
    /// that Up/Down browse. Browsing in progress ends (the draft comes back).
    pub fn set_history_context(&mut self, context: HistoryContext) {
        if self.context != context {
            self.context = context;
            self.edits.clear();
            if self.history_pos.is_some() {
                let draft = self.stash.take().unwrap_or_default();
                self.set_text(&draft);
                self.history_pos = None;
            }
        }
    }

    /// Loads remembered inputs (from the host's store), oldest first. Only
    /// the newest [`HISTORY_CAPACITY`] are kept.
    pub fn load_history(&mut self, entries: impl IntoIterator<Item = HistoryEntry>) {
        for entry in entries {
            if !entry.text.trim().is_empty() && entry.text.len() <= MAX_INPUT_BYTES {
                self.push_entry(entry);
            }
        }
        self.history_pos = None;
        self.stash = None;
        self.edits.clear();
    }

    /// Takes the entries remembered since the last call (for the host's
    /// history store).
    pub fn take_unsaved(&mut self) -> Vec<HistoryEntry> {
        std::mem::take(&mut self.unsaved)
    }

    /// The text between two positions (ordered and clamped first).
    #[must_use]
    pub fn slice(&self, from: (usize, usize), to: (usize, usize)) -> String {
        let (from, to) = self.ordered(from, to);
        if from.0 == to.0 {
            let line = &self.lines[from.0];
            return line[byte_index(line, from.1)..byte_index(line, to.1)].to_owned();
        }
        let first = &self.lines[from.0];
        let mut out = first[byte_index(first, from.1)..].to_owned();
        for line in &self.lines[from.0 + 1..to.0] {
            out.push('\n');
            out.push_str(line);
        }
        let last = &self.lines[to.0];
        out.push('\n');
        out.push_str(&last[..byte_index(last, to.1)]);
        out
    }

    /// Replaces the text between two positions (ordered and clamped first)
    /// by `text`, leaving the cursor after the inserted text. Returns the
    /// removed text. Takes no undo snapshot: a caller that makes one
    /// user-visible change out of several primitives calls
    /// [`Self::begin_change`] first.
    pub fn replace_range(
        &mut self,
        from: (usize, usize),
        to: (usize, usize),
        text: &str,
    ) -> String {
        let removed = self.slice(from, to);
        let (from, to) = self.ordered(from, to);
        let head = {
            let line = &self.lines[from.0];
            line[..byte_index(line, from.1)].to_owned()
        };
        let tail = {
            let line = &self.lines[to.0];
            line[byte_index(line, to.1)..].to_owned()
        };
        self.lines.splice(from.0..=to.0, [head + &tail]);
        self.row = from.0;
        self.col = from.1;
        self.insert_str(text);
        removed
    }

    /// Records the current content as an undo step before a change made of
    /// several primitive edits (vim operators, completions).
    pub fn begin_change(&mut self) {
        self.checkpoint();
    }

    /// Adds `text` to the kill ring (what Ctrl+Y inserts next).
    pub fn push_kill(&mut self, text: String) {
        if !text.is_empty() {
            self.kills.push(text);
        }
    }

    /// The newest killed text.
    #[must_use]
    pub fn last_kill(&self) -> Option<&str> {
        self.kills.back().map(String::as_str)
    }

    fn ordered(&self, a: (usize, usize), b: (usize, usize)) -> ((usize, usize), (usize, usize)) {
        let clamp = |(row, col): (usize, usize)| {
            let row = row.min(self.lines.len() - 1);
            (row, col.min(self.line_chars(row)))
        };
        let (a, b) = (clamp(a), clamp(b));
        if a <= b { (a, b) } else { (b, a) }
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
        self.edits.clear();
        self.goal = None;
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
        let killed = self.lines[self.row][from..to].to_owned();
        self.push_kill(killed);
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
        let killed = self.lines[self.row].split_off(at);
        self.push_kill(killed);
    }

    /// Deletes from the start of the line to the cursor.
    pub fn kill_to_start(&mut self) {
        let at = byte_index(&self.lines[self.row], self.col);
        if at == 0 {
            return;
        }
        let rest = self.lines[self.row].split_off(at);
        let killed = std::mem::replace(&mut self.lines[self.row], rest);
        self.push_kill(killed);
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
        let killed = self.lines[self.row][from..to].to_owned();
        self.push_kill(killed);
        self.lines[self.row].replace_range(from..to, "");
    }

    /// Inserts what the last kill command removed.
    pub fn yank(&mut self) {
        let Some(text) = self.kills.back().cloned() else {
            return;
        };
        let from = self.cursor();
        self.insert_str(&text);
        self.yanked = Some(Yanked {
            depth: 0,
            from,
            to: self.cursor(),
        });
    }

    /// Right after a yank: replaces the yanked text by the next older entry
    /// of the kill ring (cycling). Returns false when the previous key was
    /// not a yank.
    pub fn yank_pop(&mut self) -> bool {
        let Some(yanked) = self.yanked else {
            return false;
        };
        let count = self.kills.len();
        if count == 0 {
            return false;
        }
        let depth = (yanked.depth + 1) % count;
        let Some(text) = self.kills.get(count - 1 - depth).cloned() else {
            return false;
        };
        self.replace_range(yanked.from, yanked.to, &text);
        self.yanked = Some(Yanked {
            depth,
            from: yanked.from,
            to: self.cursor(),
        });
        true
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

    /// The width of the field that shows the text, in cells (0: the text
    /// is not wrapped).
    #[must_use]
    pub const fn wrap_width(&self) -> usize {
        self.wrap
    }

    /// Tells the editor how wide the field that shows it is, so that Up and
    /// Down move by the rows the user sees. The owner of the field sets it
    /// before it applies a key.
    pub const fn set_wrap_width(&mut self, width: usize) {
        self.wrap = width;
    }

    /// The visual rows of logical line `row` at the wrap width (see
    /// [`wrap_line_with_cursor`]).
    #[must_use]
    pub fn visual_rows(&self, row: usize) -> Vec<RowSpan> {
        let line = self.lines.get(row).map_or("", String::as_str);
        wrap_line_with_cursor(line, self.wrap, (row == self.row).then_some(self.col))
    }

    /// Where the cursor is within its logical line: `(visual row, cell)`.
    #[must_use]
    pub fn visual_cursor(&self) -> (usize, usize) {
        locate(&self.lines[self.row], &self.visual_rows(self.row), self.col)
    }

    /// True when the cursor is on the first visual row of the text: Up has
    /// no row to move to.
    #[must_use]
    pub fn on_first_row(&self) -> bool {
        self.row == 0 && self.visual_cursor().0 == 0
    }

    /// True when the cursor is on the last visual row of the text.
    #[must_use]
    pub fn on_last_row(&self) -> bool {
        self.row + 1 >= self.lines.len()
            && self.visual_cursor().0 + 1 >= self.visual_rows(self.row).len()
    }

    /// Moves one visual row up, keeping the column. Returns false when
    /// already on the first row.
    pub fn move_up(&mut self) -> bool {
        self.move_vertically(true)
    }

    /// Moves one visual row down, keeping the column. Returns false when
    /// already on the last row.
    pub fn move_down(&mut self) -> bool {
        self.move_vertically(false)
    }

    fn move_vertically(&mut self, up: bool) -> bool {
        let rows = self.visual_rows(self.row);
        let (index, cell) = locate(&self.lines[self.row], &rows, self.col);
        // The column is kept across short and blank rows for as long as the
        // cursor only moves vertically.
        let goal = match self.goal {
            Some((at, goal)) if at == (self.row, self.col) => goal,
            _ => cell,
        };
        let (row, target) = if up && index > 0 {
            (self.row, rows[index - 1].clone())
        } else if up && self.row > 0 {
            let above = wrap_line(&self.lines[self.row - 1], self.wrap);
            let Some(last) = above.last().cloned() else {
                return false;
            };
            (self.row - 1, last)
        } else if !up && index + 1 < rows.len() {
            (self.row, rows[index + 1].clone())
        } else if !up && self.row + 1 < self.lines.len() {
            let below = wrap_line(&self.lines[self.row + 1], self.wrap);
            let Some(first) = below.first().cloned() else {
                return false;
            };
            (self.row + 1, first)
        } else {
            return false;
        };
        let line = &self.lines[row];
        let mut col = column_at(line, &target, goal);
        // A row that the text continues after (or that fills the field)
        // holds the cursor on its last character at most: one further would
        // be the start of the next row.
        let continues = target.end < line.chars().count();
        let full = self.wrap > 0 && target.cells >= self.wrap;
        if col >= target.end && target.end > target.start && (continues || full) {
            col = line[target.bytes.clone()]
                .graphemes(true)
                .next_back()
                .map_or(target.start, |last| target.end - last.chars().count());
        }
        self.row = row;
        self.col = col;
        self.goal = Some(((row, col), goal));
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
            || (alt && matches!(chord.code, KeyCode::Char('d' | 'y')));
        if edits && !(typed && self.typing) {
            self.checkpoint();
        }
        self.typing = typed;
        // Only an unbroken run of Up and Down keeps the goal column.
        if !(plain && matches!(chord.code, KeyCode::Up | KeyCode::Down)) {
            self.goal = None;
        }
        // Alt+Y only applies directly after a yank.
        let yank_pop = alt && chord.code == KeyCode::Char('y');
        if !yank_pop {
            self.yanked = None;
        }
        match chord.code {
            KeyCode::Char('y') if alt => {
                self.yank_pop();
            }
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

    /// Adds an entry to the history, tagged with the current context.
    /// Consecutive duplicates in the same session are skipped. The entry is
    /// also queued for the host's store ([`Self::take_unsaved`]).
    pub fn remember(&mut self, text: &str) {
        let entry = self.entry(text);
        if self.history.back() == Some(&entry) {
            // The same text again. When the earlier one was only a cleared
            // draft, it is a real input from now on.
            let newest = self.history.len() - 1;
            if !self.cleared.remove(&newest) {
                return;
            }
        } else {
            self.push_entry(entry.clone());
        }
        if self.unsaved.len() >= MAX_UNSAVED {
            self.unsaved.remove(0);
        }
        self.unsaved.push(entry);
    }

    /// Keeps a draft the user cleared (Ctrl+C, Esc Esc) so that Up brings
    /// it back. Unlike [`Self::remember`] it is not an input that was sent:
    /// it lives for this run only, is never handed to the host's store, and
    /// only the newest [`CLEARED_DRAFTS`] stay reachable.
    pub fn remember_cleared(&mut self, text: &str) {
        let entry = self.entry(text);
        if text.trim().is_empty() || self.history.back() == Some(&entry) {
            return;
        }
        self.push_entry(entry);
        self.cleared.insert(self.history.len() - 1);
    }

    fn entry(&self, text: &str) -> HistoryEntry {
        HistoryEntry {
            text: text.to_owned(),
            workspace: self.context.workspace.clone(),
            session: self.context.session.clone(),
        }
    }

    /// Appends to the history. When the oldest entry leaves, every position
    /// shifts by one.
    fn push_entry(&mut self, entry: HistoryEntry) {
        if self.history.push(entry).is_some() {
            self.history_pos = self.history_pos.and_then(|pos| pos.checked_sub(1));
            self.edits = std::mem::take(&mut self.edits)
                .into_iter()
                .filter_map(|(pos, text)| Some((pos.checked_sub(1)?, text)))
                .collect();
            self.cleared = std::mem::take(&mut self.cleared)
                .into_iter()
                .filter_map(|pos| pos.checked_sub(1))
                .collect();
        }
    }

    /// Number of remembered inputs.
    #[must_use]
    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    /// True while Up/Down show a history entry instead of the draft.
    #[must_use]
    pub fn browsing_history(&self) -> bool {
        self.history_pos.is_some()
    }

    /// The entry the next Up from the draft would show, if any.
    #[must_use]
    pub fn newest_recall(&self) -> Option<&str> {
        let pos = *self.walk().last()?;
        self.history.get(pos).map(|entry| entry.text.as_str())
    }

    /// A cleared draft that newer cleared drafts pushed out of reach.
    fn expired(&self, pos: usize) -> bool {
        self.cleared.contains(&pos)
            && !self
                .cleared
                .iter()
                .rev()
                .take(CLEARED_DRAFTS)
                .any(|kept| *kept == pos)
    }

    fn in_scope(&self, pos: usize) -> bool {
        !self.expired(pos)
            && self
                .history
                .get(pos)
                .is_some_and(|entry| HistoryScope::Workspace.admits(entry, &self.context))
    }

    /// The history indexes Up and Down walk, farthest first: the inputs of
    /// other sessions of this workspace by time, then those of the open
    /// session by time. Up therefore meets the open session's inputs first
    /// (Claude Code's order; spec cell U1).
    fn walk(&self) -> Vec<usize> {
        let session = &self.context.session;
        let (mine, others): (Vec<usize>, Vec<usize>) = (0..self.history.len())
            .filter(|pos| self.in_scope(*pos))
            .partition(|pos| {
                session.is_some()
                    && self
                        .history
                        .get(*pos)
                        .is_some_and(|entry| &entry.session == session)
            });
        others.into_iter().chain(mine).collect()
    }

    /// While browsing: `(n, m)` for the `History n/m` label, where `m` is the
    /// number of entries Up/Down can reach and `n` the place of the shown
    /// one among them, the oldest being 1.
    #[must_use]
    pub fn history_position(&self) -> Option<(usize, usize)> {
        let pos = self.history_pos?;
        let walk = self.walk();
        let at = walk.iter().position(|entry| *entry == pos)?;
        Some((at + 1, walk.len()))
    }

    /// True while the composer shows a recalled entry exactly as it was
    /// recalled. Completion menus stay closed until it is edited, so that
    /// Up and Down keep walking the history.
    #[must_use]
    pub fn recalled_unedited(&self) -> bool {
        self.history_pos
            .is_some_and(|pos| self.text_is(self.shown_text(pos)))
    }

    fn text_is(&self, text: &str) -> bool {
        text.split('\n').eq(self.lines.iter().map(String::as_str))
    }

    /// What recalling entry `pos` shows: the user's edit of it, else the
    /// entry itself.
    fn shown_text(&self, pos: usize) -> &str {
        self.edits
            .get(&pos)
            .map(String::as_str)
            .or_else(|| self.history.get(pos).map(|entry| entry.text.as_str()))
            .unwrap_or_default()
    }

    /// Keeps what the user changed in the entry being left, so that coming
    /// back to it shows the edit.
    fn keep_edit(&mut self) {
        let Some(pos) = self.history_pos else {
            return;
        };
        let original = self.history.get(pos).map(|entry| entry.text.as_str());
        if original.is_some_and(|text| self.text_is(text)) {
            self.edits.remove(&pos);
        } else {
            self.edits.insert(pos, self.text());
        }
    }

    /// Replaces the content with the previous history entry of this
    /// workspace. Returns false at the oldest entry or when there is none.
    /// The draft being typed is kept and comes back after the newest entry;
    /// an edit made to the entry being left stays with that entry.
    pub fn history_prev(&mut self) -> bool {
        let walk = self.walk();
        let at = self
            .history_pos
            .and_then(|pos| walk.iter().position(|entry| *entry == pos))
            .unwrap_or(walk.len());
        let Some(next) = at.checked_sub(1).and_then(|at| walk.get(at).copied()) else {
            return false;
        };
        if self.history_pos.is_none() {
            self.stash = Some(self.text());
        }
        self.keep_edit();
        self.show_history(next, RecallEdge::End);
        true
    }

    /// Moves towards newer history; past the newest entry the stashed draft is
    /// restored. Returns false when not browsing.
    pub fn history_next(&mut self) -> bool {
        let Some(pos) = self.history_pos else {
            return false;
        };
        self.keep_edit();
        let walk = self.walk();
        let newer = walk
            .iter()
            .position(|entry| *entry == pos)
            .and_then(|at| walk.get(at + 1).copied());
        match newer {
            Some(next) => self.show_history(next, RecallEdge::Start),
            None => {
                let draft = self.stash.take().unwrap_or_default();
                self.set_text(&draft);
                self.history_pos = None;
            }
        }
        true
    }

    /// Shows entry `pos` with the cursor at the edge the walk came from, so
    /// that the next key in the same direction moves on (spec difference
    /// 13; the exact cell in Claude Code waits for probe M3).
    fn show_history(&mut self, pos: usize, edge: RecallEdge) {
        let text = self.shown_text(pos).to_owned();
        self.set_text(&text);
        if edge == RecallEdge::Start {
            self.row = 0;
            self.col = 0;
        }
        self.goal = None;
        self.history_pos = Some(pos);
    }
}

/// Where the cursor goes in a recalled entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecallEdge {
    /// Its first character: the entry was reached with Down.
    Start,
    /// Its end: the entry was reached with Up.
    End,
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn in_session(session: &str) -> HistoryContext {
        HistoryContext {
            workspace: Some("w".to_owned()),
            session: Some(session.to_owned()),
        }
    }

    // Spec difference 21 (cell U1, changelog 2.1.72): Up meets the open
    // session's inputs first, then the workspace's other sessions.
    #[test]
    fn up_walks_the_open_sessions_inputs_before_other_sessions() {
        let mut editor = Editor::default();
        editor.set_history_context(in_session("a"));
        editor.remember("a1");
        editor.set_history_context(in_session("b"));
        editor.remember("b1");
        editor.set_history_context(in_session("a"));
        editor.remember("a2");
        // Newest by time is a2, then b1, then a1; session a walks a2, a1, b1.
        let mut seen = Vec::new();
        while editor.history_prev() {
            seen.push((editor.text(), editor.history_position()));
        }
        assert_eq!(
            seen,
            [
                ("a2".to_owned(), Some((3, 3))),
                ("a1".to_owned(), Some((2, 3))),
                ("b1".to_owned(), Some((1, 3))),
            ]
        );
        let mut back = Vec::new();
        while editor.history_next() && editor.browsing_history() {
            back.push(editor.text());
        }
        assert_eq!(back, ["a1", "a2"]);
        // Seen from session b the same history starts with b1.
        editor.set_history_context(in_session("b"));
        assert!(editor.history_prev());
        assert_eq!(editor.text(), "b1");
        assert!(editor.history_prev());
        assert_eq!(editor.text(), "a2");
    }

    // Spec difference 16 (cells U18, K3; cursor and order wait for probe
    // H5): a cleared draft comes back with Up, also after a send, is not
    // handed to the store, and only the newest ten stay reachable.
    #[test]
    fn cleared_drafts_come_back_but_are_not_stored_and_only_ten_are_kept() {
        let mut editor = Editor::default();
        editor.remember("sent");
        assert_eq!(editor.take_unsaved().len(), 1);
        editor.remember_cleared("cleared");
        assert!(editor.take_unsaved().is_empty(), "not for the store");
        assert!(editor.history_prev());
        assert_eq!(editor.text(), "cleared");
        editor.clear();
        // After a send it is one step further away.
        editor.remember("later");
        editor.take_unsaved();
        assert!(editor.history_prev());
        assert_eq!(editor.text(), "later");
        assert!(editor.history_prev());
        assert_eq!(editor.text(), "cleared");
        editor.clear();

        // Sending a cleared draft as it is makes it a stored input.
        let mut editor = Editor::default();
        editor.remember_cleared("again");
        editor.remember("again");
        assert_eq!(editor.take_unsaved().len(), 1);
        assert_eq!(editor.history_len(), 1);

        let mut editor = Editor::default();
        editor.remember("sent");
        for n in 0..CLEARED_DRAFTS + 2 {
            editor.remember_cleared(&format!("draft {n}"));
        }
        let mut seen = Vec::new();
        while editor.history_prev() {
            seen.push(editor.text());
        }
        assert_eq!(seen.len(), CLEARED_DRAFTS + 1);
        assert_eq!(seen.first().map(String::as_str), Some("draft 11"));
        assert_eq!(seen[CLEARED_DRAFTS - 1], "draft 2");
        assert_eq!(seen.last().map(String::as_str), Some("sent"));
        // The search does not find the drafts that are out of reach either.
        let listed: Vec<&String> = editor.history().collect();
        assert_eq!(listed.len(), CLEARED_DRAFTS + 1);
        assert!(
            !listed
                .iter()
                .any(|text| *text == "draft 0" || *text == "draft 1")
        );
    }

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
    fn yank_pop_cycles_through_the_kill_ring() {
        use crossterm::event::KeyCode::Char;
        let mut editor = Editor::default();
        editor.insert_str("one two three");
        editor.handle_key(KeyChord::ctrl(Char('w')));
        editor.handle_key(KeyChord::ctrl(Char('w')));
        assert_eq!(editor.text(), "one ");
        assert_eq!(editor.last_kill(), Some("two "));
        editor.handle_key(KeyChord::ctrl(Char('y')));
        assert_eq!(editor.text(), "one two ");
        editor.handle_key(KeyChord::alt(Char('y')));
        assert_eq!(editor.text(), "one three", "Alt+Y swaps in the older kill");
        editor.handle_key(KeyChord::alt(Char('y')));
        assert_eq!(editor.text(), "one two ", "and cycles");
        // Any other key ends the yank: Alt+Y does nothing then.
        editor.handle_key(KeyChord::plain(Char('x')));
        editor.handle_key(KeyChord::alt(Char('y')));
        assert_eq!(editor.text(), "one two x");
    }

    #[test]
    fn ranges_are_sliced_and_replaced_across_lines() {
        let mut editor = Editor::default();
        editor.insert_str("alpha\nbeta\ngamma");
        assert_eq!(editor.slice((0, 2), (2, 3)), "pha\nbeta\ngam");
        assert_eq!(editor.slice((2, 3), (0, 2)), "pha\nbeta\ngam", "order-free");
        let removed = editor.replace_range((0, 2), (2, 3), "X");
        assert_eq!(removed, "pha\nbeta\ngam");
        assert_eq!(editor.text(), "alXma");
        assert_eq!(editor.cursor(), (0, 3));
        // Out-of-range positions are clamped, never panic.
        editor.replace_range((9, 9), (9, 99), "!");
        assert_eq!(editor.text(), "alXma!");
    }

    #[test]
    fn history_is_browsed_per_workspace_and_tagged() {
        let mut editor = Editor::default();
        let context = |workspace: &str, session: &str| HistoryContext {
            workspace: Some(workspace.to_owned()),
            session: Some(session.to_owned()),
        };
        editor.set_history_context(context("ws_a", "ses_1"));
        editor.insert_str("in a");
        editor.take();
        editor.set_history_context(context("ws_b", "ses_2"));
        editor.insert_str("in b");
        editor.take();
        editor.set_history_context(context("ws_a", "ses_3"));
        editor.insert_str("draft");
        assert!(editor.history_prev());
        assert_eq!(editor.text(), "in a", "the other workspace is skipped");
        assert!(!editor.history_prev());
        assert!(editor.history_next());
        assert_eq!(editor.text(), "draft");
        let unsaved = editor.take_unsaved();
        assert_eq!(unsaved.len(), 2);
        assert_eq!(unsaved[1].workspace.as_deref(), Some("ws_b"));
        assert_eq!(unsaved[1].session.as_deref(), Some("ses_2"));
        assert!(editor.take_unsaved().is_empty());
        // Loaded entries join the history (and are not saved again).
        editor.load_history([HistoryEntry {
            text: "loaded".to_owned(),
            workspace: Some("ws_a".to_owned()),
            session: None,
        }]);
        assert!(editor.history_prev());
        assert_eq!(editor.text(), "loaded");
        assert!(editor.take_unsaved().is_empty());
    }

    #[test]
    fn history_scopes_admit_by_tag() {
        let entry = HistoryEntry {
            text: "x".to_owned(),
            workspace: Some("w".to_owned()),
            session: Some("s".to_owned()),
        };
        let here = HistoryContext {
            workspace: Some("w".to_owned()),
            session: Some("t".to_owned()),
        };
        assert!(HistoryScope::Workspace.admits(&entry, &here));
        assert!(!HistoryScope::Session.admits(&entry, &here));
        assert!(HistoryScope::All.admits(&entry, &here));
        assert!(HistoryScope::Session.admits(&entry, &HistoryContext::default()));
        assert_eq!(HistoryScope::Workspace.next(), HistoryScope::Session);
        assert_eq!(HistoryScope::All.next(), HistoryScope::Workspace);
    }

    #[test]
    fn blank_input_is_not_taken() {
        let mut editor = Editor::default();
        editor.insert_str("  \n ");
        assert_eq!(editor.take(), None);
        assert_eq!(editor.history_len(), 0);
    }

    fn up(editor: &mut Editor) {
        editor.handle_key(KeyChord::plain(KeyCode::Up));
    }

    fn down(editor: &mut Editor) {
        editor.handle_key(KeyChord::plain(KeyCode::Down));
    }

    // Spec difference 8 (cells U4, D3; acceptance criterion 5).
    #[test]
    fn up_and_down_walk_the_wrapped_rows_before_the_history() {
        let mut editor = Editor::default();
        editor.remember("older");
        editor.set_wrap_width(4);
        // Shown as `abcd` / `efgh` / `ij`.
        editor.insert_str("abcdefghij");
        assert_eq!(editor.visual_cursor(), (2, 2));
        assert!(!editor.on_first_row() && editor.on_last_row());
        up(&mut editor);
        assert_eq!(editor.cursor(), (0, 6), "one displayed row up, same column");
        assert!(!editor.browsing_history());
        up(&mut editor);
        assert_eq!(editor.cursor(), (0, 2));
        assert!(editor.on_first_row());
        assert_eq!(editor.text(), "abcdefghij", "the history is untouched");
        up(&mut editor);
        assert_eq!(editor.text(), "older", "history only from the first row");
        down(&mut editor);
        assert_eq!(editor.text(), "abcdefghij", "the draft is back");
        // Down walks the rows the same way; on the last row it has nowhere
        // to go while nothing is recalled.
        editor.set_cursor(0, 1);
        down(&mut editor);
        assert_eq!(editor.cursor(), (0, 5));
        down(&mut editor);
        assert_eq!(editor.cursor(), (0, 9));
        down(&mut editor);
        assert_eq!(
            (editor.text().as_str(), editor.cursor()),
            ("abcdefghij", (0, 9))
        );
    }

    #[test]
    fn a_full_row_keeps_the_cursor_inside_it() {
        let mut editor = Editor::default();
        editor.set_wrap_width(4);
        // `abcd` / `efgh` and, for the cursor at the end, an empty row.
        editor.insert_str("abcdefgh");
        assert_eq!(editor.visual_rows(0).len(), 3);
        assert_eq!(editor.visual_cursor(), (2, 0));
        up(&mut editor);
        assert_eq!(editor.cursor(), (0, 4), "the start of `efgh`");
        editor.set_cursor(0, 7);
        up(&mut editor);
        assert_eq!(editor.cursor(), (0, 3), "the last cell of `abcd`");
        down(&mut editor);
        assert_eq!(editor.cursor(), (0, 7));
    }

    // Spec difference 9 (changelog 2.1.327): the column survives short and
    // blank rows.
    #[test]
    fn vertical_moves_keep_the_goal_column() {
        let mut editor = Editor::default();
        editor.insert_str("abcdef\n\nxy\nabcdef");
        editor.set_cursor(3, 5);
        up(&mut editor);
        assert_eq!(editor.cursor(), (2, 2), "a short row: its end");
        up(&mut editor);
        assert_eq!(editor.cursor(), (1, 0), "a blank row");
        up(&mut editor);
        assert_eq!(editor.cursor(), (0, 5), "the column is back");
        down(&mut editor);
        down(&mut editor);
        down(&mut editor);
        assert_eq!(editor.cursor(), (3, 5));
        // Another movement resets the column.
        up(&mut editor);
        editor.handle_key(KeyChord::plain(KeyCode::Left));
        assert_eq!(editor.cursor(), (2, 1));
        up(&mut editor);
        up(&mut editor);
        assert_eq!(editor.cursor(), (0, 1));
    }

    #[test]
    fn the_goal_column_counts_display_cells() {
        let mut editor = Editor::default();
        editor.set_wrap_width(4);
        // Shown as `日本` / `語ab`: the cursor on `b` is in cell 3.
        editor.insert_str("日本語ab");
        editor.set_cursor(0, 4);
        assert_eq!(editor.visual_cursor(), (1, 3));
        up(&mut editor);
        assert_eq!(editor.cursor(), (0, 1), "`本` covers cells 2 and 3");
        down(&mut editor);
        assert_eq!(editor.cursor(), (0, 4));
    }

    // Spec difference 10 (cells U10, D6; acceptance criterion 6; changelog
    // 2.1.149; probe H3).
    #[test]
    fn an_edit_stays_with_its_recalled_entry() {
        let mut editor = Editor::default();
        editor.remember("e1");
        editor.remember("e2");
        editor.insert_str("draft");
        up(&mut editor);
        assert_eq!(editor.text(), "e2");
        editor.handle_key(KeyChord::plain(KeyCode::Char('!')));
        up(&mut editor);
        assert_eq!(editor.text(), "e1");
        down(&mut editor);
        assert_eq!(editor.text(), "e2!", "the edit is back with its entry");
        down(&mut editor);
        assert_eq!(editor.text(), "draft", "past the newest: the draft");
        assert!(!editor.browsing_history());
        up(&mut editor);
        assert_eq!(editor.text(), "e2!", "and it survives the way back");
        // The history itself is not rewritten, and sending starts afresh.
        assert_eq!(editor.history().cloned().collect::<Vec<_>>(), ["e1", "e2"]);
        editor.take();
        up(&mut editor);
        assert_eq!(editor.text(), "e2!", "what was sent is the newest entry");
        up(&mut editor);
        assert_eq!(editor.text(), "e2", "the original entry is unchanged");
    }

    // Spec difference 11 (cells U1, U11, D5). The numbering follows the
    // spec's expectation for probes H1 and H2 (`3/3`, `2/3`, `1/3`; it
    // stays at `1/3`; no label at the draft): unverified until
    // `probe-composer-keys.sh` stages H1 and H2 have run.
    #[test]
    fn history_position_counts_from_the_oldest_entry() {
        let mut editor = Editor::default();
        let context = |workspace: &str| HistoryContext {
            workspace: Some(workspace.to_owned()),
            session: None,
        };
        editor.set_history_context(context("here"));
        editor.remember("one");
        editor.set_history_context(context("elsewhere"));
        editor.remember("not reachable from here");
        editor.set_history_context(context("here"));
        editor.remember("two");
        editor.remember("three");
        assert_eq!(editor.history_position(), None);
        up(&mut editor);
        assert_eq!(editor.history_position(), Some((3, 3)));
        up(&mut editor);
        assert_eq!(editor.history_position(), Some((2, 3)));
        up(&mut editor);
        assert_eq!(editor.history_position(), Some((1, 3)));
        up(&mut editor);
        assert_eq!(editor.history_position(), Some((1, 3)), "the oldest stays");
        assert_eq!(editor.text(), "one");
        down(&mut editor);
        down(&mut editor);
        down(&mut editor);
        assert_eq!(editor.history_position(), None, "no label at the draft");
    }

    // Spec difference 12 (cell U14; probe H4) and 13 (probe M3).
    #[test]
    fn a_recalled_entry_is_unedited_until_typed_in_and_enters_at_the_near_edge() {
        let mut editor = Editor::default();
        editor.remember("first\nentry");
        editor.remember("/model");
        assert!(!editor.recalled_unedited());
        up(&mut editor);
        assert!(editor.recalled_unedited());
        editor.handle_key(KeyChord::plain(KeyCode::Char('x')));
        assert!(!editor.recalled_unedited());
        editor.handle_key(KeyChord::plain(KeyCode::Backspace));
        assert!(editor.recalled_unedited());
        up(&mut editor);
        assert_eq!(
            editor.cursor(),
            (1, 5),
            "reached with Up: the cursor is at the end"
        );
        up(&mut editor);
        assert_eq!(editor.cursor(), (0, 5), "Up walks the entry's rows first");
        down(&mut editor);
        down(&mut editor);
        assert_eq!(editor.text(), "/model");
        assert_eq!(editor.cursor(), (0, 0), "reached with Down: at the start");
        assert!(editor.recalled_unedited());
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

        /// Browsing the history (and editing what it shows) never loses the
        /// draft that was being typed: walking back down restores it.
        #[test]
        fn history_navigation_never_loses_the_draft(
            entries in proptest::collection::vec(("[a-z ]{0,8}", 0u8..3), 0..12),
            draft in "[a-z\n]{0,16}",
            moves in proptest::collection::vec(0u8..4, 0..40),
        ) {
            let mut editor = Editor::default();
            for (text, workspace) in &entries {
                editor.set_history_context(HistoryContext {
                    workspace: Some(format!("w{workspace}")),
                    session: None,
                });
                editor.insert_str(text);
                editor.take();
            }
            editor.set_history_context(HistoryContext {
                workspace: Some("w0".to_owned()),
                session: None,
            });
            editor.insert_str(&draft);
            let typed = editor.text();
            for step in moves {
                match step {
                    0 => { editor.history_prev(); }
                    1 => { editor.history_next(); }
                    2 if editor.browsing_history() => { editor.insert_char('z'); }
                    _ => {
                        let chord = if step == 2 { KeyCode::Up } else { KeyCode::Down };
                        editor.set_cursor(0, 0);
                        editor.handle_key(KeyChord::plain(chord));
                    }
                }
            }
            while editor.history_next() {}
            prop_assert_eq!(editor.text(), typed);
        }

        /// No sequence of Up, Down and typing loses text (spec difference
        /// 10): every typed character is still in the draft or in the
        /// entry it was typed into, and nothing else changed.
        #[test]
        fn history_walks_with_edits_lose_nothing(
            entries in proptest::collection::vec("[a-y]{1,6}", 0..8),
            draft in "[a-y]{0,6}",
            moves in proptest::collection::vec(0u8..3, 0..60),
        ) {
            let mut editor = Editor::default();
            for text in &entries {
                editor.remember(text);
            }
            let originals: Vec<String> = editor.history().cloned().collect();
            editor.insert_str(&draft);
            let mut typed = 0usize;
            for step in moves {
                match step {
                    0 => up(&mut editor),
                    1 => down(&mut editor),
                    _ => {
                        editor.handle_key(KeyChord::plain(KeyCode::Char('z')));
                        typed += 1;
                    }
                }
            }
            while editor.history_next() {}
            let mut shown = vec![editor.text()];
            while editor.history_prev() {
                shown.push(editor.text());
            }
            let kept: usize = shown.iter().map(|text| text.matches('z').count()).sum();
            prop_assert_eq!(kept, typed);
            let mut expected = vec![draft];
            expected.extend(originals.into_iter().rev());
            let stripped: Vec<String> = shown.iter().map(|text| text.replace('z', "")).collect();
            prop_assert_eq!(stripped, expected);
        }
    }
}
