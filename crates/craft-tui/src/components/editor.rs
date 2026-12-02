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
/// Submitted inputs remembered for history navigation and search.
pub const HISTORY_CAPACITY: usize = 500;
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
        self.history.iter().map(|entry| &entry.text)
    }

    /// Remembered inputs with their tags, oldest first.
    pub fn history_entries(&self) -> impl DoubleEndedIterator<Item = &HistoryEntry> {
        self.history.iter()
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
                self.history.push(entry);
            }
        }
        self.history_pos = None;
        self.stash = None;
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
            || (alt && matches!(chord.code, KeyCode::Char('d' | 'y')));
        if edits && !(typed && self.typing) {
            self.checkpoint();
        }
        self.typing = typed;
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
        let entry = HistoryEntry {
            text: text.to_owned(),
            workspace: self.context.workspace.clone(),
            session: self.context.session.clone(),
        };
        if self.history.back() == Some(&entry) {
            return;
        }
        if self.history.push(entry.clone()).is_some() {
            // The oldest entry left: positions shift by one.
            self.history_pos = self.history_pos.and_then(|pos| pos.checked_sub(1));
        }
        if self.unsaved.len() >= MAX_UNSAVED {
            self.unsaved.remove(0);
        }
        self.unsaved.push(entry);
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

    fn in_scope(&self, pos: usize) -> bool {
        self.history
            .get(pos)
            .is_some_and(|entry| HistoryScope::Workspace.admits(entry, &self.context))
    }

    /// Replaces the content with the previous history entry of this
    /// workspace. Returns false at the oldest entry or when there is none.
    /// The draft being typed is kept and comes back after the newest entry.
    pub fn history_prev(&mut self) -> bool {
        let start = self.history_pos.unwrap_or(self.history.len());
        let Some(next) = (0..start).rev().find(|pos| self.in_scope(*pos)) else {
            return false;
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
        match (pos + 1..self.history.len()).find(|pos| self.in_scope(*pos)) {
            Some(next) => self.show_history(next),
            None => {
                let draft = self.stash.take().unwrap_or_default();
                self.set_text(&draft);
                self.history_pos = None;
            }
        }
        true
    }

    fn show_history(&mut self, pos: usize) {
        let text = self
            .history
            .get(pos)
            .map(|entry| entry.text.clone())
            .unwrap_or_default();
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
    }
}
