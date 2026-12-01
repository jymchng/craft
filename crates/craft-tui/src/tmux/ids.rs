//! Identifiers and validated arguments.
//!
//! tmux gives every session, window and pane an identifier that never changes
//! for the life of the object *in that server*: `$n`, `@n` and `%n`. This
//! module addresses objects only by those identifiers, never by name or
//! index, so a hostile or merely unusual name can never select the wrong
//! object. The types here cannot hold anything but a well-formed identifier.
//!
//! An identifier says nothing about ownership and is meaningless without the
//! identity of the server that issued it (identifiers restart from zero when
//! a server restarts); see [`super::ownership`].

use std::fmt;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::error::TmuxError;

/// Longest name Craft sets on a session or window (characters).
pub const MAX_NAME_CHARS: usize = 64;
/// Longest workspace identifier accepted (bytes).
pub const MAX_WORKSPACE_ID_BYTES: usize = 256;

macro_rules! tmux_id {
    ($(#[$doc:meta])* $name:ident, $sigil:literal, $what:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(u32);

        impl $name {
            /// The identifier with this number.
            #[must_use]
            pub const fn new(number: u32) -> Self {
                Self(number)
            }

            /// The numeric part.
            #[must_use]
            pub const fn number(self) -> u32 {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}{}", $sigil, self.0)
            }
        }

        impl FromStr for $name {
            type Err = TmuxError;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                let digits = text.strip_prefix($sigil).ok_or_else(|| {
                    TmuxError::parse($what, format!("`{}` does not start with `{}`", brief(text), $sigil))
                })?;
                if digits.is_empty() || digits.len() > 9 || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(TmuxError::parse($what, format!("`{}` is not an identifier", brief(text))));
                }
                digits
                    .parse()
                    .map(Self)
                    .map_err(|_| TmuxError::parse($what, format!("`{}` is not an identifier", brief(text))))
            }
        }

        impl Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = String::deserialize(deserializer)?;
                text.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}

tmux_id!(
    /// A tmux session identifier (`$3`). **Not** a Craft conversation session.
    SessionId,
    '$',
    "session id"
);
tmux_id!(
    /// A tmux window identifier (`@7`).
    WindowId,
    '@',
    "window id"
);
tmux_id!(
    /// A tmux pane identifier (`%12`).
    PaneId,
    '%',
    "pane id"
);

/// Any tmux object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ObjectId {
    /// A session.
    Session(SessionId),
    /// A window.
    Window(WindowId),
    /// A pane.
    Pane(PaneId),
}

impl fmt::Display for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Session(id) => id.fmt(f),
            Self::Window(id) => id.fmt(f),
            Self::Pane(id) => id.fmt(f),
        }
    }
}

impl FromStr for ObjectId {
    type Err = TmuxError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.chars().next() {
            Some('$') => text.parse().map(Self::Session),
            Some('@') => text.parse().map(Self::Window),
            Some('%') => text.parse().map(Self::Pane),
            _ => Err(TmuxError::parse(
                "object id",
                format!("`{}` is not `$n`, `@n` or `%n`", brief(text)),
            )),
        }
    }
}

impl From<SessionId> for ObjectId {
    fn from(id: SessionId) -> Self {
        Self::Session(id)
    }
}

impl From<WindowId> for ObjectId {
    fn from(id: WindowId) -> Self {
        Self::Window(id)
    }
}

impl From<PaneId> for ObjectId {
    fn from(id: PaneId) -> Self {
        Self::Pane(id)
    }
}

/// Identifier of a Craft *workspace*, supplied by the host.
///
/// It is opaque to this module. It is deliberately a different type from a
/// tmux [`SessionId`] and has nothing to do with a Craft conversation
/// session: a conversation session lives in the daemon, a tmux session lives
/// in a tmux server, and neither identifies the other.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkspaceId(String);

impl WorkspaceId {
    /// Validates a workspace identifier: non-empty, bounded, no control
    /// characters.
    ///
    /// # Errors
    /// [`TmuxError::InvalidArgument`] when the text is unusable.
    pub fn new(id: impl Into<String>) -> Result<Self, TmuxError> {
        let id = id.into();
        if id.is_empty() {
            return Err(TmuxError::invalid("workspace id", "it is empty"));
        }
        if id.len() > MAX_WORKSPACE_ID_BYTES {
            return Err(TmuxError::invalid("workspace id", "it is too long"));
        }
        if id.chars().any(char::is_control) {
            return Err(TmuxError::invalid(
                "workspace id",
                "it contains control characters",
            ));
        }
        Ok(Self(id))
    }

    /// The identifier text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A stable 64-bit digest of the identifier as 16 hexadecimal digits
    /// (FNV-1a). It names the managed socket and session; it is a label, not
    /// a security boundary, and it never changes between releases.
    #[must_use]
    pub fn stable_hash(&self) -> String {
        format!("{:016x}", fnv1a64(self.0.as_bytes()))
    }
}

impl fmt::Display for WorkspaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// FNV-1a, 64 bit. Specified and stable, unlike `std`'s default hasher.
#[must_use]
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Shortens untrusted text for an error message and removes control
/// characters.
pub(crate) fn brief(text: &str) -> String {
    let mut out: String = text
        .chars()
        .take(40)
        .map(|ch| if ch.is_control() { '?' } else { ch })
        .collect();
    if text.chars().count() > 40 {
        out.push('…');
    }
    out
}

fn validate_name(what: &str, name: &str) -> Result<(), TmuxError> {
    if name.is_empty() {
        return Err(TmuxError::invalid(what, "it is empty"));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(TmuxError::invalid(
            what,
            format!("it is longer than {MAX_NAME_CHARS} characters"),
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(TmuxError::invalid(what, "it contains control characters"));
    }
    if name.contains('#') {
        // tmux expands names as format strings (`#{...}`, and `#(...)` runs a
        // shell command). Rejecting the character is simpler to reason about
        // than escaping it identically on every tmux version.
        return Err(TmuxError::invalid(
            what,
            "it contains `#`, which tmux would expand as a format",
        ));
    }
    if name.trim() != name {
        return Err(TmuxError::invalid(
            what,
            "it starts or ends with whitespace",
        ));
    }
    Ok(())
}

/// Validates a name Craft is about to give a session.
///
/// Names that tmux would silently rewrite (`:` and `.` become `_`) are
/// rejected so that the stored name always equals the requested one.
///
/// # Errors
/// [`TmuxError::InvalidArgument`].
pub fn validate_session_name(name: &str) -> Result<(), TmuxError> {
    validate_name("session name", name)?;
    if name.contains([':', '.']) {
        return Err(TmuxError::invalid(
            "session name",
            "it contains `:` or `.`, which tmux rewrites",
        ));
    }
    Ok(())
}

/// Validates a name Craft is about to give a window.
///
/// # Errors
/// [`TmuxError::InvalidArgument`].
pub fn validate_window_name(name: &str) -> Result<(), TmuxError> {
    validate_name("window name", name)
}

/// Validates a start directory and returns it in the form tmux needs.
///
/// tmux expands `-c` as a format string, so `#` is doubled: a directory named
/// `a#(rm -rf x)` is passed as `a##(rm -rf x)` and reaches the pane verbatim.
///
/// # Errors
/// [`TmuxError::InvalidArgument`] when the path is relative, not UTF-8 or
/// contains a NUL byte.
pub fn start_directory_argument(dir: &Path) -> Result<String, TmuxError> {
    let text = dir
        .to_str()
        .ok_or_else(|| TmuxError::invalid("start directory", "it is not valid UTF-8"))?;
    if !dir.is_absolute() {
        return Err(TmuxError::invalid(
            "start directory",
            "it must be an absolute path",
        ));
    }
    if text.contains('\0') {
        return Err(TmuxError::invalid(
            "start directory",
            "it contains a NUL byte",
        ));
    }
    Ok(text.replace('#', "##"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_round_trip_and_reject_everything_else() {
        assert_eq!("$0".parse::<SessionId>().unwrap(), SessionId::new(0));
        assert_eq!("@17".parse::<WindowId>().unwrap().to_string(), "@17");
        assert_eq!("%4".parse::<PaneId>().unwrap().number(), 4);
        for bad in [
            "",
            "$",
            "0",
            "$-1",
            "$1 ",
            " $1",
            "$1;",
            "$1:0",
            "@1.0",
            "%1\n",
            "%+1",
            "$0x1",
            "$9999999999",
            "%１",
            "=name",
            "{last}",
            "$1 -t $2",
            "%%",
        ] {
            assert!(bad.parse::<SessionId>().is_err(), "{bad:?}");
            assert!(bad.parse::<WindowId>().is_err(), "{bad:?}");
            assert!(bad.parse::<PaneId>().is_err(), "{bad:?}");
            assert!(bad.parse::<ObjectId>().is_err(), "{bad:?}");
        }
        assert_eq!(
            "%3".parse::<ObjectId>().unwrap(),
            ObjectId::Pane(PaneId::new(3))
        );
        assert!("@3".parse::<PaneId>().is_err());
    }

    #[test]
    fn identifiers_serialize_as_tmux_text() {
        let json =
            serde_json::to_string(&(SessionId::new(1), WindowId::new(2), PaneId::new(3))).unwrap();
        assert_eq!(json, r#"["$1","@2","%3"]"#);
        let back: (SessionId, WindowId, PaneId) = serde_json::from_str(&json).unwrap();
        assert_eq!(back.2, PaneId::new(3));
        assert!(serde_json::from_str::<PaneId>(r#""$3""#).is_err());
        assert!(serde_json::from_str::<PaneId>("3").is_err());
    }

    #[test]
    fn workspace_hash_is_stable() {
        // FNV-1a test vectors.
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a64(b"foobar"), 0x8594_4171_f739_67e8);
        let id = WorkspaceId::new("/home/dev/project").unwrap();
        assert_eq!(id.stable_hash().len(), 16);
        assert_eq!(
            id.stable_hash(),
            WorkspaceId::new("/home/dev/project").unwrap().stable_hash()
        );
        assert!(WorkspaceId::new("").is_err());
        assert!(WorkspaceId::new("a\nb").is_err());
        assert!(WorkspaceId::new("x".repeat(300)).is_err());
    }

    #[test]
    fn names_that_tmux_would_expand_or_rewrite_are_rejected() {
        for ok in [
            "shell",
            "logs 2",
            "-dash",
            "ünï 日本",
            "a;b",
            "semi;",
            "quote'\"",
        ] {
            assert!(validate_window_name(ok).is_ok(), "{ok:?}");
        }
        for bad in [
            "",
            "#{pid}",
            "#(touch /tmp/x)",
            "a#b",
            "tab\there",
            "nl\n",
            " lead",
            "trail ",
        ] {
            assert!(validate_window_name(bad).is_err(), "{bad:?}");
            assert!(validate_session_name(bad).is_err(), "{bad:?}");
        }
        assert!(validate_window_name("a:b.c").is_ok());
        assert!(validate_session_name("a:b").is_err());
        assert!(validate_session_name("a.b").is_err());
        assert!(validate_window_name(&"x".repeat(MAX_NAME_CHARS + 1)).is_err());
    }

    #[test]
    fn start_directories_are_absolute_and_format_escaped() {
        assert_eq!(
            start_directory_argument(Path::new("/tmp/a b")).unwrap(),
            "/tmp/a b"
        );
        assert_eq!(
            start_directory_argument(Path::new("/tmp/h#(touch x)/#{pid}")).unwrap(),
            "/tmp/h##(touch x)/##{pid}"
        );
        assert!(start_directory_argument(Path::new("relative/dir")).is_err());
        assert!(start_directory_argument(Path::new("")).is_err());
    }
}
