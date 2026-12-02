//! Terminal abstraction: lifecycle, capabilities, input (PRD 06 §11).
//!
//! * [`TerminalGuard`] owns the terminal modes. Entering sets raw mode, the
//!   alternate screen and bracketed paste; leaving restores them. Restoration
//!   happens on every exit path: normal return and errors (drop), panics
//!   ([`install_panic_hook`]) and signals (the event loop turns SIGINT,
//!   SIGTERM and SIGHUP into a shutdown event, see [`shutdown_signal`]). The
//!   guard is generic over [`TerminalOps`] so the restore path is tested with
//!   a fake.
//! * [`TerminalCapabilities`] describes what the terminal can do, detected
//!   from the environment by a pure function; the UI degrades accordingly
//!   (ASCII glyphs, no colour).
//! * [`convert`] maps crossterm events to typed [`TuiEvent`]s.
//!
//! While the guard is active nothing may write to stdout or stderr except the
//! renderer; diagnostics go through `tracing` to wherever the host configured
//! (never the terminal).

pub mod external;

use std::io::{self, Write};

use crossterm::event::{Event, KeyEventKind, MouseEventKind};

use crate::events::{InputEvent, TerminalEvent, TuiEvent};
use crate::themes::ColorDepth;

/// Rows one notch of the mouse wheel scrolls.
pub const WHEEL_ROWS: i16 = 3;

/// What the terminal supports (§11.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct TerminalCapabilities {
    /// UTF-8 output; when false, ASCII glyphs are used.
    pub unicode: bool,
    /// Any colour support; when false, the monochrome theme is used.
    pub color: bool,
    /// 24-bit colour.
    pub true_color: bool,
    /// The 256-colour palette.
    pub color_256: bool,
    /// Synchronized output (mode 2026). crossterm cannot ask the terminal,
    /// so this is set only for terminals known to implement it.
    pub synchronized_output: bool,
    /// The kitty keyboard protocol: Shift+Enter and Ctrl+Enter are reported
    /// distinctly from Enter. Never guessed from the environment; set after
    /// asking the terminal (see [`query_keyboard_enhancement`]).
    pub keyboard_enhancement: bool,
    /// Mouse reporting (every interaction also has a keyboard path).
    pub mouse: bool,
    /// Alternate screen buffer.
    pub alternate_screen: bool,
    /// An inline image protocol (kitty, iTerm2).
    pub images: bool,
    /// OSC 8 hyperlinks.
    pub hyperlinks: bool,
    /// OSC 52 clipboard access.
    pub clipboard: bool,
    /// Cursor addressing (false on dumb terminals).
    pub cursor_positioning: bool,
    /// Resize notifications.
    pub resize: bool,
}

impl TerminalCapabilities {
    /// A capable modern terminal (Unicode and colour, nothing exotic).
    pub const MODERN: Self = Self {
        unicode: true,
        color: true,
        true_color: false,
        color_256: true,
        synchronized_output: false,
        keyboard_enhancement: false,
        mouse: true,
        alternate_screen: true,
        images: false,
        hyperlinks: false,
        clipboard: false,
        cursor_positioning: true,
        resize: true,
    };

    /// The least capable terminal the TUI still works on: ASCII, no colour.
    pub const BASIC: Self = Self {
        unicode: false,
        color: false,
        true_color: false,
        color_256: false,
        synchronized_output: false,
        keyboard_enhancement: false,
        mouse: false,
        alternate_screen: true,
        images: false,
        hyperlinks: false,
        clipboard: false,
        cursor_positioning: true,
        resize: true,
    };

    /// Detects capabilities from environment variables. `env` returns the
    /// value of a variable; `is_tty` says whether stdout is a terminal.
    ///
    /// Detection is conservative: a feature is reported only when the
    /// environment clearly indicates it.
    #[must_use]
    pub fn detect(env: impl Fn(&str) -> Option<String>, is_tty: bool) -> Self {
        let var = |name: &str| env(name).filter(|v| !v.is_empty());
        let term = var("TERM").unwrap_or_default().to_ascii_lowercase();
        let program = var("TERM_PROGRAM").unwrap_or_default().to_ascii_lowercase();
        let colorterm = var("COLORTERM").unwrap_or_default().to_ascii_lowercase();
        let dumb = !is_tty || term.is_empty() || term == "dumb";
        let locale = var("LC_ALL")
            .or_else(|| var("LC_CTYPE"))
            .or_else(|| var("LANG"))
            .unwrap_or_default()
            .to_ascii_lowercase();
        let unicode = locale.contains("utf-8") || locale.contains("utf8");
        let color = !dumb && var("NO_COLOR").is_none();
        let kitty = term.contains("kitty") || var("KITTY_WINDOW_ID").is_some();
        let fancy = kitty || program == "iterm.app" || program == "wezterm";
        let true_color = color && (colorterm == "truecolor" || colorterm == "24bit");
        Self {
            unicode,
            color,
            true_color,
            color_256: color && (true_color || term.contains("256color") || fancy),
            synchronized_output: !dumb
                && (fancy
                    || term.contains("alacritty")
                    || term.contains("foot")
                    || term.contains("ghostty")
                    || term.contains("contour")),
            keyboard_enhancement: false,
            mouse: !dumb,
            alternate_screen: !dumb,
            images: !dumb && fancy,
            hyperlinks: !dumb && (fancy || var("VTE_VERSION").is_some() || program == "vscode"),
            clipboard: !dumb && fancy,
            cursor_positioning: !dumb,
            resize: is_tty,
        }
    }

    /// How many colours the terminal shows: 24-bit, 256, 16 or none.
    #[must_use]
    pub const fn color_depth(&self) -> ColorDepth {
        if !self.color {
            ColorDepth::None
        } else if self.true_color {
            ColorDepth::TrueColor
        } else if self.color_256 {
            ColorDepth::Ansi256
        } else {
            ColorDepth::Ansi16
        }
    }

    /// Detects from the real process environment.
    #[must_use]
    pub fn from_environment() -> Self {
        use std::io::IsTerminal;
        Self::detect(|name| std::env::var(name).ok(), io::stdout().is_terminal())
    }
}

impl Default for TerminalCapabilities {
    fn default() -> Self {
        Self::MODERN
    }
}

/// The mode switches of a terminal. Implemented by [`CrosstermOps`] for the
/// real terminal and by fakes in tests.
pub trait TerminalOps {
    /// Switches the terminal into TUI mode.
    ///
    /// # Errors
    ///
    /// Any I/O error; the guard then restores what was already switched.
    fn enter(&mut self) -> io::Result<()>;

    /// Restores the terminal. Must be safe to call when `enter` failed half
    /// way and must attempt every step even if one fails.
    ///
    /// # Errors
    ///
    /// The first I/O error encountered.
    fn leave(&mut self) -> io::Result<()>;
}

/// Restores the terminal when dropped.
#[derive(Debug)]
pub struct TerminalGuard<O: TerminalOps> {
    ops: O,
    active: bool,
}

impl<O: TerminalOps> TerminalGuard<O> {
    /// Enters TUI mode. If entering fails half way the terminal is restored
    /// before the error is returned.
    ///
    /// # Errors
    ///
    /// The I/O error of [`TerminalOps::enter`].
    pub fn enter(mut ops: O) -> io::Result<Self> {
        if let Err(error) = ops.enter() {
            let _ = ops.leave();
            return Err(error);
        }
        Ok(Self { ops, active: true })
    }

    /// Restores the terminal now. Idempotent: later calls (and the drop) do
    /// nothing.
    ///
    /// # Errors
    ///
    /// The I/O error of [`TerminalOps::leave`].
    pub fn restore(&mut self) -> io::Result<()> {
        if !self.active {
            return Ok(());
        }
        self.active = false;
        self.ops.leave()
    }

    /// True until the terminal has been restored.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active
    }
}

impl<O: TerminalOps> Drop for TerminalGuard<O> {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

/// The real terminal, driven through crossterm on stdout.
#[derive(Debug, Clone, Copy)]
pub struct CrosstermOps {
    /// Use the alternate screen.
    pub alternate_screen: bool,
    /// Enable mouse reporting.
    pub mouse: bool,
    /// Ask the terminal to report modified keys distinctly (kitty keyboard
    /// protocol), so that Shift+Enter differs from Enter.
    pub keyboard_enhancement: bool,
}

impl CrosstermOps {
    /// Mode switches appropriate for `capabilities`.
    #[must_use]
    pub fn for_capabilities(capabilities: &TerminalCapabilities, mouse: bool) -> Self {
        Self {
            alternate_screen: capabilities.alternate_screen,
            mouse: mouse && capabilities.mouse,
            keyboard_enhancement: capabilities.keyboard_enhancement,
        }
    }
}

impl TerminalOps for CrosstermOps {
    fn enter(&mut self) -> io::Result<()> {
        use crossterm::{cursor, event, execute, terminal};
        terminal::enable_raw_mode()?;
        let mut out = io::stdout();
        if self.alternate_screen {
            execute!(out, terminal::EnterAlternateScreen)?;
        }
        execute!(
            out,
            event::EnableBracketedPaste,
            event::EnableFocusChange,
            cursor::Hide
        )?;
        if self.keyboard_enhancement {
            execute!(
                out,
                event::PushKeyboardEnhancementFlags(
                    event::KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                )
            )?;
        }
        if self.mouse {
            execute!(out, event::EnableMouseCapture)?;
        }
        Ok(())
    }

    fn leave(&mut self) -> io::Result<()> {
        restore_stdout(self.alternate_screen, self.mouse, self.keyboard_enhancement)
    }
}

/// Asks the terminal whether it implements the kitty keyboard protocol. This
/// writes a query and waits briefly for the answer, so it must run before the
/// input task starts reading; any failure means "no".
#[must_use]
pub fn query_keyboard_enhancement() -> bool {
    crossterm::terminal::supports_keyboard_enhancement().unwrap_or(false)
}

fn restore_stdout(alternate_screen: bool, mouse: bool, keyboard: bool) -> io::Result<()> {
    use crossterm::{cursor, event, execute, terminal};
    let mut out = io::stdout();
    let mut first_error = None;
    let mut note = |result: io::Result<()>| {
        if let Err(error) = result {
            first_error.get_or_insert(error);
        }
    };
    if mouse {
        note(execute!(out, event::DisableMouseCapture));
    }
    if keyboard {
        note(execute!(out, event::PopKeyboardEnhancementFlags));
    }
    note(execute!(
        out,
        event::DisableFocusChange,
        event::DisableBracketedPaste,
        cursor::Show
    ));
    if alternate_screen {
        note(execute!(out, terminal::LeaveAlternateScreen));
    }
    note(terminal::disable_raw_mode());
    note(out.flush());
    first_error.map_or(Ok(()), Err)
}

/// Installs a panic hook that restores the terminal before the previous hook
/// prints the panic message, so a crash never leaves the shell in raw mode.
/// Safe to call more than once (the hook is installed once per process).
///
/// This is the one piece of process-global state the TUI sets up; it does
/// nothing unless a panic happens.
pub fn install_panic_hook() {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // A panic inside isolated extension code is caught and reported
            // in the UI: the terminal must stay in TUI mode and nothing may
            // be printed over it.
            if crate::extensions::isolation_active() {
                return;
            }
            let _ = restore_stdout(true, true, true);
            previous(info);
        }));
    });
}

/// Converts a crossterm event into a typed event. Key releases yield `None`;
/// of the mouse only the wheel and the left click are used (every interaction has a keyboard
/// path).
#[must_use]
pub fn convert(event: Event) -> Option<TuiEvent> {
    match event {
        Event::Key(key) if key.kind != KeyEventKind::Release => {
            Some(TuiEvent::Input(InputEvent::Key(key)))
        }
        Event::Paste(text) => Some(TuiEvent::Input(InputEvent::Paste(text))),
        Event::Mouse(mouse) => match mouse.kind {
            MouseEventKind::ScrollUp => Some(TuiEvent::Input(InputEvent::Scroll(-WHEEL_ROWS))),
            MouseEventKind::ScrollDown => Some(TuiEvent::Input(InputEvent::Scroll(WHEEL_ROWS))),
            MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
                Some(TuiEvent::Input(InputEvent::Click(mouse.column, mouse.row)))
            }
            _ => None,
        },
        Event::Resize(width, height) => {
            Some(TuiEvent::Terminal(TerminalEvent::Resize(width, height)))
        }
        Event::FocusGained => Some(TuiEvent::Terminal(TerminalEvent::FocusGained)),
        Event::FocusLost => Some(TuiEvent::Terminal(TerminalEvent::FocusLost)),
        _ => None,
    }
}

/// Resolves when the process is asked to terminate: SIGINT, SIGTERM or SIGHUP
/// on Unix, Ctrl-C elsewhere. Returns the signal name. If signal handlers
/// cannot be installed the future never resolves (the keyboard still quits).
pub async fn shutdown_signal() -> &'static str {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut interrupt), Ok(mut terminate), Ok(mut hangup)) = (
            signal(SignalKind::interrupt()),
            signal(SignalKind::terminate()),
            signal(SignalKind::hangup()),
        ) else {
            tracing::warn!("could not install signal handlers");
            return std::future::pending().await;
        };
        tokio::select! {
            _ = interrupt.recv() => "SIGINT",
            _ = terminate.recv() => "SIGTERM",
            _ = hangup.recv() => "SIGHUP",
        }
    }
    #[cfg(not(unix))]
    {
        match tokio::signal::ctrl_c().await {
            Ok(()) => "Ctrl-C",
            Err(_) => std::future::pending().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use super::*;

    #[derive(Default)]
    struct Log {
        calls: Vec<&'static str>,
    }

    struct FakeOps {
        log: Rc<RefCell<Log>>,
        fail_enter: bool,
    }

    impl TerminalOps for FakeOps {
        fn enter(&mut self) -> io::Result<()> {
            self.log.borrow_mut().calls.push("enter");
            if self.fail_enter {
                return Err(io::Error::other("no tty"));
            }
            Ok(())
        }

        fn leave(&mut self) -> io::Result<()> {
            self.log.borrow_mut().calls.push("leave");
            Ok(())
        }
    }

    fn fake(fail_enter: bool) -> (FakeOps, Rc<RefCell<Log>>) {
        let log = Rc::new(RefCell::new(Log::default()));
        (
            FakeOps {
                log: log.clone(),
                fail_enter,
            },
            log,
        )
    }

    #[test]
    fn guard_restores_on_drop_exactly_once() {
        let (ops, log) = fake(false);
        {
            let mut guard = TerminalGuard::enter(ops).unwrap();
            assert!(guard.is_active());
            guard.restore().unwrap();
            assert!(!guard.is_active());
            guard.restore().unwrap();
        }
        assert_eq!(log.borrow().calls, ["enter", "leave"]);
    }

    #[test]
    fn guard_restores_when_the_scope_unwinds() {
        let (ops, log) = fake(false);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = TerminalGuard::enter(ops).unwrap();
            panic!("render failed");
        }));
        assert!(result.is_err());
        assert_eq!(log.borrow().calls, ["enter", "leave"]);
    }

    #[test]
    fn failed_enter_still_restores() {
        let (ops, log) = fake(true);
        assert!(TerminalGuard::enter(ops).is_err());
        assert_eq!(log.borrow().calls, ["enter", "leave"]);
    }

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn capabilities_are_detected_from_the_environment() {
        let modern = TerminalCapabilities::detect(
            env(&[
                ("TERM", "xterm-256color"),
                ("LANG", "en_US.UTF-8"),
                ("COLORTERM", "truecolor"),
            ]),
            true,
        );
        assert!(modern.unicode && modern.color && modern.true_color && modern.alternate_screen);
        assert!(!modern.images && !modern.clipboard);

        let kitty = TerminalCapabilities::detect(
            env(&[("TERM", "xterm-kitty"), ("LC_ALL", "C.utf8")]),
            true,
        );
        assert!(kitty.images && kitty.hyperlinks && kitty.clipboard && kitty.unicode);

        let no_color = TerminalCapabilities::detect(
            env(&[("TERM", "xterm"), ("NO_COLOR", "1"), ("LANG", "C")]),
            true,
        );
        assert!(!no_color.color && !no_color.unicode && no_color.mouse);

        let dumb =
            TerminalCapabilities::detect(env(&[("TERM", "dumb"), ("LANG", "en_US.UTF-8")]), true);
        assert!(!dumb.color && !dumb.alternate_screen && !dumb.cursor_positioning && !dumb.mouse);

        let piped = TerminalCapabilities::detect(env(&[("TERM", "xterm-256color")]), false);
        assert!(!piped.color && !piped.resize);
    }

    #[test]
    fn crossterm_events_become_typed_events() {
        let key = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);
        assert_eq!(convert(Event::Key(key)), Some(TuiEvent::key(key)));
        let mut release = key;
        release.kind = KeyEventKind::Release;
        assert_eq!(convert(Event::Key(release)), None);
        assert_eq!(
            convert(Event::Resize(80, 24)),
            Some(TuiEvent::Terminal(TerminalEvent::Resize(80, 24)))
        );
        assert_eq!(
            convert(Event::Paste("x".into())),
            Some(TuiEvent::Input(InputEvent::Paste("x".into())))
        );
        assert_eq!(
            convert(Event::FocusLost),
            Some(TuiEvent::Terminal(TerminalEvent::FocusLost))
        );
    }
}
