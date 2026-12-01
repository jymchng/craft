//! A real pseudo-terminal running one process, with a `vt100` emulator
//! reading its output.
//!
//! The process under test owns the slave side as its controlling terminal
//! (`setsid` + `TIOCSCTTY`, done by `portable-pty`), exactly like a process
//! started from a terminal emulator: raw mode, the alternate screen, signals
//! and window size are all real. The test reads the screen the emulator
//! reconstructs, types bytes into the master side and sends signals to the
//! process.
//!
//! Like a real terminal, the harness answers the queries a program may send
//! while starting: the primary device attributes (`CSI c`), the cursor
//! position (`CSI 6 n`) and, when [`Terminal::spawn`] is asked to emulate the
//! kitty keyboard protocol, its flags query (`CSI ? u`). A terminal that
//! never answers would make crossterm wait for its timeout instead.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

/// Keys as a terminal sends them.
pub mod keys {
    /// Enter (carriage return).
    pub const ENTER: &str = "\r";
    /// Escape.
    pub const ESC: &str = "\x1b";
    /// Ctrl+C.
    pub const CTRL_C: &str = "\x03";
    /// Ctrl+Q.
    pub const CTRL_Q: &str = "\x11";
    /// Ctrl+S.
    pub const CTRL_S: &str = "\x13";
    /// Ctrl+T.
    pub const CTRL_T: &str = "\x14";
    /// Alt+A.
    pub const ALT_A: &str = "\x1ba";
    /// Arrow down.
    pub const DOWN: &str = "\x1b[B";
    /// Arrow up.
    pub const UP: &str = "\x1b[A";
    /// Arrow left.
    pub const LEFT: &str = "\x1b[D";
}

struct Shared {
    parser: vt100::Parser,
    raw: Vec<u8>,
    scanned: usize,
    eof: bool,
}

/// How the emulated terminal behaves.
#[derive(Debug, Clone, Copy)]
pub struct TerminalOptions {
    /// Rows.
    pub rows: u16,
    /// Columns.
    pub cols: u16,
    /// Answer the kitty keyboard query (the terminal "supports" it).
    pub kitty_keyboard: bool,
}

impl TerminalOptions {
    /// A terminal of `cols` x `rows` without the kitty keyboard protocol.
    #[must_use]
    pub const fn new(cols: u16, rows: u16) -> Self {
        Self {
            rows,
            cols,
            kitty_keyboard: false,
        }
    }
}

/// A process in a pseudo-terminal.
pub struct Terminal {
    master: Box<dyn MasterPty + Send>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Box<dyn Child + Send + Sync>,
    shared: Arc<Mutex<Shared>>,
    reader: Option<JoinHandle<()>>,
    pid: u32,
    name: String,
}

impl std::fmt::Debug for Terminal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Terminal")
            .field("name", &self.name)
            .field("pid", &self.pid)
            .finish_non_exhaustive()
    }
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Finds the first terminal query in `bytes` and the answer to it.
fn query(
    bytes: &[u8],
    options: TerminalOptions,
    cursor: (u16, u16),
) -> Option<(usize, usize, Vec<u8>)> {
    let patterns: [(&[u8], u8); 4] = [
        (b"\x1b[c", b'c'),
        (b"\x1b[0c", b'c'),
        (b"\x1b[6n", b'n'),
        (b"\x1b[?u", b'u'),
    ];
    let mut best: Option<(usize, usize, Vec<u8>)> = None;
    for (pattern, kind) in patterns {
        let Some(at) = bytes.windows(pattern.len()).position(|w| w == pattern) else {
            continue;
        };
        if best.as_ref().is_some_and(|(b, _, _)| *b <= at) {
            continue;
        }
        let answer = match kind {
            b'c' => b"\x1b[?62;22c".to_vec(),
            b'n' => format!("\x1b[{};{}R", cursor.0 + 1, cursor.1 + 1).into_bytes(),
            _ if options.kitty_keyboard => b"\x1b[?0u".to_vec(),
            _ => continue,
        };
        best = Some((at, pattern.len(), answer));
    }
    best
}

impl Terminal {
    /// Spawns `program args` in a new pseudo-terminal of the given size, with
    /// `env` added to the inherited environment, `remove` taken out of it,
    /// and `TERM=xterm-256color`, `LANG=C.UTF-8`.
    ///
    /// # Panics
    ///
    /// When the terminal or the process cannot be created.
    #[must_use]
    pub fn spawn(
        name: &str,
        program: &std::path::Path,
        args: &[&str],
        env: &[(String, std::ffi::OsString)],
        remove: &[String],
        cwd: &std::path::Path,
        options: TerminalOptions,
    ) -> Self {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: options.rows,
                cols: options.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap_or_else(|e| panic!("openpty: {e}"));
        let mut command = CommandBuilder::new(program);
        command.args(args);
        for key in remove {
            command.env_remove(key);
        }
        for key in [
            "COLORTERM",
            "TERM_PROGRAM",
            "KITTY_WINDOW_ID",
            "VTE_VERSION",
            "TMUX",
        ] {
            command.env_remove(key);
        }
        command.env("TERM", "xterm-256color");
        command.env("LANG", "C.UTF-8");
        command.env_remove("LC_ALL");
        command.env_remove("LC_CTYPE");
        for (key, value) in env {
            command.env(key, value);
        }
        command.cwd(cwd);
        let child = pair
            .slave
            .spawn_command(command)
            .unwrap_or_else(|e| panic!("spawn {name} in a pty: {e}"));
        // Only the child keeps the slave side open: its exit is then seen as
        // end of file on the master.
        drop(pair.slave);
        let pid = child.process_id().unwrap_or_default();
        let mut reader = pair
            .master
            .try_clone_reader()
            .unwrap_or_else(|e| panic!("pty reader: {e}"));
        let writer: Arc<Mutex<Box<dyn Write + Send>>> = Arc::new(Mutex::new(
            pair.master
                .take_writer()
                .unwrap_or_else(|e| panic!("pty writer: {e}")),
        ));
        let shared = Arc::new(Mutex::new(Shared {
            parser: vt100::Parser::new(
                std::num::NonZeroU16::new(options.rows.max(1)).unwrap_or(std::num::NonZeroU16::MIN),
                std::num::NonZeroU16::new(options.cols.max(1)).unwrap_or(std::num::NonZeroU16::MIN),
                0,
            ),
            raw: Vec::new(),
            scanned: 0,
            eof: false,
        }));
        let thread = {
            let shared = Arc::clone(&shared);
            let writer = Arc::clone(&writer);
            std::thread::Builder::new()
                .name(format!("pty-{name}"))
                .spawn(move || {
                    let mut buf = [0u8; 8192];
                    loop {
                        let n = match reader.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => n,
                        };
                        let mut answers = Vec::new();
                        {
                            let mut s = lock(&shared);
                            s.parser.process(&buf[..n]);
                            s.raw.extend_from_slice(&buf[..n]);
                            loop {
                                let cursor = s.parser.screen().cursor_position();
                                let start = s.scanned;
                                match query(&s.raw[start..], options, cursor) {
                                    Some((at, len, answer)) => {
                                        s.scanned = start + at + len;
                                        answers.push(answer);
                                    }
                                    None => {
                                        // Keep a possibly incomplete query.
                                        s.scanned = s.raw.len().saturating_sub(4).max(start);
                                        break;
                                    }
                                }
                            }
                        }
                        if !answers.is_empty() {
                            let mut w = writer
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            for answer in answers {
                                let _ = w.write_all(&answer);
                            }
                            let _ = w.flush();
                        }
                    }
                    lock(&shared).eof = true;
                })
                .unwrap_or_else(|e| panic!("pty reader thread: {e}"))
        };
        Self {
            master: pair.master,
            writer,
            child,
            shared,
            reader: Some(thread),
            pid,
            name: name.to_owned(),
        }
    }

    /// The process id.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Types `text` (raw bytes: use [`keys`] for special keys).
    ///
    /// # Panics
    ///
    /// When the terminal is gone.
    pub fn send(&self, text: &str) {
        let mut w = self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        w.write_all(text.as_bytes())
            .unwrap_or_else(|e| panic!("{}: write to pty: {e}", self.name));
        let _ = w.flush();
    }

    /// Types `text` one character at a time, like a person (a burst of bytes
    /// would arrive as one read and could be taken for a paste).
    pub fn type_text(&self, text: &str) {
        for c in text.chars() {
            self.send(c.encode_utf8(&mut [0; 4]));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The visible screen as text, one line per row.
    #[must_use]
    pub fn screen(&self) -> String {
        lock(&self.shared).parser.screen().contents()
    }

    /// Everything the process wrote, as lossy text (for failure messages).
    #[must_use]
    pub fn raw_output(&self) -> String {
        String::from_utf8_lossy(&lock(&self.shared).raw).into_owned()
    }

    /// Runs `f` on the emulator's screen.
    pub fn with_screen<T>(&self, f: impl FnOnce(&vt100::Screen) -> T) -> T {
        f(lock(&self.shared).parser.screen())
    }

    /// Waits until `done` accepts the screen text.
    ///
    /// # Panics
    ///
    /// After `timeout`, showing the screen.
    #[track_caller]
    pub fn wait_for(
        &self,
        what: &str,
        timeout: Duration,
        mut done: impl FnMut(&str) -> bool,
    ) -> String {
        let deadline = Instant::now() + timeout;
        loop {
            let screen = self.screen();
            if done(&screen) {
                return screen;
            }
            if Instant::now() >= deadline {
                panic!(
                    "{}: timed out after {timeout:?} waiting for {what}; screen:\n{}\n{}",
                    self.name,
                    frame(&screen),
                    self.exit_note()
                );
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Waits until the screen contains `needle`.
    #[track_caller]
    pub fn wait_for_text(&self, needle: &str, timeout: Duration) -> String {
        self.wait_for(&format!("`{needle}`"), timeout, |s| s.contains(needle))
    }

    /// Waits until the raw output (everything written, not only what is
    /// still on screen) contains `needle`.
    ///
    /// # Panics
    ///
    /// After `timeout`, showing the screen.
    #[track_caller]
    pub fn wait_for_output(&self, needle: &str, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while !self.raw_output().contains(needle) {
            if Instant::now() >= deadline {
                panic!(
                    "{}: timed out after {timeout:?} waiting for `{needle}` in the output; screen:\n{}\n{}",
                    self.name,
                    frame(&self.screen()),
                    self.exit_note()
                );
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn exit_note(&self) -> String {
        if lock(&self.shared).eof {
            "(the process closed the terminal)".to_owned()
        } else {
            String::new()
        }
    }

    /// Sends `signal` to the process.
    ///
    /// # Panics
    ///
    /// When the signal cannot be delivered.
    pub fn signal(&self, signal: nix::sys::signal::Signal) {
        let pid = i32::try_from(self.pid).unwrap_or_else(|e| panic!("pid: {e}"));
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), signal)
            .unwrap_or_else(|e| panic!("{}: kill {signal}: {e}", self.name));
    }

    /// Waits for the process to exit and for its output to be read.
    /// Returns the exit code (`None` when killed by a signal).
    ///
    /// # Panics
    ///
    /// When it does not exit within `timeout`.
    #[track_caller]
    pub fn wait_exit(&mut self, timeout: Duration) -> Option<u32> {
        let deadline = Instant::now() + timeout;
        let status = loop {
            match self.child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Ok(None) => panic!(
                    "{}: did not exit within {timeout:?}; screen:\n{}",
                    self.name,
                    frame(&self.screen())
                ),
                Err(e) => panic!("{}: wait: {e}", self.name),
            }
        };
        // The reader ends at end of file, once the output is drained.
        let drain = Instant::now() + Duration::from_secs(5);
        while !lock(&self.shared).eof && Instant::now() < drain {
            std::thread::sleep(Duration::from_millis(10));
        }
        if lock(&self.shared).eof
            && let Some(reader) = self.reader.take()
        {
            let _ = reader.join();
        }
        if status.signal().is_some() {
            None
        } else {
            Some(status.exit_code())
        }
    }

    /// The terminal modes of the pty as the process left them:
    /// `(canonical, echo)`. Both are true for a cooked (restored) terminal
    /// and false in raw mode.
    #[must_use]
    pub fn line_discipline(&self) -> Option<(bool, bool)> {
        use nix::sys::termios::LocalFlags;
        let termios = self.master.get_termios()?;
        let bits = termios.local_flags.bits();
        Some((
            bits & LocalFlags::ICANON.bits() != 0,
            bits & LocalFlags::ECHO.bits() != 0,
        ))
    }

    /// Asserts that the terminal was handed back in the state it was given:
    /// cooked mode with echo, main screen, visible cursor, no mouse
    /// reporting, no bracketed paste.
    ///
    /// # Panics
    ///
    /// When any of these is not the case.
    #[track_caller]
    pub fn assert_restored(&self) {
        let (alternate, hidden, mouse, paste) = self.with_screen(|s| {
            (
                s.alternate_screen(),
                s.hide_cursor(),
                s.mouse_protocol_mode(),
                s.bracketed_paste(),
            )
        });
        assert!(!alternate, "{}: still on the alternate screen", self.name);
        assert!(!hidden, "{}: the cursor is still hidden", self.name);
        assert_eq!(
            mouse,
            vt100::MouseProtocolMode::None,
            "{}: mouse reporting is still on",
            self.name
        );
        assert!(!paste, "{}: bracketed paste is still on", self.name);
        assert_eq!(
            self.line_discipline(),
            Some((true, true)),
            "{}: the terminal was left in raw mode",
            self.name
        );
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// `screen` framed for a failure message.
#[must_use]
pub fn frame(screen: &str) -> String {
    let mut out = String::from("+--------\n");
    for line in screen.lines() {
        out.push('|');
        out.push_str(line);
        out.push('\n');
    }
    out.push_str("+--------");
    out
}
