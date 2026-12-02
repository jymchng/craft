//! The central keybinding registry (PRD 06 §14).
//!
//! A key press is normalised into a [`KeyChord`] and resolved against the
//! *active scopes* of the moment (most specific first, for example
//! `[Component("composer"), Screen("conversation"), Global]`). A hit yields a
//! [`CommandId`]; the command registry turns that into typed actions. Nothing
//! else in the TUI interprets keys, which is why the help screen can be
//! generated from this registry and is always accurate.
//!
//! Bindings come from three sources ([`BindingSource`]): built-in defaults,
//! extensions and the user. Registering a binding whose `(scope, chord)` is
//! already taken is a [`KeyConflict`]: defaults and extensions are refused,
//! user bindings win and the override is reported.

use std::fmt;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::CommandId;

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

    /// The chord in the lower-case style of inline hints, as in
    /// `(ctrl+o to expand)` or `esc to interrupt`.
    #[must_use]
    pub fn hint(&self) -> String {
        let text = self.to_string();
        match self.code {
            // Keep the character's case: `G` is not `g`.
            KeyCode::Char(c) if c != ' ' => {
                let (modifiers, _) = text.split_at(text.len() - c.len_utf8());
                format!("{}{c}", modifiers.to_lowercase())
            }
            _ => text.to_lowercase(),
        }
    }

    /// The printable character of an unmodified (or Shift-only) key.
    #[must_use]
    pub fn text_char(&self) -> Option<char> {
        match self.code {
            KeyCode::Char(c) if self.modifiers.is_empty() => Some(c),
            _ => None,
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
        let mut modifiers =
            event.modifiers & (KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT);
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
        Self::from_event(&KeyEvent::new(code, modifiers))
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

/// Where a binding applies.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum KeyScope {
    /// Everywhere (lowest priority).
    Global,
    /// While the screen with this route id is shown.
    Screen(String),
    /// While the component with this name has the focus (`"composer"`,
    /// `"list"`, `"dialog"`, `"palette"`, `"search"`, `"form"`).
    Component(String),
}

impl KeyScope {
    /// Scope of a screen.
    #[must_use]
    pub fn screen(route: &str) -> Self {
        Self::Screen(route.to_owned())
    }

    /// Scope of a component.
    #[must_use]
    pub fn component(name: &str) -> Self {
        Self::Component(name.to_owned())
    }

    /// Parses `"global"`, `"screen:<route>"` or `"component:<name>"`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.eq_ignore_ascii_case("global") {
            return Some(Self::Global);
        }
        let (kind, name) = text.split_once(':')?;
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        match kind.trim().to_ascii_lowercase().as_str() {
            "screen" => Some(Self::screen(name)),
            "component" => Some(Self::component(name)),
            _ => None,
        }
    }
}

impl fmt::Display for KeyScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Global => f.write_str("global"),
            Self::Screen(route) => write!(f, "screen:{route}"),
            Self::Component(name) => write!(f, "component:{name}"),
        }
    }
}

/// Who registered a binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindingSource {
    /// Built-in default.
    Default,
    /// An extension (by id).
    Extension(String),
    /// User configuration; wins over the others.
    User,
}

/// One `(scope, chord) -> command` binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keybinding {
    /// Where it applies.
    pub scope: KeyScope,
    /// The key.
    pub chord: KeyChord,
    /// The command it runs.
    pub command: CommandId,
    /// Who registered it.
    pub source: BindingSource,
}

/// Two bindings claim the same `(scope, chord)`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{chord} in {scope} is bound to `{existing}`; `{requested}` was {outcome}")]
pub struct KeyConflict {
    /// The contested scope.
    pub scope: KeyScope,
    /// The contested chord.
    pub chord: KeyChord,
    /// The command bound first.
    pub existing: CommandId,
    /// The command that was registered second.
    pub requested: CommandId,
    /// `"refused"` or `"applied (user override)"`.
    pub outcome: &'static str,
}

/// The binding tables of every scope.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeybindingRegistry {
    bindings: Vec<Keybinding>,
    conflicts: Vec<KeyConflict>,
}

impl KeybindingRegistry {
    /// Registers a binding.
    ///
    /// # Errors
    ///
    /// [`KeyConflict`] when `(scope, chord)` is already bound to a different
    /// command. A [`BindingSource::User`] binding still replaces the existing
    /// one (the conflict then reports the override); any other source is
    /// refused. Every conflict is also kept in [`Self::conflicts`].
    pub fn register(&mut self, binding: Keybinding) -> Result<(), KeyConflict> {
        let existing = self
            .bindings
            .iter()
            .position(|b| b.scope == binding.scope && b.chord == binding.chord);
        let Some(index) = existing else {
            self.bindings.push(binding);
            return Ok(());
        };
        if self.bindings[index].command == binding.command {
            return Ok(());
        }
        let user = binding.source == BindingSource::User;
        let conflict = KeyConflict {
            scope: binding.scope.clone(),
            chord: binding.chord,
            existing: self.bindings[index].command.clone(),
            requested: binding.command.clone(),
            outcome: if user {
                "applied (user override)"
            } else {
                "refused"
            },
        };
        if user {
            self.bindings[index] = binding;
        }
        self.conflicts.push(conflict.clone());
        Err(conflict)
    }

    /// Registers a built-in default binding (conflicts are recorded).
    pub fn bind_default(&mut self, scope: KeyScope, chord: KeyChord, command: &str) {
        let _ = self.register(Keybinding {
            scope,
            chord,
            command: CommandId::from(command),
            source: BindingSource::Default,
        });
    }

    /// Removes the binding of `(scope, chord)`.
    pub fn unbind(&mut self, scope: &KeyScope, chord: KeyChord) {
        self.bindings
            .retain(|b| !(&b.scope == scope && b.chord == chord));
    }

    /// Resolves a chord against the active scopes, most specific first.
    #[must_use]
    pub fn lookup(&self, scopes: &[KeyScope], chord: KeyChord) -> Option<&CommandId> {
        scopes.iter().find_map(|scope| {
            self.bindings
                .iter()
                .find(|b| &b.scope == scope && b.chord == chord)
                .map(|b| &b.command)
        })
    }

    /// Every conflict seen so far (refused bindings and user overrides).
    #[must_use]
    pub fn conflicts(&self) -> &[KeyConflict] {
        &self.conflicts
    }

    /// Every binding, in registration order.
    #[must_use]
    pub fn bindings(&self) -> &[Keybinding] {
        &self.bindings
    }

    /// Bindings of one scope, sorted by command then chord (for the help
    /// screen).
    #[must_use]
    pub fn in_scope(&self, scope: &KeyScope) -> Vec<&Keybinding> {
        let mut rows: Vec<&Keybinding> =
            self.bindings.iter().filter(|b| &b.scope == scope).collect();
        rows.sort_by_key(|b| (b.command.0.clone(), b.chord.to_string()));
        rows
    }

    /// The scopes that have at least one binding, `Global` first.
    #[must_use]
    pub fn scopes(&self) -> Vec<KeyScope> {
        let mut scopes: Vec<KeyScope> = Vec::new();
        for binding in &self.bindings {
            if !scopes.contains(&binding.scope) {
                scopes.push(binding.scope.clone());
            }
        }
        scopes.sort_by_key(|s| (*s != KeyScope::Global, s.to_string()));
        scopes
    }

    /// The first chord bound to `command` in any of `scopes` (for shortcut
    /// hints), or in any scope when `scopes` is empty.
    #[must_use]
    pub fn chord_for(&self, command: &CommandId, scopes: &[KeyScope]) -> Option<KeyChord> {
        self.bindings
            .iter()
            .find(|b| &b.command == command && (scopes.is_empty() || scopes.contains(&b.scope)))
            .map(|b| b.chord)
    }

    /// Bindings that can never fire because a more specific scope of the same
    /// screen uses the chord for something else are fine (that is what scopes
    /// are for); this reports chords bound in `Global` that a scope shadows,
    /// as information for the help screen.
    #[must_use]
    pub fn shadowed_globals(&self, scope: &KeyScope) -> Vec<&Keybinding> {
        self.bindings
            .iter()
            .filter(|b| b.scope == KeyScope::Global)
            .filter(|global| {
                self.bindings
                    .iter()
                    .any(|b| &b.scope == scope && b.chord == global.chord)
            })
            .collect()
    }
}

/// A user keybinding override as plain configuration data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeybindingOverride {
    /// `"global"`, `"screen:<route>"` or `"component:<name>"`.
    pub scope: String,
    /// For example `"ctrl+enter"`.
    pub chord: String,
    /// Command id, or `"none"` to remove the binding.
    pub command: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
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
        assert_eq!(KeyChord::ctrl(KeyCode::Char('o')).hint(), "ctrl+o");
        assert_eq!(KeyChord::plain(KeyCode::Esc).hint(), "esc");
        assert_eq!(KeyChord::plain(KeyCode::Char('G')).hint(), "G");
        assert_eq!(KeyChord::alt(KeyCode::Char('S')).hint(), "alt+S");
        assert_eq!(KeyChord::parse("f99"), None);
        assert_eq!(KeyChord::parse("nonsense"), None);
        assert_eq!(KeyChord::parse(""), None);
    }

    #[test]
    fn scopes_parse_and_display() {
        for text in ["global", "screen:conversation", "component:composer"] {
            assert_eq!(
                KeyScope::parse(text).map(|s| s.to_string()).as_deref(),
                Some(text)
            );
        }
        assert_eq!(KeyScope::parse("screen:"), None);
        assert_eq!(KeyScope::parse("widget:x"), None);
    }

    fn binding(scope: KeyScope, chord: &str, command: &str, source: BindingSource) -> Keybinding {
        Keybinding {
            scope,
            chord: KeyChord::parse(chord).unwrap(),
            command: CommandId::from(command),
            source,
        }
    }

    #[test]
    fn lookup_prefers_the_most_specific_scope() {
        let mut registry = KeybindingRegistry::default();
        registry.bind_default(
            KeyScope::Global,
            KeyChord::plain(KeyCode::Enter),
            "global.enter",
        );
        registry.bind_default(
            KeyScope::component("composer"),
            KeyChord::plain(KeyCode::Enter),
            "composer.newline",
        );
        let scopes = [KeyScope::component("composer"), KeyScope::Global];
        let enter = KeyChord::plain(KeyCode::Enter);
        assert_eq!(
            registry.lookup(&scopes, enter).map(|c| c.0.as_str()),
            Some("composer.newline")
        );
        assert_eq!(
            registry
                .lookup(&[KeyScope::Global], enter)
                .map(|c| c.0.as_str()),
            Some("global.enter")
        );
        assert_eq!(
            registry.lookup(&scopes, KeyChord::plain(KeyCode::Esc)),
            None
        );
        assert_eq!(
            registry
                .shadowed_globals(&KeyScope::component("composer"))
                .len(),
            1
        );
    }

    #[test]
    fn conflicts_are_detected_and_user_overrides_win() {
        let mut registry = KeybindingRegistry::default();
        let scope = KeyScope::screen("sessions");
        assert!(
            registry
                .register(binding(
                    scope.clone(),
                    "n",
                    "session.new",
                    BindingSource::Default
                ))
                .is_ok()
        );
        // Same binding again is not a conflict.
        assert!(
            registry
                .register(binding(
                    scope.clone(),
                    "n",
                    "session.new",
                    BindingSource::Default
                ))
                .is_ok()
        );
        // An extension cannot steal a key.
        let refused = registry
            .register(binding(
                scope.clone(),
                "n",
                "ext.thing",
                BindingSource::Extension("ext".into()),
            ))
            .unwrap_err();
        assert_eq!(refused.outcome, "refused");
        let n = KeyChord::plain(KeyCode::Char('n'));
        assert_eq!(
            registry
                .lookup(std::slice::from_ref(&scope), n)
                .map(|c| c.0.as_str()),
            Some("session.new")
        );
        // The user can.
        let overridden = registry
            .register(binding(scope.clone(), "n", "nav.home", BindingSource::User))
            .unwrap_err();
        assert_eq!(overridden.outcome, "applied (user override)");
        assert_eq!(
            registry
                .lookup(std::slice::from_ref(&scope), n)
                .map(|c| c.0.as_str()),
            Some("nav.home")
        );
        assert_eq!(registry.conflicts().len(), 2);
        assert!(registry.conflicts()[0].to_string().contains("refused"));
        registry.unbind(&scope, n);
        assert_eq!(registry.lookup(&[scope], n), None);
    }

    #[test]
    fn help_queries() {
        let mut registry = KeybindingRegistry::default();
        registry.bind_default(
            KeyScope::screen("b"),
            KeyChord::plain(KeyCode::Char('x')),
            "b.x",
        );
        registry.bind_default(
            KeyScope::Global,
            KeyChord::ctrl(KeyCode::Char('q')),
            "app.quit",
        );
        registry.bind_default(KeyScope::Global, KeyChord::plain(KeyCode::F(1)), "nav.help");
        assert_eq!(registry.scopes()[0], KeyScope::Global);
        let global: Vec<&str> = registry
            .in_scope(&KeyScope::Global)
            .iter()
            .map(|b| b.command.0.as_str())
            .collect();
        assert_eq!(global, ["app.quit", "nav.help"]);
        assert_eq!(
            registry.chord_for(&CommandId::from("nav.help"), &[]),
            Some(KeyChord::plain(KeyCode::F(1)))
        );
        assert_eq!(
            registry.chord_for(&CommandId::from("b.x"), &[KeyScope::Global]),
            None
        );
    }
}
