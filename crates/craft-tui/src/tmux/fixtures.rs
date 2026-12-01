//! An in-memory tmux for unit tests.
//!
//! [`FakeTmux`] implements [`TmuxExec`] by interpreting the argument vectors
//! this module produces against a small model of a tmux server: sessions,
//! windows, panes, scoped options with tmux's inheritance, identifiers that
//! restart from zero when the "server" restarts. It expands `-F` formats, so
//! the real format strings and the real parser are exercised.
//!
//! It is deliberately strict: an unknown command, an unknown flag or a
//! global option (`-g`) is an immediate test failure, which keeps the fake
//! from hiding argument-construction mistakes. Behaviour that matters was
//! copied from tmux 3.6 (diagnostics, `kill` cascades, `remain-on-exit`).
//! The integration tests in `tests/tmux_real.rs` prove the same operations
//! against a real server.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use super::client::{ClientConfig, TmuxClient};
use super::error::{TmuxError, classify_failure};
use super::exec::{SocketSelector, TmuxExec, TmuxInvocation, TmuxOutput};
use super::format::Separators;
use super::ids::{PaneId, SessionId, WindowId};

#[derive(Debug, Clone)]
struct Session {
    id: u32,
    name: String,
    options: BTreeMap<String, String>,
    attached: u32,
    active_window: u32,
}

#[derive(Debug, Clone)]
struct Window {
    id: u32,
    session: u32,
    index: u32,
    name: String,
    options: BTreeMap<String, String>,
    active_pane: u32,
    layout: String,
}

#[derive(Debug, Clone)]
struct Pane {
    id: u32,
    window: u32,
    options: BTreeMap<String, String>,
    command: Vec<String>,
    path: String,
    dead: Option<(Option<i32>, Option<i32>)>,
    screen: String,
    typed: String,
    width: u32,
    height: u32,
}

#[derive(Debug)]
struct State {
    running: bool,
    pid: u32,
    start_time: i64,
    socket_path: String,
    next_session: u32,
    next_window: u32,
    next_pane: u32,
    sessions: Vec<Session>,
    windows: Vec<Window>,
    panes: Vec<Pane>,
    server_options: BTreeMap<String, String>,
    log: Vec<Vec<String>>,
    invocations: usize,
    fail_next: VecDeque<(String, String)>,
    reply_next: VecDeque<(String, String)>,
    hang: Vec<String>,
    focus_changes: u32,
    version: String,
}

/// The in-memory tmux server. Cloning shares the server.
#[derive(Debug, Clone)]
pub struct FakeTmux {
    state: Arc<Mutex<State>>,
}

fn defaults() -> HashMap<&'static str, &'static str> {
    HashMap::from([
        ("status-left", "[#{session_name}] "),
        ("history-limit", "2000"),
        ("renumber-windows", "off"),
        ("remain-on-exit", "off"),
    ])
}

struct Parsed {
    flags: HashMap<char, Option<String>>,
    rest: Vec<String>,
}

impl Parsed {
    fn has(&self, flag: char) -> bool {
        self.flags.contains_key(&flag)
    }

    fn value(&self, flag: char) -> Option<&str> {
        self.flags.get(&flag).and_then(|v| v.as_deref())
    }
}

fn parse(command: &[String], booleans: &str, valued: &str) -> Parsed {
    let name = &command[0];
    let mut flags = HashMap::new();
    let mut rest = Vec::new();
    let mut index = 1;
    while index < command.len() {
        let arg = &command[index];
        if arg == "--" {
            rest.extend(command[index + 1..].iter().cloned());
            break;
        }
        if !arg.starts_with('-') || arg.len() < 2 {
            rest.extend(command[index..].iter().cloned());
            break;
        }
        let mut chars = arg[1..].chars();
        while let Some(flag) = chars.next() {
            if valued.contains(flag) {
                let inline: String = chars.by_ref().collect();
                let value = if inline.is_empty() {
                    index += 1;
                    command
                        .get(index)
                        .unwrap_or_else(|| panic!("{name}: -{flag} needs a value"))
                        .clone()
                } else {
                    inline
                };
                flags.insert(flag, Some(value));
            } else if booleans.contains(flag) {
                flags.insert(flag, None);
            } else {
                panic!("fake tmux: `{name}` got unknown flag -{flag} in {command:?}");
            }
        }
        index += 1;
    }
    Parsed { flags, rest }
}

fn expand(format: &str, lookup: &dyn Fn(&str) -> String) -> String {
    let mut out = String::new();
    let mut rest = format;
    while let Some(start) = rest.find("#{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after.find('}').expect("unterminated format");
        out.push_str(&lookup(&after[..end]));
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

type Outcome = Result<String, String>;

impl State {
    fn new() -> Self {
        Self {
            running: false,
            pid: 4000,
            start_time: 1_796_000_000,
            socket_path: "/tmp/fake-tmux/craft-test".to_owned(),
            next_session: 0,
            next_window: 0,
            next_pane: 0,
            sessions: Vec::new(),
            windows: Vec::new(),
            panes: Vec::new(),
            server_options: BTreeMap::new(),
            log: Vec::new(),
            invocations: 0,
            fail_next: VecDeque::new(),
            reply_next: VecDeque::new(),
            hang: Vec::new(),
            focus_changes: 0,
            version: "tmux 3.6\n".to_owned(),
        }
    }

    fn no_server(&self) -> String {
        format!("no server running on {}", self.socket_path)
    }

    fn start_if_needed(&mut self) {
        if !self.running {
            self.running = true;
            self.pid += 1;
            self.start_time += 100;
            self.next_session = 0;
            self.next_window = 0;
            self.next_pane = 0;
            self.server_options.clear();
        }
    }

    fn stop_if_empty(&mut self) {
        if self.sessions.is_empty() {
            self.running = false;
            self.windows.clear();
            self.panes.clear();
        }
    }

    fn session_id(target: &str) -> Option<u32> {
        target.trim_end_matches(':').strip_prefix('$')?.parse().ok()
    }

    fn find_session(&self, target: Option<&str>) -> Result<u32, String> {
        let target = target.expect("a target is required");
        Self::session_id(target)
            .filter(|id| self.sessions.iter().any(|s| s.id == *id))
            .ok_or_else(|| format!("can't find session: {}", target.trim_end_matches(':')))
    }

    fn find_window(&self, target: Option<&str>) -> Result<u32, String> {
        let target = target.expect("a target is required");
        target
            .strip_prefix('@')
            .and_then(|n| n.parse().ok())
            .filter(|id| self.windows.iter().any(|w| w.id == *id))
            .ok_or_else(|| format!("can't find window: {target}"))
    }

    fn find_pane(&self, target: Option<&str>) -> Result<u32, String> {
        let target = target.expect("a target is required");
        target
            .strip_prefix('%')
            .and_then(|n| n.parse().ok())
            .filter(|id| self.panes.iter().any(|p| p.id == *id))
            .ok_or_else(|| format!("can't find pane: {target}"))
    }

    fn session(&self, id: u32) -> &Session {
        self.sessions.iter().find(|s| s.id == id).unwrap()
    }

    fn window(&self, id: u32) -> &Window {
        self.windows.iter().find(|w| w.id == id).unwrap()
    }

    fn pane(&self, id: u32) -> &Pane {
        self.panes.iter().find(|p| p.id == id).unwrap()
    }

    fn pane_mut(&mut self, id: u32) -> &mut Pane {
        self.panes.iter_mut().find(|p| p.id == id).unwrap()
    }

    fn user_option(&self, name: &str, s: u32, w: Option<u32>, p: Option<u32>) -> String {
        // tmux's lookup order for a format: server, pane, window, session.
        self.server_options
            .get(name)
            .or_else(|| p.and_then(|p| self.pane(p).options.get(name)))
            .or_else(|| w.and_then(|w| self.window(w).options.get(name)))
            .or_else(|| self.session(s).options.get(name))
            .cloned()
            .unwrap_or_default()
    }

    fn variable(&self, name: &str, s: u32, w: Option<u32>, p: Option<u32>) -> String {
        if name.starts_with('@') {
            return self.user_option(name, s, w, p);
        }
        let session = self.session(s);
        let flag = |on: bool| if on { "1" } else { "0" }.to_owned();
        match name {
            "pid" => return self.pid.to_string(),
            "start_time" => return self.start_time.to_string(),
            "socket_path" => return self.socket_path.clone(),
            "session_id" => return format!("${s}"),
            "session_name" => return session.name.clone(),
            "session_attached" => return session.attached.to_string(),
            "session_created" => return (self.start_time + 1).to_string(),
            "session_windows" => {
                return self
                    .windows
                    .iter()
                    .filter(|w| w.session == s)
                    .count()
                    .to_string();
            }
            _ => {}
        }
        let window = self.window(w.unwrap_or_else(|| panic!("`{name}` needs a window")));
        match name {
            "window_id" => return format!("@{}", window.id),
            "window_index" => return window.index.to_string(),
            "window_name" => return window.name.clone(),
            "window_layout" => return window.layout.clone(),
            "window_active" => return flag(session.active_window == window.id),
            "window_panes" => {
                return self
                    .panes
                    .iter()
                    .filter(|p| p.window == window.id)
                    .count()
                    .to_string();
            }
            _ => {}
        }
        let pane = self.pane(p.unwrap_or_else(|| panic!("`{name}` needs a pane")));
        match name {
            "pane_id" => format!("%{}", pane.id),
            "pane_index" => self
                .panes
                .iter()
                .filter(|other| other.window == pane.window)
                .position(|other| other.id == pane.id)
                .unwrap()
                .to_string(),
            "pane_active" => flag(window.active_pane == pane.id),
            "pane_width" => pane.width.to_string(),
            "pane_height" => pane.height.to_string(),
            "pane_pid" => {
                if pane.dead.is_some() {
                    String::new()
                } else {
                    (10_000 + pane.id).to_string()
                }
            }
            "pane_dead" => flag(pane.dead.is_some()),
            "pane_dead_status" => pane
                .dead
                .and_then(|(status, _)| status)
                .map(|s| s.to_string())
                .unwrap_or_default(),
            "pane_dead_signal" => pane
                .dead
                .and_then(|(_, signal)| signal)
                .map(|s| s.to_string())
                .unwrap_or_default(),
            "pane_current_command" => pane
                .command
                .first()
                .cloned()
                .unwrap_or_else(|| "bash".into()),
            "pane_current_path" => pane.path.clone(),
            other => panic!("fake tmux: unknown format variable `{other}`"),
        }
    }

    fn print_sessions(&self, format: &str) -> String {
        self.sessions
            .iter()
            .map(|s| expand(format, &|name| self.variable(name, s.id, None, None)) + "\n")
            .collect()
    }

    fn print_windows(&self, format: &str, session: Option<u32>) -> String {
        self.windows
            .iter()
            .filter(|w| session.is_none_or(|s| w.session == s))
            .map(|w| {
                expand(format, &|name| {
                    self.variable(name, w.session, Some(w.id), None)
                }) + "\n"
            })
            .collect()
    }

    fn print_panes(&self, format: &str, keep: &dyn Fn(&Pane) -> bool) -> String {
        self.panes
            .iter()
            .filter(|p| keep(p))
            .map(|p| {
                let session = self.window(p.window).session;
                expand(format, &|name| {
                    self.variable(name, session, Some(p.window), Some(p.id))
                }) + "\n"
            })
            .collect()
    }

    fn add_window(&mut self, session: u32, name: Option<&str>, parsed: &Parsed) -> (u32, u32) {
        let id = self.next_window;
        self.next_window += 1;
        let index = self
            .windows
            .iter()
            .filter(|w| w.session == session)
            .map(|w| w.index + 1)
            .max()
            .unwrap_or(0);
        self.windows.push(Window {
            id,
            session,
            index,
            name: name.map_or_else(|| "bash".to_owned(), ToOwned::to_owned),
            options: BTreeMap::new(),
            active_pane: 0,
            layout: "b25f,120x40,0,0,0".to_owned(),
        });
        let pane = self.add_pane(id, parsed);
        self.windows
            .iter_mut()
            .find(|w| w.id == id)
            .unwrap()
            .active_pane = pane;
        (id, pane)
    }

    fn add_pane(&mut self, window: u32, parsed: &Parsed) -> u32 {
        let id = self.next_pane;
        self.next_pane += 1;
        self.panes.push(Pane {
            id,
            window,
            options: BTreeMap::new(),
            command: parsed.rest.clone(),
            // tmux expands `-c` as a format: `##` is a literal `#`.
            path: parsed.value('c').unwrap_or("/").replace("##", "#"),
            dead: None,
            screen: String::new(),
            typed: String::new(),
            width: 120,
            height: 40,
        });
        id
    }

    fn created(&self, parsed: &Parsed, session: u32, window: u32, pane: u32) -> String {
        assert!(parsed.has('P'), "creating commands must print the new ids");
        expand(parsed.value('F').expect("-F"), &|name| {
            self.variable(name, session, Some(window), Some(pane))
        }) + "\n"
    }

    fn remove_pane(&mut self, pane: u32) {
        let window = self.pane(pane).window;
        self.panes.retain(|p| p.id != pane);
        if self.panes.iter().any(|p| p.window == window) {
            let first = self.panes.iter().find(|p| p.window == window).unwrap().id;
            let w = self.windows.iter_mut().find(|w| w.id == window).unwrap();
            if w.active_pane == pane {
                w.active_pane = first;
            }
        } else {
            self.remove_window(window);
        }
    }

    fn remove_window(&mut self, window: u32) {
        let session = self.window(window).session;
        self.windows.retain(|w| w.id != window);
        self.panes.retain(|p| p.window != window);
        if let Some(first) = self
            .windows
            .iter()
            .find(|w| w.session == session)
            .map(|w| w.id)
        {
            let s = self.sessions.iter_mut().find(|s| s.id == session).unwrap();
            if s.active_window == window {
                s.active_window = first;
            }
        } else {
            self.remove_session(session);
        }
    }

    fn remove_session(&mut self, session: u32) {
        let windows: Vec<u32> = self
            .windows
            .iter()
            .filter(|w| w.session == session)
            .map(|w| w.id)
            .collect();
        self.panes.retain(|p| !windows.contains(&p.window));
        self.windows.retain(|w| w.session != session);
        self.sessions.retain(|s| s.id != session);
        self.stop_if_empty();
    }

    fn options_of(&mut self, parsed: &Parsed) -> Result<&mut BTreeMap<String, String>, String> {
        assert!(!parsed.has('g'), "global options must never be touched");
        assert!(!parsed.has('s'), "server options must never be touched");
        let target = parsed.value('t');
        if parsed.has('p') {
            let id = self
                .find_pane(target)
                .map_err(|_| format!("no such pane: {}", target.unwrap_or("")))?;
            Ok(&mut self.pane_mut(id).options)
        } else if parsed.has('w') {
            let id = self.find_window(target)?;
            Ok(&mut self
                .windows
                .iter_mut()
                .find(|w| w.id == id)
                .unwrap()
                .options)
        } else {
            let id = self.find_session(target)?;
            Ok(&mut self
                .sessions
                .iter_mut()
                .find(|s| s.id == id)
                .unwrap()
                .options)
        }
    }

    fn effective(&self, parsed: &Parsed, name: &str) -> Option<String> {
        let target = parsed.value('t');
        let chain: Vec<&BTreeMap<String, String>> = if parsed.has('p') {
            let pane = self.pane(self.find_pane(target).ok()?);
            vec![&pane.options, &self.window(pane.window).options]
        } else if parsed.has('w') {
            vec![&self.window(self.find_window(target).ok()?).options]
        } else {
            vec![&self.session(self.find_session(target).ok()?).options]
        };
        chain
            .into_iter()
            .find_map(|options| options.get(name).cloned())
            .or_else(|| defaults().get(name).map(ToString::to_string))
    }

    #[allow(clippy::too_many_lines)]
    fn execute(&mut self, command: &[String]) -> Outcome {
        let name = command[0].as_str();
        if name == "-V" {
            return Ok(self.version.clone());
        }
        if name == "new-session" {
            let parsed = parse(command, "dP", "snxycF");
            assert!(parsed.has('d'), "sessions must be created detached");
            let session_name = parsed.value('s').expect("-s").to_owned();
            if self.running && self.sessions.iter().any(|s| s.name == session_name) {
                return Err(format!("duplicate session: {session_name}"));
            }
            self.start_if_needed();
            let id = self.next_session;
            self.next_session += 1;
            self.sessions.push(Session {
                id,
                name: session_name,
                options: BTreeMap::new(),
                attached: 0,
                active_window: 0,
            });
            let (window, pane) = self.add_window(id, parsed.value('n'), &parsed);
            self.sessions
                .iter_mut()
                .find(|s| s.id == id)
                .unwrap()
                .active_window = window;
            return Ok(self.created(&parsed, id, window, pane));
        }
        if !self.running {
            return Err(self.no_server());
        }
        match name {
            "list-sessions" => {
                let parsed = parse(command, "", "F");
                Ok(self.print_sessions(parsed.value('F').expect("-F")))
            }
            "list-windows" => {
                let parsed = parse(command, "a", "tF");
                let session = if parsed.has('a') {
                    None
                } else {
                    Some(self.find_session(parsed.value('t'))?)
                };
                Ok(self.print_windows(parsed.value('F').expect("-F"), session))
            }
            "list-panes" => {
                let parsed = parse(command, "as", "tF");
                let format = parsed.value('F').expect("-F");
                if parsed.has('a') {
                    Ok(self.print_panes(format, &|_| true))
                } else if parsed.has('s') {
                    let session = self.find_session(parsed.value('t'))?;
                    let windows: Vec<u32> = self
                        .windows
                        .iter()
                        .filter(|w| w.session == session)
                        .map(|w| w.id)
                        .collect();
                    Ok(self.print_panes(format, &|p| windows.contains(&p.window)))
                } else {
                    let window = self.find_window(parsed.value('t'))?;
                    Ok(self.print_panes(format, &|p| p.window == window))
                }
            }
            "new-window" => {
                let parsed = parse(command, "dP", "tncF");
                let target = parsed.value('t').expect("-t");
                assert!(target.ends_with(':'), "new-window must target `$n:`");
                let session = self.find_session(Some(target))?;
                let (window, pane) = self.add_window(session, parsed.value('n'), &parsed);
                if !parsed.has('d') {
                    self.focus_changes += 1;
                    self.sessions
                        .iter_mut()
                        .find(|s| s.id == session)
                        .unwrap()
                        .active_window = window;
                }
                Ok(self.created(&parsed, session, window, pane))
            }
            "split-window" => {
                let parsed = parse(command, "dhvP", "tlpcF");
                let target = self.find_pane(parsed.value('t'))?;
                let window = self.pane(target).window;
                let session = self.window(window).session;
                let pane = self.add_pane(window, &parsed);
                if !parsed.has('d') {
                    self.focus_changes += 1;
                    self.windows
                        .iter_mut()
                        .find(|w| w.id == window)
                        .unwrap()
                        .active_pane = pane;
                }
                Ok(self.created(&parsed, session, window, pane))
            }
            "respawn-pane" => {
                let parsed = parse(command, "k", "tc");
                let pane = self.find_pane(parsed.value('t'))?;
                assert!(!parsed.rest.is_empty(), "respawn needs a program");
                let pane = self.pane_mut(pane);
                pane.command.clone_from(&parsed.rest);
                pane.dead = None;
                Ok(String::new())
            }
            "rename-window" => {
                let parsed = parse(command, "", "t");
                let window = self.find_window(parsed.value('t'))?;
                assert_eq!(parsed.rest.len(), 1, "rename-window takes one name");
                self.windows
                    .iter_mut()
                    .find(|w| w.id == window)
                    .unwrap()
                    .name = parsed.rest[0].clone();
                Ok(String::new())
            }
            "select-window" => {
                let parsed = parse(command, "", "t");
                let window = self.find_window(parsed.value('t'))?;
                let session = self.window(window).session;
                self.focus_changes += 1;
                self.sessions
                    .iter_mut()
                    .find(|s| s.id == session)
                    .unwrap()
                    .active_window = window;
                Ok(String::new())
            }
            "select-pane" => {
                let parsed = parse(command, "", "t");
                let pane = self.find_pane(parsed.value('t'))?;
                let window = self.pane(pane).window;
                self.focus_changes += 1;
                self.windows
                    .iter_mut()
                    .find(|w| w.id == window)
                    .unwrap()
                    .active_pane = pane;
                Ok(String::new())
            }
            "select-layout" => {
                let parsed = parse(command, "", "t");
                let window = self.find_window(parsed.value('t'))?;
                self.windows
                    .iter_mut()
                    .find(|w| w.id == window)
                    .unwrap()
                    .layout = parsed.rest[0].clone();
                Ok(String::new())
            }
            "resize-pane" => {
                let parsed = parse(command, "", "txyLRUD");
                let id = self.find_pane(parsed.value('t'))?;
                let pane = self.pane_mut(id);
                if let Some(x) = parsed.value('x') {
                    pane.width = x.parse().unwrap();
                }
                if let Some(y) = parsed.value('y') {
                    pane.height = y.parse().unwrap();
                }
                Ok(String::new())
            }
            "send-keys" => {
                let parsed = parse(command, "l", "t");
                let id = self.find_pane(parsed.value('t'))?;
                let literal = parsed.has('l');
                let pane = self.pane_mut(id);
                for item in &parsed.rest {
                    if literal {
                        pane.typed.push_str(item);
                    } else {
                        pane.typed.push_str(&format!("<{item}>"));
                    }
                }
                Ok(String::new())
            }
            "capture-pane" => {
                let parsed = parse(command, "peJ", "tSE");
                assert!(parsed.has('p'), "captures must print");
                let pane = self.find_pane(parsed.value('t'))?;
                Ok(self.pane(pane).screen.clone())
            }
            "kill-pane" => {
                let parsed = parse(command, "", "t");
                let pane = self.find_pane(parsed.value('t'))?;
                self.remove_pane(pane);
                Ok(String::new())
            }
            "kill-window" => {
                let parsed = parse(command, "", "t");
                let window = self.find_window(parsed.value('t'))?;
                self.remove_window(window);
                Ok(String::new())
            }
            "kill-session" => {
                let parsed = parse(command, "", "t");
                let session = self.find_session(parsed.value('t'))?;
                self.remove_session(session);
                Ok(String::new())
            }
            "set-option" => {
                let parsed = parse(command, "wpugs", "t");
                let option = parsed.rest.first().expect("option name").clone();
                if !option.starts_with('@') && !defaults().contains_key(option.as_str()) {
                    return Err(format!("invalid option: {option}"));
                }
                let unset = parsed.has('u');
                let value = parsed.rest.get(1).cloned();
                let options = self.options_of(&parsed)?;
                if unset {
                    options.remove(&option);
                } else {
                    options.insert(option, value.expect("option value"));
                }
                Ok(String::new())
            }
            "show-options" => {
                let parsed = parse(command, "wpAvqgs", "t");
                assert!(parsed.has('v'), "only value output is parsed");
                let option = parsed.rest.first().expect("option name").clone();
                let inherited = parsed.has('A');
                let known = option.starts_with('@') || defaults().contains_key(option.as_str());
                if !known {
                    return Err(format!("invalid option: {option}"));
                }
                let effective = self.effective(&parsed, &option);
                let local = self.options_of(&parsed)?.get(&option).cloned();
                let value = if inherited { effective } else { local };
                match value {
                    Some(value) => Ok(format!("{value}\n")),
                    None if option.starts_with('@') => Err(format!("invalid option: {option}")),
                    None => Ok(String::new()),
                }
            }
            "list-clients" => {
                let parsed = parse(command, "", "tF");
                let session = self.find_session(parsed.value('t'))?;
                Ok("777\n".repeat(self.session(session).attached as usize))
            }
            "detach-client" => {
                let parsed = parse(command, "", "s");
                let session = self.find_session(parsed.value('s'))?;
                let session = self.sessions.iter_mut().find(|s| s.id == session).unwrap();
                if session.attached == 0 {
                    return Err("no current client".to_owned());
                }
                session.attached = 0;
                Ok(String::new())
            }
            other => panic!("fake tmux: unsupported command `{other}` in {command:?}"),
        }
    }
}

/// Splits the arguments after the global flags into tmux commands, undoing
/// the trailing-`;` escaping exactly as tmux does.
fn split_commands(argv: &[String]) -> Vec<Vec<String>> {
    let mut index = 0;
    assert_eq!(argv.first().map(String::as_str), Some("-u"), "{argv:?}");
    index += 1;
    while let Some(flag) = argv.get(index) {
        if flag == "-f" || flag == "-L" || flag == "-S" {
            index += 2;
        } else {
            break;
        }
    }
    let mut commands = vec![Vec::new()];
    for arg in &argv[index..] {
        let current = commands.last_mut().unwrap();
        match arg.strip_suffix(';') {
            Some(head) if head.ends_with('\\') => {
                current.push(format!("{};", &head[..head.len() - 1]));
            }
            Some(head) => {
                if !head.is_empty() {
                    current.push(head.to_owned());
                }
                commands.push(Vec::new());
            }
            None => current.push(arg.clone()),
        }
    }
    commands.retain(|command| !command.is_empty());
    commands
}

impl Default for FakeTmux {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeTmux {
    /// A fake with no server running.
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(State::new())),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// The executor handle for a client.
    pub fn exec(&self) -> Arc<Self> {
        Arc::new(self.clone())
    }

    /// Every tmux command executed so far (global flags removed).
    pub fn commands(&self) -> Vec<Vec<String>> {
        self.lock().log.clone()
    }

    /// The most recent command.
    pub fn last_command(&self) -> Vec<String> {
        self.lock().log.last().cloned().unwrap_or_default()
    }

    /// Number of processes that would have been started.
    pub fn invocations(&self) -> usize {
        self.lock().invocations
    }

    /// Commands whose name is `name`.
    pub fn commands_named(&self, name: &str) -> Vec<Vec<String>> {
        self.commands()
            .into_iter()
            .filter(|c| c[0] == name)
            .collect()
    }

    /// How often the active window or pane was changed.
    pub fn focus_changes(&self) -> u32 {
        self.lock().focus_changes
    }

    /// Makes the next command named `operation` fail with `stderr`.
    pub fn fail_next(&self, operation: &str, stderr: &str) {
        self.lock()
            .fail_next
            .push_back((operation.to_owned(), stderr.to_owned()));
    }

    /// Makes the next command named `operation` print `stdout` instead of
    /// doing anything.
    pub fn reply_next(&self, operation: &str, stdout: &str) {
        self.lock()
            .reply_next
            .push_back((operation.to_owned(), stdout.to_owned()));
    }

    /// Makes every command named `operation` hang until timeout or
    /// cancellation.
    pub fn hang_on(&self, operation: &str) {
        self.lock().hang.push(operation.to_owned());
    }

    /// Reports a different `tmux -V`.
    pub fn set_version(&self, output: &str) {
        self.lock().version = output.to_owned();
    }

    /// The program of `pane` exits with `status`. With `remain-on-exit` the
    /// pane stays, dead; otherwise it closes like in tmux.
    pub fn exit_pane(&self, pane: PaneId, status: i32) {
        let mut state = self.lock();
        let id = pane.number();
        let window = state.pane(id).window;
        let remain = state
            .pane(id)
            .options
            .get("remain-on-exit")
            .or_else(|| state.window(window).options.get("remain-on-exit"))
            .is_some_and(|value| value == "on");
        if remain {
            state.pane_mut(id).dead = Some((Some(status), None));
        } else {
            state.remove_pane(id);
        }
    }

    /// Sets what `capture-pane` returns for `pane`.
    pub fn set_screen(&self, pane: PaneId, text: &str) {
        self.lock().pane_mut(pane.number()).screen = text.to_owned();
    }

    /// Everything typed into `pane` (`<Key>` for named keys).
    pub fn typed(&self, pane: PaneId) -> String {
        self.lock().pane(pane.number()).typed.clone()
    }

    /// Forgets what was typed into `pane`.
    pub fn clear_typed(&self, pane: PaneId) {
        self.lock().pane_mut(pane.number()).typed.clear();
    }

    /// The server dies and loses everything; the next `new-session` starts a
    /// new one with identifiers from zero.
    pub fn kill_server(&self) {
        let mut state = self.lock();
        state.running = false;
        state.sessions.clear();
        state.windows.clear();
        state.panes.clear();
    }

    /// The *user* creates a session (not through Craft).
    pub fn user_session(&self, name: &str) -> (SessionId, WindowId, PaneId) {
        let mut state = self.lock();
        state.start_if_needed();
        let id = state.next_session;
        state.next_session += 1;
        state.sessions.push(Session {
            id,
            name: name.to_owned(),
            options: BTreeMap::new(),
            attached: 1,
            active_window: 0,
        });
        let parsed = Parsed {
            flags: HashMap::new(),
            rest: Vec::new(),
        };
        let (window, pane) = state.add_window(id, Some("user"), &parsed);
        state
            .sessions
            .iter_mut()
            .find(|s| s.id == id)
            .unwrap()
            .active_window = window;
        (SessionId::new(id), WindowId::new(window), PaneId::new(pane))
    }

    /// The *user* creates a window in `session`.
    pub fn user_window(&self, session: SessionId) -> (WindowId, PaneId) {
        let parsed = Parsed {
            flags: HashMap::new(),
            rest: Vec::new(),
        };
        let (window, pane) = self
            .lock()
            .add_window(session.number(), Some("user"), &parsed);
        (WindowId::new(window), PaneId::new(pane))
    }

    /// The *user* splits `pane`.
    pub fn user_split(&self, pane: PaneId) -> PaneId {
        let mut state = self.lock();
        let window = state.pane(pane.number()).window;
        let parsed = Parsed {
            flags: HashMap::new(),
            rest: Vec::new(),
        };
        PaneId::new(state.add_pane(window, &parsed))
    }

    /// Sets an option directly on a pane, as a user or another program
    /// could.
    pub fn force_pane_option(&self, pane: PaneId, name: &str, value: &str) {
        self.lock()
            .pane_mut(pane.number())
            .options
            .insert(name.to_owned(), value.to_owned());
    }

    /// Sets an option directly on a window.
    pub fn force_window_option(&self, window: WindowId, name: &str, value: &str) {
        let mut state = self.lock();
        let window = state
            .windows
            .iter_mut()
            .find(|w| w.id == window.number())
            .unwrap();
        window.options.insert(name.to_owned(), value.to_owned());
    }

    /// Removes an option from a pane, as a user could with `set -pu`.
    pub fn remove_pane_option(&self, pane: PaneId, name: &str) {
        self.lock().pane_mut(pane.number()).options.remove(name);
    }

    /// Sets an option directly on a session.
    pub fn force_session_option(&self, session: SessionId, name: &str, value: &str) {
        let mut state = self.lock();
        let session = state
            .sessions
            .iter_mut()
            .find(|s| s.id == session.number())
            .unwrap();
        session.options.insert(name.to_owned(), value.to_owned());
    }

    /// Sets a server-scope user option (it overrides every other scope in
    /// formats).
    pub fn force_server_option(&self, name: &str, value: &str) {
        self.lock()
            .server_options
            .insert(name.to_owned(), value.to_owned());
    }

    /// Whether a server is running.
    pub fn is_running(&self) -> bool {
        self.lock().running
    }

    /// Identifiers of all panes.
    pub fn pane_ids(&self) -> Vec<PaneId> {
        self.lock()
            .panes
            .iter()
            .map(|p| PaneId::new(p.id))
            .collect()
    }

    /// Identifiers of all sessions.
    pub fn session_ids(&self) -> Vec<SessionId> {
        self.lock()
            .sessions
            .iter()
            .map(|s| SessionId::new(s.id))
            .collect()
    }

    /// Name of a window.
    pub fn window_name(&self, window: WindowId) -> String {
        self.lock().window(window.number()).name.clone()
    }

    /// Local options of a session.
    pub fn session_options(&self, session: SessionId) -> BTreeMap<String, String> {
        self.lock().session(session.number()).options.clone()
    }
}

impl TmuxExec for FakeTmux {
    async fn run(&self, invocation: TmuxInvocation) -> Result<TmuxOutput, TmuxError> {
        let argv = invocation.argv()?;
        let operation = invocation.operation().to_owned();
        let commands = split_commands(&argv);
        let hang = {
            let mut state = self.lock();
            state.invocations += 1;
            state.hang.contains(&operation)
        };
        if hang {
            tokio::select! {
                () = invocation.cancel.cancelled() => {
                    return Err(TmuxError::Cancelled { operation });
                }
                () = tokio::time::sleep(invocation.timeout) => {
                    return Err(TmuxError::Timeout { operation, after: invocation.timeout });
                }
            }
        }
        if invocation.cancel.is_cancelled() {
            return Err(TmuxError::Cancelled { operation });
        }
        let mut state = self.lock();
        let mut stdout = String::new();
        for command in commands {
            state.log.push(command.clone());
            let name = command[0].clone();
            if let Some(position) = state.fail_next.iter().position(|(op, _)| *op == name) {
                let (_, stderr) = state.fail_next.remove(position).unwrap();
                return Err(classify_failure(&operation, Some(1), &stderr));
            }
            if let Some(position) = state.reply_next.iter().position(|(op, _)| *op == name) {
                let (_, reply) = state.reply_next.remove(position).unwrap();
                stdout.push_str(&reply);
                continue;
            }
            match state.execute(&command) {
                Ok(printed) => stdout.push_str(&printed),
                Err(stderr) => return Err(classify_failure(&operation, Some(1), &stderr)),
            }
        }
        let mut truncated = false;
        if stdout.len() > invocation.max_stdout {
            let mut cut = invocation.max_stdout;
            while !stdout.is_char_boundary(cut) {
                cut -= 1;
            }
            stdout.truncate(cut);
            truncated = true;
        }
        Ok(TmuxOutput {
            status: Some(0),
            stdout,
            stderr: String::new(),
            stdout_truncated: truncated,
        })
    }
}

/// A client on the managed test socket with fixed separators (nonce `t`).
pub fn client_for(fake: &FakeTmux) -> TmuxClient<FakeTmux> {
    TmuxClient::new(
        fake.exec(),
        ClientConfig::new("tmux", SocketSelector::Named("craft-test".into())),
    )
    .with_separators(Separators::with_nonce("t"))
}

/// A client on the user's default socket.
pub fn user_client_for(fake: &FakeTmux) -> TmuxClient<FakeTmux> {
    TmuxClient::new(
        fake.exec(),
        ClientConfig::new("tmux", SocketSelector::Default),
    )
    .with_separators(Separators::with_nonce("t"))
}
