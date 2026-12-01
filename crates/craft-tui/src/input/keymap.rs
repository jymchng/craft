//! Key chords, UI commands and the configurable keymap that connects them.
//!
//! A key press is first normalised into a [`KeyChord`], then looked up in the
//! [`Keymap`] for the current [`KeyContext`] (falling back to
//! [`KeyContext::Global`]). A hit yields a [`UiCommand`]; a miss in a context
//! with a text field is treated as text input by the reducer.
//!
//! The defaults are in [`Keymap::default`]; overrides are applied with
//! [`Keymap::bind`] or parsed from strings such as `"ctrl+enter"` with
//! [`KeyBinding::parse`].

use std::collections::HashMap;
use std::fmt;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

/// Where the keyboard focus is; selects the binding table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyContext {
    /// Bindings that apply everywhere (lowest priority).
    Global,
    /// The session dashboard list.
    Dashboard,
    /// The dashboard search field.
    Search,
    /// The session view (the composer has the focus).
    Session,
    /// A full-screen overlay (tree, processes, diff, runtime, debug, help).
    Overlay,
    /// A dialog (approval or confirmation).
    Modal,
    /// The new-session wizard.
    Wizard,
}

impl KeyContext {
    /// Every context, for documentation and tests.
    pub const ALL: [Self; 7] = [
        Self::Global,
        Self::Dashboard,
        Self::Search,
        Self::Session,
        Self::Overlay,
        Self::Modal,
        Self::Wizard,
    ];

    /// The configuration name of the context.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Dashboard => "dashboard",
            Self::Search => "search",
            Self::Session => "session",
            Self::Overlay => "overlay",
            Self::Modal => "modal",
            Self::Wizard => "wizard",
        }
    }

    /// Parses a configuration name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.name() == name)
    }
}

macro_rules! ui_commands {
    ($( $(#[$doc:meta])* $variant:ident => $name:literal ),+ $(,)?) => {
        /// A user intent produced by a key press (or a slash command).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum UiCommand {
            $( $(#[$doc])* $variant, )+
        }

        impl UiCommand {
            /// Every command.
            pub const ALL: &'static [Self] = &[ $( Self::$variant ),+ ];

            /// The configuration name of the command.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self { $( Self::$variant => $name, )+ }
            }

            /// Parses a configuration name.
            #[must_use]
            pub fn from_name(name: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|c| c.name() == name)
            }
        }
    };
}

ui_commands! {
    /// Leave the TUI (sessions keep running).
    Quit => "quit",
    /// Show the keyboard help overlay.
    Help => "help",
    /// Close the dialog/overlay, cancel the input, or go back.
    Back => "back",
    /// Reload the data of the current view.
    Refresh => "refresh",
    /// Move the selection (or scroll) up.
    Up => "up",
    /// Move the selection (or scroll) down.
    Down => "down",
    /// Scroll one page up.
    PageUp => "page_up",
    /// Scroll one page down.
    PageDown => "page_down",
    /// Jump to the first row / oldest content.
    Top => "top",
    /// Jump to the last row / newest content (resumes following).
    Bottom => "bottom",
    /// Previous choice of a wizard field.
    Left => "left",
    /// Next choice of a wizard field.
    Right => "right",
    /// Activate the selected row.
    Select => "select",
    /// Next tab or filter.
    NextTab => "next_tab",
    /// Previous tab or filter.
    PrevTab => "prev_tab",
    /// Focus the dashboard search field.
    Search => "search",
    /// Open the new-session wizard.
    NewSession => "new_session",
    /// Open the pending approvals list.
    OpenApprovals => "open_approvals",
    /// Open the session tree (child agents).
    OpenTree => "open_tree",
    /// Open the process view.
    OpenProcesses => "open_processes",
    /// Open the file changes view.
    OpenDiff => "open_diff",
    /// Open the runtime inspection view.
    OpenRuntime => "open_runtime",
    /// Open the debug views.
    OpenDebug => "open_debug",
    /// Open the activity timeline.
    OpenActivity => "open_activity",
    /// Return to the dashboard (the session keeps running).
    Dashboard => "dashboard",
    /// Submit the composer (or the wizard).
    Submit => "submit",
    /// Insert a line break in the composer.
    Newline => "newline",
    /// Send the composer text to the active turn (`turn.steer`).
    Steer => "steer",
    /// Interrupt the active turn.
    Interrupt => "interrupt",
    /// Move the newest queued input back into the composer.
    EditQueued => "edit_queued",
    /// Complete the slash command being typed.
    Complete => "complete",
    /// Previous input from the history.
    HistoryPrev => "history_prev",
    /// Next input from the history.
    HistoryNext => "history_next",
    /// Approve the approval shown in the dialog (once).
    Approve => "approve",
    /// Approve for the rest of the session (only when the server offers it).
    ApproveForSession => "approve_for_session",
    /// Reject the approval shown in the dialog.
    Reject => "reject",
    /// Confirm the confirmation dialog.
    Confirm => "confirm",
    /// Archive the selected session (asks for confirmation).
    Archive => "archive",
    /// Stop the selected process (asks for confirmation).
    ProcessStop => "process_stop",
    /// Restart the selected process (asks for confirmation).
    ProcessRestart => "process_restart",
    /// Send SIGINT to the selected process.
    ProcessSignal => "process_signal",
    /// Toggle live follow of a log or timeline.
    ToggleFollow => "toggle_follow",
    /// Cycle the filter of the current view.
    CycleFilter => "cycle_filter",
    /// Load more (older) rows.
    LoadMore => "load_more",
}

/// A normalised key press: a key code plus Ctrl/Alt/Shift.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyChord {
    /// The key.
    pub code: KeyCode,
    /// Held modifiers (only Ctrl, Alt and Shift are kept).
    pub modifiers: KeyModifiers,
}

impl KeyChord {
    /// A chord without modifiers.
    #[must_use]
    pub const fn plain(code: KeyCode) -> Self {
        Self {
            code,
            modifiers: KeyModifiers::NONE,
        }
    }

    /// A chord with Ctrl held.
    #[must_use]
    pub const fn ctrl(code: KeyCode) -> Self {
        Self {
            code,
            modifiers: KeyModifiers::CONTROL,
        }
    }

    /// A chord with Alt held.
    #[must_use]
    pub const fn alt(code: KeyCode) -> Self {
        Self {
            code,
            modifiers: KeyModifiers::ALT,
        }
    }

    /// Normalises a terminal key event. Returns `None` for key releases.
    ///
    /// Shift is dropped for printable characters (the character already
    /// encodes it) and `Shift+Tab` is unified with `BackTab`.
    #[must_use]
    pub fn from_event(event: &KeyEvent) -> Option<Self> {
        if event.kind == KeyEventKind::Release {
            return None;
        }
        let mut modifiers = event.modifiers
            & (KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT);
        let code = match event.code {
            KeyCode::Char(_) => {
                modifiers.remove(KeyModifiers::SHIFT);
                event.code
            }
            KeyCode::BackTab => {
                modifiers.remove(KeyModifiers::SHIFT);
                KeyCode::BackTab
            }
            KeyCode::Tab if modifiers.contains(KeyModifiers::SHIFT) => {
                modifiers.remove(KeyModifiers::SHIFT);
                KeyCode::BackTab
            }
            other => other,
        };
        Some(Self { code, modifiers })
    }

    /// Parses `"ctrl+enter"`, `"alt+s"`, `"f2"`, `"shift+tab"`, `"pageup"`,
    /// `"?"`. Names are case-insensitive except for single characters.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut modifiers = KeyModifiers::NONE;
        let mut rest = text.trim();
        loop {
            let lower = rest.to_ascii_lowercase();
            if lower.starts_with("ctrl+") && rest.len() > 5 {
                modifiers |= KeyModifiers::CONTROL;
                rest = &rest[5..];
            } else if lower.starts_with("alt+") && rest.len() > 4 {
                modifiers |= KeyModifiers::ALT;
                rest = &rest[4..];
            } else if lower.starts_with("shift+") && rest.len() > 6 {
                modifiers |= KeyModifiers::SHIFT;
                rest = &rest[6..];
            } else {
                break;
            }
        }
        let mut chars = rest.chars();
        let code = match (chars.next(), chars.next()) {
            (Some(c), None) => KeyCode::Char(c),
            _ => match rest.to_ascii_lowercase().as_str() {
                "enter" | "return" => KeyCode::Enter,
                "esc" | "escape" => KeyCode::Esc,
                "tab" => KeyCode::Tab,
                "backtab" => KeyCode::BackTab,
                "space" => KeyCode::Char(' '),
                "backspace" => KeyCode::Backspace,
                "delete" | "del" => KeyCode::Delete,
                "up" => KeyCode::Up,
                "down" => KeyCode::Down,
                "left" => KeyCode::Left,
                "right" => KeyCode::Right,
                "home" => KeyCode::Home,
                "end" => KeyCode::End,
                "pageup" | "pgup" => KeyCode::PageUp,
                "pagedown" | "pgdn" => KeyCode::PageDown,
                name => {
                    let number = name.strip_prefix('f')?.parse::<u8>().ok()?;
                    if !(1..=24).contains(&number) {
                        return None;
                    }
                    KeyCode::F(number)
                }
            },
        };
        let event = KeyEvent::new(code, modifiers);
        Self::from_event(&event)
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.modifiers.contains(KeyModifiers::CONTROL) {
            f.write_str("Ctrl+")?;
        }
        if self.modifiers.contains(KeyModifiers::ALT) {
            f.write_str("Alt+")?;
        }
        if self.modifiers.contains(KeyModifiers::SHIFT) {
            f.write_str("Shift+")?;
        }
        match self.code {
            KeyCode::Char(' ') => f.write_str("Space"),
            KeyCode::Char(c) => write!(f, "{c}"),
            KeyCode::Enter => f.write_str("Enter"),
            KeyCode::Esc => f.write_str("Esc"),
            KeyCode::Tab => f.write_str("Tab"),
            KeyCode::BackTab => f.write_str("Shift+Tab"),
            KeyCode::Backspace => f.write_str("Backspace"),
            KeyCode::Delete => f.write_str("Delete"),
            KeyCode::Up => f.write_str("Up"),
            KeyCode::Down => f.write_str("Down"),
            KeyCode::Left => f.write_str("Left"),
            KeyCode::Right => f.write_str("Right"),
            KeyCode::Home => f.write_str("Home"),
            KeyCode::End => f.write_str("End"),
            KeyCode::PageUp => f.write_str("PageUp"),
            KeyCode::PageDown => f.write_str("PageDown"),
            KeyCode::F(n) => write!(f, "F{n}"),
            other => write!(f, "{other:?}"),
        }
    }
}

/// One `(context, chord) -> command` binding, the unit of keymap overrides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyBinding {
    /// Where the binding applies.
    pub context: KeyContext,
    /// The key.
    pub chord: KeyChord,
    /// What it does.
    pub command: UiCommand,
}

impl KeyBinding {
    /// Parses `("session", "ctrl+enter", "submit")`-style configuration.
    #[must_use]
    pub fn parse(context: &str, chord: &str, command: &str) -> Option<Self> {
        Some(Self {
            context: KeyContext::from_name(context)?,
            chord: KeyChord::parse(chord)?,
            command: UiCommand::from_name(command)?,
        })
    }
}

/// The binding tables of every context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    bindings: HashMap<(KeyContext, KeyChord), UiCommand>,
}

impl Keymap {
    /// A keymap without any binding.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            bindings: HashMap::new(),
        }
    }

    /// Adds or replaces a binding.
    pub fn bind(&mut self, context: KeyContext, chord: KeyChord, command: UiCommand) {
        self.bindings.insert((context, chord), command);
    }

    /// Removes a binding.
    pub fn unbind(&mut self, context: KeyContext, chord: KeyChord) {
        self.bindings.remove(&(context, chord));
    }

    /// Applies overrides on top of the current bindings.
    #[must_use]
    pub fn with_overrides(mut self, overrides: impl IntoIterator<Item = KeyBinding>) -> Self {
        for binding in overrides {
            self.bind(binding.context, binding.chord, binding.command);
        }
        self
    }

    /// The command bound to `chord` in `context`, falling back to the global
    /// table.
    #[must_use]
    pub fn lookup(&self, context: KeyContext, chord: KeyChord) -> Option<UiCommand> {
        self.bindings
            .get(&(context, chord))
            .or_else(|| self.bindings.get(&(KeyContext::Global, chord)))
            .copied()
    }

    /// [`Keymap::lookup`] for a raw terminal event.
    #[must_use]
    pub fn lookup_event(&self, context: KeyContext, event: &KeyEvent) -> Option<UiCommand> {
        self.lookup(context, KeyChord::from_event(event)?)
    }

    /// The chords bound to `command` in `context` (sorted, for the help view).
    #[must_use]
    pub fn chords_for(&self, context: KeyContext, command: UiCommand) -> Vec<KeyChord> {
        let mut chords: Vec<KeyChord> = self
            .bindings
            .iter()
            .filter(|((ctx, _), cmd)| *ctx == context && **cmd == command)
            .map(|((_, chord), _)| *chord)
            .collect();
        chords.sort_by_key(ToString::to_string);
        chords
    }

    /// Every binding of `context`, sorted by command then chord.
    #[must_use]
    pub fn bindings(&self, context: KeyContext) -> Vec<(KeyChord, UiCommand)> {
        let mut rows: Vec<(KeyChord, UiCommand)> = self
            .bindings
            .iter()
            .filter(|((ctx, _), _)| *ctx == context)
            .map(|((_, chord), cmd)| (*chord, *cmd))
            .collect();
        rows.sort_by_key(|(chord, cmd)| (cmd.name(), chord.to_string()));
        rows
    }
}

impl Default for Keymap {
    #[allow(clippy::too_many_lines)]
    fn default() -> Self {
        use KeyCode::{
            BackTab, Char, Down, End, Enter, Esc, F, Home, Left, PageDown, PageUp, Right, Tab, Up,
        };
        use KeyContext as C;
        use UiCommand as U;
        let plain = KeyChord::plain;
        let ctrl = KeyChord::ctrl;
        let alt = KeyChord::alt;
        let table: &[(KeyContext, KeyChord, UiCommand)] = &[
            // ----- global -----
            (C::Global, ctrl(Char('q')), U::Quit),
            (C::Global, plain(F(1)), U::Help),
            (C::Global, ctrl(Char('l')), U::Refresh),
            (C::Global, ctrl(Char('a')), U::OpenApprovals),
            // ----- dashboard -----
            (C::Dashboard, plain(Char('q')), U::Quit),
            (C::Dashboard, plain(Char('?')), U::Help),
            (C::Dashboard, plain(Char('j')), U::Down),
            (C::Dashboard, plain(Down), U::Down),
            (C::Dashboard, plain(Char('k')), U::Up),
            (C::Dashboard, plain(Up), U::Up),
            (C::Dashboard, plain(PageUp), U::PageUp),
            (C::Dashboard, plain(PageDown), U::PageDown),
            (C::Dashboard, plain(Char('g')), U::Top),
            (C::Dashboard, plain(Home), U::Top),
            (C::Dashboard, plain(Char('G')), U::Bottom),
            (C::Dashboard, plain(End), U::Bottom),
            (C::Dashboard, plain(Enter), U::Select),
            (C::Dashboard, plain(Tab), U::NextTab),
            (C::Dashboard, plain(BackTab), U::PrevTab),
            (C::Dashboard, plain(Char('/')), U::Search),
            (C::Dashboard, plain(Char('n')), U::NewSession),
            (C::Dashboard, plain(Char('r')), U::Refresh),
            (C::Dashboard, plain(Char('a')), U::OpenApprovals),
            (C::Dashboard, plain(Char('t')), U::OpenTree),
            (C::Dashboard, plain(Char('x')), U::Archive),
            (C::Dashboard, plain(Esc), U::Back),
            // ----- dashboard search field -----
            (C::Search, plain(Enter), U::Select),
            (C::Search, plain(Esc), U::Back),
            // ----- session view -----
            (C::Session, ctrl(Enter), U::Submit),
            (C::Session, alt(Enter), U::Submit),
            (C::Session, ctrl(Char('s')), U::Submit),
            (C::Session, plain(Enter), U::Newline),
            (C::Session, plain(Esc), U::Back),
            (C::Session, ctrl(Char('c')), U::Interrupt),
            (C::Session, alt(Char('s')), U::Steer),
            (C::Session, alt(Up), U::EditQueued),
            (C::Session, plain(Tab), U::Complete),
            (C::Session, ctrl(Char('p')), U::HistoryPrev),
            (C::Session, ctrl(Char('n')), U::HistoryNext),
            (C::Session, plain(PageUp), U::PageUp),
            (C::Session, plain(PageDown), U::PageDown),
            (C::Session, ctrl(Home), U::Top),
            (C::Session, ctrl(End), U::Bottom),
            (C::Session, ctrl(Char('b')), U::Dashboard),
            (C::Session, plain(F(2)), U::OpenTree),
            (C::Session, plain(F(3)), U::OpenProcesses),
            (C::Session, plain(F(4)), U::OpenDiff),
            (C::Session, plain(F(5)), U::OpenRuntime),
            (C::Session, plain(F(6)), U::OpenDebug),
            (C::Session, plain(F(7)), U::OpenActivity),
            // ----- overlays -----
            (C::Overlay, plain(Esc), U::Back),
            (C::Overlay, plain(Char('q')), U::Back),
            (C::Overlay, plain(Char('j')), U::Down),
            (C::Overlay, plain(Down), U::Down),
            (C::Overlay, plain(Char('k')), U::Up),
            (C::Overlay, plain(Up), U::Up),
            (C::Overlay, plain(PageUp), U::PageUp),
            (C::Overlay, plain(PageDown), U::PageDown),
            (C::Overlay, plain(Char('g')), U::Top),
            (C::Overlay, plain(Home), U::Top),
            (C::Overlay, plain(Char('G')), U::Bottom),
            (C::Overlay, plain(End), U::Bottom),
            (C::Overlay, plain(Enter), U::Select),
            (C::Overlay, plain(Tab), U::NextTab),
            (C::Overlay, plain(BackTab), U::PrevTab),
            (C::Overlay, plain(Char('r')), U::Refresh),
            (C::Overlay, plain(Char('s')), U::ProcessStop),
            (C::Overlay, plain(Char('R')), U::ProcessRestart),
            (C::Overlay, plain(Char('i')), U::ProcessSignal),
            (C::Overlay, plain(Char('f')), U::ToggleFollow),
            (C::Overlay, plain(Char('v')), U::CycleFilter),
            (C::Overlay, plain(Char('m')), U::LoadMore),
            (C::Overlay, plain(F(2)), U::OpenTree),
            (C::Overlay, plain(F(3)), U::OpenProcesses),
            (C::Overlay, plain(F(4)), U::OpenDiff),
            (C::Overlay, plain(F(5)), U::OpenRuntime),
            (C::Overlay, plain(F(6)), U::OpenDebug),
            (C::Overlay, plain(F(7)), U::OpenActivity),
            // ----- dialogs -----
            (C::Modal, plain(Esc), U::Back),
            (C::Modal, plain(Char('n')), U::Back),
            (C::Modal, plain(Char('y')), U::Confirm),
            (C::Modal, plain(Enter), U::Confirm),
            (C::Modal, plain(Char('a')), U::Approve),
            (C::Modal, plain(Char('s')), U::ApproveForSession),
            (C::Modal, plain(Char('r')), U::Reject),
            // ----- new-session wizard -----
            (C::Wizard, plain(Esc), U::Back),
            (C::Wizard, plain(Tab), U::Down),
            (C::Wizard, plain(Down), U::Down),
            (C::Wizard, plain(BackTab), U::Up),
            (C::Wizard, plain(Up), U::Up),
            (C::Wizard, plain(Left), U::Left),
            (C::Wizard, plain(Right), U::Right),
            (C::Wizard, plain(Enter), U::Select),
            (C::Wizard, ctrl(Enter), U::Submit),
            (C::Wizard, alt(Enter), U::Submit),
            (C::Wizard, ctrl(Char('s')), U::Submit),
        ];
        let mut keymap = Self::empty();
        for (context, chord, command) in table {
            keymap.bind(*context, *chord, *command);
        }
        keymap
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn enter_is_newline_and_modified_enter_submits() {
        let keymap = Keymap::default();
        let session = KeyContext::Session;
        assert_eq!(
            keymap.lookup_event(session, &key(KeyCode::Enter, KeyModifiers::NONE)),
            Some(UiCommand::Newline)
        );
        for modifiers in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
            assert_eq!(
                keymap.lookup_event(session, &key(KeyCode::Enter, modifiers)),
                Some(UiCommand::Submit)
            );
        }
        assert_eq!(
            keymap.lookup_event(session, &key(KeyCode::Char('s'), KeyModifiers::CONTROL)),
            Some(UiCommand::Submit)
        );
    }

    #[test]
    fn global_bindings_apply_in_every_context() {
        let keymap = Keymap::default();
        for context in KeyContext::ALL {
            assert_eq!(
                keymap.lookup_event(context, &key(KeyCode::Char('q'), KeyModifiers::CONTROL)),
                Some(UiCommand::Quit),
                "{context:?}"
            );
            assert_eq!(
                keymap.lookup_event(context, &key(KeyCode::F(1), KeyModifiers::NONE)),
                Some(UiCommand::Help)
            );
        }
    }

    #[test]
    fn plain_letters_are_text_in_the_session_view() {
        let keymap = Keymap::default();
        for c in ('a'..='z').chain('A'..='Z').chain(['/', '?', ' ']) {
            assert_eq!(
                keymap.lookup_event(KeyContext::Session, &key(KeyCode::Char(c), KeyModifiers::NONE)),
                None,
                "{c:?} must reach the composer"
            );
        }
    }

    #[test]
    fn shift_is_folded_for_characters_and_backtab() {
        let upper = key(KeyCode::Char('G'), KeyModifiers::SHIFT);
        assert_eq!(
            KeyChord::from_event(&upper),
            Some(KeyChord::plain(KeyCode::Char('G')))
        );
        let backtab = key(KeyCode::Tab, KeyModifiers::SHIFT);
        assert_eq!(
            KeyChord::from_event(&backtab),
            Some(KeyChord::plain(KeyCode::BackTab))
        );
        let mut release = key(KeyCode::Char('a'), KeyModifiers::NONE);
        release.kind = KeyEventKind::Release;
        assert_eq!(KeyChord::from_event(&release), None);
    }

    #[test]
    fn chords_parse_and_display() {
        let cases = [
            ("ctrl+enter", KeyChord::ctrl(KeyCode::Enter), "Ctrl+Enter"),
            ("Alt+s", KeyChord::alt(KeyCode::Char('s')), "Alt+s"),
            ("f2", KeyChord::plain(KeyCode::F(2)), "F2"),
            ("shift+tab", KeyChord::plain(KeyCode::BackTab), "Shift+Tab"),
            ("PageUp", KeyChord::plain(KeyCode::PageUp), "PageUp"),
            ("?", KeyChord::plain(KeyCode::Char('?')), "?"),
            ("space", KeyChord::plain(KeyCode::Char(' ')), "Space"),
        ];
        for (text, chord, shown) in cases {
            assert_eq!(KeyChord::parse(text), Some(chord), "{text}");
            assert_eq!(chord.to_string(), shown);
        }
        assert_eq!(KeyChord::parse("f99"), None);
        assert_eq!(KeyChord::parse("nonsense"), None);
        assert_eq!(KeyChord::parse(""), None);
    }

    #[test]
    fn overrides_replace_defaults() {
        let binding = KeyBinding::parse("session", "enter", "submit");
        assert!(binding.is_some());
        let keymap = Keymap::default().with_overrides(binding);
        assert_eq!(
            keymap.lookup(KeyContext::Session, KeyChord::plain(KeyCode::Enter)),
            Some(UiCommand::Submit)
        );
        assert_eq!(KeyBinding::parse("nowhere", "enter", "submit"), None);
        assert_eq!(KeyBinding::parse("session", "enter", "explode"), None);
    }

    #[test]
    fn command_names_round_trip_and_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for command in UiCommand::ALL {
            assert_eq!(UiCommand::from_name(command.name()), Some(*command));
            assert!(seen.insert(command.name()));
        }
        for context in KeyContext::ALL {
            assert_eq!(KeyContext::from_name(context.name()), Some(context));
        }
    }

    #[test]
    fn help_lists_chords_sorted() {
        let keymap = Keymap::default();
        let chords = keymap.chords_for(KeyContext::Session, UiCommand::Submit);
        assert_eq!(chords.len(), 3);
        assert!(!keymap.bindings(KeyContext::Modal).is_empty());
    }
}
