//! `-F` format strings and the delimiter-safe parser for their output.
//!
//! tmux output is untrusted: session and window names, working directories
//! and command names are chosen by users and by programs running in panes
//! (a program can retitle things with escape sequences). A fixed delimiter
//! such as `|` or a tab can therefore appear inside a field, and a newline
//! can appear inside a path.
//!
//! The parser does not rely on any character being absent. Each client
//! generates a random nonce and uses `~F<nonce>~` between fields and
//! `~R<nonce>~` at the end of each record. Content cannot contain the
//! separators unless it guessed the nonce, and if a record still has the
//! wrong number of fields the whole reply is rejected
//! ([`TmuxError::Parse`]): this module never guesses at malformed output.
//!
//! Format strings are built only from the constant field lists below and the
//! nonce; user-supplied text never becomes part of a format.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};

use super::error::TmuxError;
use super::ids::{PaneId, SessionId, WindowId, brief};

/// User option holding a Craft session's own identifier.
pub const TAG_SESSION: &str = "@craft-session-id";
/// User option holding a Craft window's own identifier.
pub const TAG_WINDOW: &str = "@craft-window-id";
/// User option holding a Craft pane's own identifier.
pub const TAG_PANE: &str = "@craft-pane-id";
/// User option holding the owner token of the Craft installation.
pub const TAG_OWNER: &str = "@craft-owner";
/// User option holding the stable hash of the Craft workspace (sessions).
pub const TAG_WORKSPACE: &str = "@craft-workspace";

const SESSION_FIELDS: [&str; 11] = [
    "session_id",
    "session_attached",
    "session_windows",
    "session_created",
    "pid",
    "start_time",
    TAG_SESSION,
    TAG_OWNER,
    TAG_WORKSPACE,
    "socket_path",
    "session_name",
];
const WINDOW_FIELDS: [&str; 9] = [
    "window_id",
    "session_id",
    "window_index",
    "window_active",
    "window_panes",
    TAG_WINDOW,
    TAG_OWNER,
    "window_layout",
    "window_name",
];
const PANE_FIELDS: [&str; 15] = [
    "pane_id",
    "window_id",
    "session_id",
    "pane_index",
    "pane_active",
    "pane_width",
    "pane_height",
    "pane_pid",
    "pane_dead",
    "pane_dead_status",
    "pane_dead_signal",
    TAG_PANE,
    TAG_OWNER,
    "pane_current_command",
    "pane_current_path",
];
const CREATED_FIELDS: [&str; 3] = ["session_id", "window_id", "pane_id"];

/// Per-client field and record separators.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Separators {
    field: String,
    record: String,
}

impl Separators {
    /// Separators with a fresh random nonce.
    #[must_use]
    pub fn random() -> Self {
        // `RandomState` is seeded from the operating system's entropy; two of
        // them give 128 bits without a dependency. The nonce only has to be
        // unpredictable to content that already exists in a tmux server.
        let a = RandomState::new().build_hasher().finish();
        let b = RandomState::new().build_hasher().finish();
        Self::with_nonce(&format!("{a:016x}{b:016x}"))
    }

    /// Separators with a fixed nonce (tests, reproducible argument vectors).
    /// Characters other than ASCII letters and digits are dropped.
    #[must_use]
    pub fn with_nonce(nonce: &str) -> Self {
        let nonce: String = nonce.chars().filter(char::is_ascii_alphanumeric).collect();
        Self {
            field: format!("~F{nonce}~"),
            record: format!("~R{nonce}~"),
        }
    }

    /// The field separator.
    #[must_use]
    pub fn field(&self) -> &str {
        &self.field
    }

    /// The record terminator (a newline follows it in tmux output).
    #[must_use]
    pub fn record(&self) -> &str {
        &self.record
    }

    fn format(&self, kind: char, fields: &[&str]) -> String {
        let mut out = String::from(kind);
        for field in fields {
            out.push_str(&self.field);
            out.push_str("#{");
            out.push_str(field);
            out.push('}');
        }
        out.push_str(&self.record);
        out
    }

    /// Format for one session per record.
    #[must_use]
    pub fn session_format(&self) -> String {
        self.format('S', &SESSION_FIELDS)
    }

    /// Format for one window per record.
    #[must_use]
    pub fn window_format(&self) -> String {
        self.format('W', &WINDOW_FIELDS)
    }

    /// Format for one pane per record.
    #[must_use]
    pub fn pane_format(&self) -> String {
        self.format('P', &PANE_FIELDS)
    }

    /// Format printed by creating commands (`-P -F`).
    #[must_use]
    pub fn created_format(&self) -> String {
        self.format('C', &CREATED_FIELDS)
    }
}

/// Identity of one tmux server process.
///
/// Object identifiers restart from zero in a new server, so an identifier is
/// trusted only together with the identity of the server that issued it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ServerIdentity {
    /// The server's socket path as tmux reports it.
    pub socket_path: String,
    /// Process id of the server.
    pub pid: u32,
    /// Start time of the server (seconds since the Unix epoch).
    pub start_time: i64,
}

/// The Craft tags read from one object.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Tags {
    /// Value of the object's own identifier tag (`@craft-session-id`,
    /// `@craft-window-id` or `@craft-pane-id`), if set. tmux user options
    /// inherit from session to window to pane, so a value alone proves
    /// nothing: it must equal the object's own identifier.
    pub own_id: Option<String>,
    /// Value of `@craft-owner` as the object sees it (possibly inherited).
    pub owner: Option<String>,
}

/// One session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    /// Identifier.
    pub id: SessionId,
    /// Name (untrusted text).
    pub name: String,
    /// Number of attached clients.
    pub attached: u32,
    /// Number of windows.
    pub windows: u32,
    /// Creation time (seconds since the Unix epoch), when tmux reports it.
    pub created: Option<i64>,
    /// Craft tags.
    pub tags: Tags,
    /// Value of `@craft-workspace`, if set.
    pub workspace_tag: Option<String>,
}

/// One window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    /// Identifier.
    pub id: WindowId,
    /// The session this record was listed under.
    pub session: SessionId,
    /// Index within the session.
    pub index: u32,
    /// Name (untrusted text).
    pub name: String,
    /// Whether it is the session's current window.
    pub active: bool,
    /// Number of panes.
    pub panes: u32,
    /// tmux layout description (untrusted text).
    pub layout: String,
    /// Craft tags.
    pub tags: Tags,
}

/// One pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneInfo {
    /// Identifier.
    pub id: PaneId,
    /// Containing window.
    pub window: WindowId,
    /// The session this record was listed under.
    pub session: SessionId,
    /// Index within the window.
    pub index: u32,
    /// Whether it is the window's active pane.
    pub active: bool,
    /// Width in cells.
    pub width: u32,
    /// Height in cells.
    pub height: u32,
    /// Process id of the pane's program, when it is running.
    pub pid: Option<u32>,
    /// The program has exited and the pane was kept (`remain-on-exit`).
    pub dead: bool,
    /// Exit status of the dead program.
    pub dead_status: Option<i32>,
    /// Signal that killed the dead program (tmux 3.3 and later).
    pub dead_signal: Option<i32>,
    /// Name of the foreground command (untrusted text).
    pub current_command: String,
    /// Working directory of the foreground process (untrusted text).
    pub current_path: String,
    /// Craft tags.
    pub tags: Tags,
}

/// Identifiers printed by a creating command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Created {
    /// The session the object is in (or the new session).
    pub session: SessionId,
    /// The window the object is in (or the new window).
    pub window: WindowId,
    /// The new pane.
    pub pane: PaneId,
}

/// Everything in one server at one moment, from a single tmux invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerSnapshot {
    /// Which server answered.
    pub server: ServerIdentity,
    /// All sessions.
    pub sessions: Vec<SessionInfo>,
    /// All windows (a window linked into two sessions appears twice).
    pub windows: Vec<WindowInfo>,
    /// All panes.
    pub panes: Vec<PaneInfo>,
}

impl ServerSnapshot {
    /// The session with this identifier.
    #[must_use]
    pub fn session(&self, id: SessionId) -> Option<&SessionInfo> {
        self.sessions.iter().find(|session| session.id == id)
    }

    /// The window with this identifier.
    #[must_use]
    pub fn window(&self, id: WindowId) -> Option<&WindowInfo> {
        self.windows.iter().find(|window| window.id == id)
    }

    /// The pane with this identifier.
    #[must_use]
    pub fn pane(&self, id: PaneId) -> Option<&PaneInfo> {
        self.panes.iter().find(|pane| pane.id == id)
    }

    /// Windows of one session.
    pub fn windows_of(&self, session: SessionId) -> impl Iterator<Item = &WindowInfo> {
        self.windows
            .iter()
            .filter(move |window| window.session == session)
    }

    /// Panes of one window.
    pub fn panes_of(&self, window: WindowId) -> impl Iterator<Item = &PaneInfo> {
        // A linked window lists its panes once per session; report each once.
        let mut seen = Vec::new();
        self.panes.iter().filter(move |pane| {
            if pane.window != window || seen.contains(&pane.id) {
                return false;
            }
            seen.push(pane.id);
            true
        })
    }
}

/// Splits `stdout` into records and fields, validating shape.
///
/// Every record must be terminated and must have exactly `fields` fields
/// after its one-character kind marker.
fn records<'a>(
    stdout: &'a str,
    separators: &Separators,
    context: &str,
) -> Result<Vec<(char, Vec<&'a str>)>, TmuxError> {
    let terminator = format!("{}\n", separators.record);
    let mut out = Vec::new();
    let mut rest = stdout;
    while !rest.is_empty() {
        let Some(end) = rest.find(&terminator) else {
            if rest.trim().is_empty() {
                break;
            }
            return Err(TmuxError::parse(
                context,
                format!("unterminated record `{}`", brief(rest)),
            ));
        };
        let record = &rest[..end];
        rest = &rest[end + terminator.len()..];
        let mut parts = record.split(separators.field.as_str());
        let kind = parts.next().unwrap_or("");
        let mut chars = kind.chars();
        let (Some(marker), None) = (chars.next(), chars.next()) else {
            return Err(TmuxError::parse(
                context,
                format!(
                    "record does not start with a kind marker: `{}`",
                    brief(record)
                ),
            ));
        };
        out.push((marker, parts.collect()));
    }
    Ok(out)
}

fn expect_fields<'a, 'b>(
    fields: &'b [&'a str],
    expected: usize,
    context: &str,
) -> Result<&'b [&'a str], TmuxError> {
    if fields.len() == expected {
        Ok(fields)
    } else {
        Err(TmuxError::parse(
            context,
            format!("expected {expected} fields, found {}", fields.len()),
        ))
    }
}

fn number<T: std::str::FromStr>(text: &str, what: &str, context: &str) -> Result<T, TmuxError> {
    if text.is_empty() || text.len() > 20 {
        return Err(TmuxError::parse(context, format!("{what} is missing")));
    }
    text.parse()
        .map_err(|_| TmuxError::parse(context, format!("{what} `{}` is not a number", brief(text))))
}

fn optional_number<T: std::str::FromStr>(
    text: &str,
    what: &str,
    context: &str,
) -> Result<Option<T>, TmuxError> {
    if text.is_empty() {
        Ok(None)
    } else {
        number(text, what, context).map(Some)
    }
}

fn flag(text: &str, what: &str, context: &str) -> Result<bool, TmuxError> {
    match text {
        "1" => Ok(true),
        "0" | "" => Ok(false),
        other => Err(TmuxError::parse(
            context,
            format!("{what} `{}` is not 0 or 1", brief(other)),
        )),
    }
}

fn optional_text(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_owned())
}

fn session_row(f: &[&str]) -> Result<(SessionInfo, ServerIdentity), TmuxError> {
    const C: &str = "session record";
    let f = expect_fields(f, SESSION_FIELDS.len(), C)?;
    let info = SessionInfo {
        id: f[0].parse()?,
        attached: number(f[1], "attached count", C)?,
        windows: number(f[2], "window count", C)?,
        created: optional_number(f[3], "creation time", C)?,
        tags: Tags {
            own_id: optional_text(f[6]),
            owner: optional_text(f[7]),
        },
        workspace_tag: optional_text(f[8]),
        name: f[10].to_owned(),
    };
    let server = ServerIdentity {
        pid: number(f[4], "server pid", C)?,
        start_time: number(f[5], "server start time", C)?,
        socket_path: f[9].to_owned(),
    };
    if server.socket_path.is_empty() {
        return Err(TmuxError::parse(C, "socket path is missing"));
    }
    Ok((info, server))
}

fn window_row(f: &[&str]) -> Result<WindowInfo, TmuxError> {
    const C: &str = "window record";
    let f = expect_fields(f, WINDOW_FIELDS.len(), C)?;
    Ok(WindowInfo {
        id: f[0].parse()?,
        session: f[1].parse()?,
        index: number(f[2], "window index", C)?,
        active: flag(f[3], "active flag", C)?,
        panes: number(f[4], "pane count", C)?,
        tags: Tags {
            own_id: optional_text(f[5]),
            owner: optional_text(f[6]),
        },
        layout: f[7].to_owned(),
        name: f[8].to_owned(),
    })
}

fn pane_row(f: &[&str]) -> Result<PaneInfo, TmuxError> {
    const C: &str = "pane record";
    let f = expect_fields(f, PANE_FIELDS.len(), C)?;
    Ok(PaneInfo {
        id: f[0].parse()?,
        window: f[1].parse()?,
        session: f[2].parse()?,
        index: number(f[3], "pane index", C)?,
        active: flag(f[4], "active flag", C)?,
        width: number(f[5], "width", C)?,
        height: number(f[6], "height", C)?,
        pid: optional_number(f[7], "pane pid", C)?,
        dead: flag(f[8], "dead flag", C)?,
        dead_status: optional_number(f[9], "exit status", C)?,
        dead_signal: optional_number(f[10], "exit signal", C)?,
        tags: Tags {
            own_id: optional_text(f[11]),
            owner: optional_text(f[12]),
        },
        current_command: f[13].to_owned(),
        current_path: f[14].to_owned(),
    })
}

fn unexpected_kind(kind: char, context: &str) -> TmuxError {
    TmuxError::parse(
        context,
        format!("unexpected record kind `{}`", brief(&kind.to_string())),
    )
}

/// Parses `list-sessions` output. Also returns the server identity (`None`
/// only for an empty list).
///
/// # Errors
/// [`TmuxError::Parse`] when the output is not exactly what was asked for.
pub fn parse_sessions(
    stdout: &str,
    separators: &Separators,
) -> Result<(Vec<SessionInfo>, Option<ServerIdentity>), TmuxError> {
    const C: &str = "list-sessions";
    let mut sessions = Vec::new();
    let mut server: Option<ServerIdentity> = None;
    for (kind, fields) in records(stdout, separators, C)? {
        if kind != 'S' {
            return Err(unexpected_kind(kind, C));
        }
        let (info, identity) = session_row(&fields)?;
        match &server {
            Some(known) if *known != identity => {
                return Err(TmuxError::parse(C, "records disagree about the server"));
            }
            _ => server = Some(identity),
        }
        sessions.push(info);
    }
    Ok((sessions, server))
}

/// Parses `list-windows` output.
///
/// # Errors
/// [`TmuxError::Parse`].
pub fn parse_windows(stdout: &str, separators: &Separators) -> Result<Vec<WindowInfo>, TmuxError> {
    const C: &str = "list-windows";
    records(stdout, separators, C)?
        .into_iter()
        .map(|(kind, fields)| {
            if kind == 'W' {
                window_row(&fields)
            } else {
                Err(unexpected_kind(kind, C))
            }
        })
        .collect()
}

/// Parses `list-panes` output.
///
/// # Errors
/// [`TmuxError::Parse`].
pub fn parse_panes(stdout: &str, separators: &Separators) -> Result<Vec<PaneInfo>, TmuxError> {
    const C: &str = "list-panes";
    records(stdout, separators, C)?
        .into_iter()
        .map(|(kind, fields)| {
            if kind == 'P' {
                pane_row(&fields)
            } else {
                Err(unexpected_kind(kind, C))
            }
        })
        .collect()
}

/// Parses the single record printed by a creating command.
///
/// # Errors
/// [`TmuxError::Parse`] unless there is exactly one well-formed record.
pub fn parse_created(stdout: &str, separators: &Separators) -> Result<Created, TmuxError> {
    const C: &str = "created object";
    let rows = records(stdout, separators, C)?;
    let [(kind, fields)] = rows.as_slice() else {
        return Err(TmuxError::parse(
            C,
            format!("expected one record, found {}", rows.len()),
        ));
    };
    if *kind != 'C' {
        return Err(unexpected_kind(*kind, C));
    }
    let f = expect_fields(fields, CREATED_FIELDS.len(), C)?;
    Ok(Created {
        session: f[0].parse()?,
        window: f[1].parse()?,
        pane: f[2].parse()?,
    })
}

/// Parses the combined output of the snapshot invocation (sessions, windows
/// and panes of the whole server).
///
/// # Errors
/// [`TmuxError::Parse`] for malformed output, for an empty reply, and for a
/// reply that is internally inconsistent (a pane in an unlisted window).
pub fn parse_snapshot(stdout: &str, separators: &Separators) -> Result<ServerSnapshot, TmuxError> {
    const C: &str = "server snapshot";
    let mut sessions = Vec::new();
    let mut windows = Vec::new();
    let mut panes = Vec::new();
    let mut server: Option<ServerIdentity> = None;
    for (kind, fields) in records(stdout, separators, C)? {
        match kind {
            'S' => {
                let (info, identity) = session_row(&fields)?;
                match &server {
                    Some(known) if *known != identity => {
                        return Err(TmuxError::parse(C, "records disagree about the server"));
                    }
                    _ => server = Some(identity),
                }
                sessions.push(info);
            }
            'W' => windows.push(window_row(&fields)?),
            'P' => panes.push(pane_row(&fields)?),
            other => return Err(unexpected_kind(other, C)),
        }
    }
    let server = server.ok_or_else(|| TmuxError::parse(C, "no session record"))?;
    let snapshot = ServerSnapshot {
        server,
        sessions,
        windows,
        panes,
    };
    for window in &snapshot.windows {
        if snapshot.session(window.session).is_none() {
            return Err(TmuxError::parse(
                C,
                "a window refers to an unlisted session",
            ));
        }
    }
    for pane in &snapshot.panes {
        if snapshot.window(pane.window).is_none() {
            return Err(TmuxError::parse(C, "a pane refers to an unlisted window"));
        }
    }
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sep() -> Separators {
        Separators::with_nonce("test")
    }

    fn row(kind: char, fields: &[&str]) -> String {
        let s = sep();
        let mut out = String::from(kind);
        for field in fields {
            out.push_str(s.field());
            out.push_str(field);
        }
        out.push_str(s.record());
        out.push('\n');
        out
    }

    const SESSION: [&str; 11] = [
        "$0",
        "1",
        "2",
        "1796132968",
        "4242",
        "1796132000",
        "$0",
        "tok",
        "abcd",
        "/tmp/s",
        "main",
    ];
    const WINDOW: [&str; 9] = [
        "@1",
        "$0",
        "0",
        "1",
        "2",
        "@1",
        "tok",
        "c1d1,80x24,0,0,1",
        "shell",
    ];
    const PANE: [&str; 15] = [
        "%2", "@1", "$0", "0", "1", "80", "24", "999", "0", "", "", "%2", "tok", "bash", "/tmp",
    ];

    #[test]
    fn formats_are_built_from_constants_and_the_nonce_only() {
        let s = sep();
        assert_eq!(
            s.created_format(),
            "C~Ftest~#{session_id}~Ftest~#{window_id}~Ftest~#{pane_id}~Rtest~"
        );
        assert!(
            s.session_format()
                .starts_with("S~Ftest~#{session_id}~Ftest~")
        );
        assert!(s.session_format().ends_with("#{session_name}~Rtest~"));
        assert!(s.pane_format().contains("#{@craft-pane-id}"));
        assert!(s.window_format().contains("#{@craft-window-id}"));
        // A hostile nonce cannot inject format syntax.
        let hostile = Separators::with_nonce("#{pid},}#(id)");
        assert_eq!(hostile.field(), "~Fpidid~");
        // Random nonces differ and are long.
        let (a, b) = (Separators::random(), Separators::random());
        assert_ne!(a, b);
        assert_eq!(a.field().len(), "~F~".len() + 32);
    }

    #[test]
    fn well_formed_records_parse() {
        let (sessions, server) = parse_sessions(&row('S', &SESSION), &sep()).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, SessionId::new(0));
        assert_eq!(sessions[0].name, "main");
        assert_eq!(sessions[0].tags.own_id.as_deref(), Some("$0"));
        assert_eq!(sessions[0].workspace_tag.as_deref(), Some("abcd"));
        let server = server.unwrap();
        assert_eq!((server.pid, server.start_time), (4242, 1_796_132_000));
        assert_eq!(server.socket_path, "/tmp/s");

        let windows = parse_windows(&row('W', &WINDOW), &sep()).unwrap();
        assert!(windows[0].active);
        assert_eq!(windows[0].panes, 2);

        let panes = parse_panes(&row('P', &PANE), &sep()).unwrap();
        assert_eq!(panes[0].pid, Some(999));
        assert!(!panes[0].dead);
        assert_eq!(panes[0].dead_status, None);

        assert_eq!(parse_sessions("", &sep()).unwrap(), (Vec::new(), None));
        assert!(parse_panes("\n", &sep()).unwrap().is_empty());
    }

    #[test]
    fn hostile_names_and_paths_are_kept_verbatim() {
        let hostile = [
            "a|b\tc",
            "semi; kill-server",
            "ünï 日本 🚀",
            "#{pid} #(id)",
            "line1\nline2",
            "$1 @2 %3",
            "  spaced  ",
            "~F~ ~R~ ~Fother~",
            "",
        ];
        for name in hostile {
            let mut session = SESSION;
            session[10] = name;
            let (sessions, _) = parse_sessions(&row('S', &session), &sep()).unwrap();
            assert_eq!(sessions[0].name, name);

            let mut pane = PANE;
            pane[13] = name;
            pane[14] = name;
            let panes = parse_panes(&row('P', &pane), &sep()).unwrap();
            assert_eq!(panes[0].current_command, name);
            assert_eq!(panes[0].current_path, name);
        }
        // Two records where the first one contains a newline.
        let mut first = PANE;
        first[14] = "/tmp/odd\ndir";
        let mut second = PANE;
        second[0] = "%3";
        let text = format!("{}{}", row('P', &first), row('P', &second));
        let panes = parse_panes(&text, &sep()).unwrap();
        assert_eq!(panes.len(), 2);
        assert_eq!(panes[0].current_path, "/tmp/odd\ndir");
    }

    #[test]
    fn content_that_forges_the_separator_is_rejected_not_misparsed() {
        let mut pane = PANE;
        let forged = format!("bash{}evil", sep().field());
        pane[13] = &forged;
        let error = parse_panes(&row('P', &pane), &sep()).unwrap_err();
        assert!(matches!(error, TmuxError::Parse { .. }), "{error:?}");

        // A forged record terminator cuts the record short: also rejected.
        let mut pane = PANE;
        let forged = format!("bash{}\n", sep().record());
        pane[13] = &forged;
        assert!(parse_panes(&row('P', &pane), &sep()).is_err());
    }

    #[test]
    fn malformed_short_and_garbage_output_is_rejected() {
        let s = sep();
        let cases = [
            "garbage with no separators\n".to_owned(),
            "%1 @1 $0\n".to_owned(),
            row('P', &PANE[..14]),
            row('P', &[&PANE[..], &["extra"][..]].concat()),
            row('X', &PANE),
            row('P', &PANE)
                .trim_end_matches('\n')
                .trim_end_matches(s.record())
                .to_owned(),
            format!("PP{}", row('P', &PANE)),
            {
                let mut bad = PANE;
                bad[0] = "1";
                row('P', &bad)
            },
            {
                let mut bad = PANE;
                bad[5] = "wide";
                row('P', &bad)
            },
            {
                let mut bad = PANE;
                bad[8] = "yes";
                row('P', &bad)
            },
            {
                let mut bad = PANE;
                bad[1] = "@1; kill-server";
                row('P', &bad)
            },
        ];
        for text in cases {
            let error = parse_panes(&text, &s).unwrap_err();
            assert!(
                matches!(error, TmuxError::Parse { .. }),
                "{text:?} gave {error:?}"
            );
        }
        assert!(parse_sessions(&row('W', &WINDOW), &s).is_err());
        assert!(parse_windows(&row('S', &SESSION), &s).is_err());
        let mut no_socket = SESSION;
        no_socket[9] = "";
        assert!(parse_sessions(&row('S', &no_socket), &s).is_err());
        let mut no_start = SESSION;
        no_start[5] = "";
        assert!(parse_sessions(&row('S', &no_start), &s).is_err());
    }

    #[test]
    fn created_output_must_be_exactly_one_record() {
        let s = sep();
        let one = row('C', &["$1", "@4", "%4"]);
        let created = parse_created(&one, &s).unwrap();
        assert_eq!(created.session, SessionId::new(1));
        assert_eq!(created.window, WindowId::new(4));
        assert_eq!(created.pane, PaneId::new(4));
        assert!(parse_created("", &s).is_err());
        assert!(parse_created(&format!("{one}{one}"), &s).is_err());
        assert!(parse_created(&row('C', &["$1", "@4"]), &s).is_err());
        assert!(parse_created(&row('C', &["@1", "@4", "%4"]), &s).is_err());
        assert!(parse_created("$1 @4 %4\n", &s).is_err());
    }

    #[test]
    fn snapshots_are_checked_for_consistency() {
        let s = sep();
        let text = format!(
            "{}{}{}",
            row('S', &SESSION),
            row('W', &WINDOW),
            row('P', &PANE)
        );
        let snapshot = parse_snapshot(&text, &s).unwrap();
        assert_eq!(snapshot.server.pid, 4242);
        assert_eq!(snapshot.windows_of(SessionId::new(0)).count(), 1);
        assert_eq!(snapshot.panes_of(WindowId::new(1)).count(), 1);
        assert!(snapshot.pane(PaneId::new(2)).is_some());
        assert!(snapshot.pane(PaneId::new(9)).is_none());

        assert!(parse_snapshot("", &s).is_err(), "no session record");
        let orphan_pane = format!("{}{}", row('S', &SESSION), row('P', &PANE));
        assert!(parse_snapshot(&orphan_pane, &s).is_err());
        let mut other_server = SESSION;
        other_server[0] = "$1";
        other_server[4] = "1";
        let two_servers = format!("{}{}", row('S', &SESSION), row('S', &other_server));
        assert!(parse_snapshot(&two_servers, &s).is_err());

        // A window linked into two sessions lists its panes twice.
        let mut second_session = SESSION;
        second_session[0] = "$1";
        let mut linked_window = WINDOW;
        linked_window[1] = "$1";
        let mut linked_pane = PANE;
        linked_pane[2] = "$1";
        let linked = format!(
            "{}{}{}{}{}{}",
            row('S', &SESSION),
            row('S', &second_session),
            row('W', &WINDOW),
            row('W', &linked_window),
            row('P', &PANE),
            row('P', &linked_pane)
        );
        let snapshot = parse_snapshot(&linked, &s).unwrap();
        assert_eq!(snapshot.panes_of(WindowId::new(1)).count(), 1);
    }
}
