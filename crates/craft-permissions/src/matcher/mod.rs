//! Pattern matching for permission targets.
//!
//! | Pattern | Matches against | Notes |
//! |---|---|---|
//! | [`CommandPattern`] | argv of one simple shell command | prefix (`git status *`) and word globs |
//! | [`PathPattern`] | lexically normalised absolute path | `*`, `**`, `?`, ancestors match |
//! | [`HostPattern`] | normalised URL / host | exact, `*.suffix`, scheme, port, path |
//! | [`ToolPattern`] | tool identifier | glob, e.g. `mcp__server__*` |
//!
//! The shell tokenizer ([`parse_command`]) is the safety-critical part: see
//! its module documentation for what is understood and what is refused.

mod command;
pub mod glob;
mod network;
mod path;
pub mod shell;

use serde::{Deserialize, Serialize};

pub use command::CommandPattern;
pub use network::{HostPattern, NetError, NetTarget};
pub use path::{NormalizedPath, PathError, PathPattern, normalize_path};
pub use shell::{
    Hazard, Origin, ParsedCommand, Segment, canonical_command, parse_command, shell_quote,
};

use glob::{Glob, MAX_PATTERN_LEN};

/// A pattern could not be compiled.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PatternError {
    /// Longer than the supported maximum.
    #[error("pattern too long")]
    TooLong,
    /// Semantically invalid pattern.
    #[error("invalid pattern: {0}")]
    Invalid(String),
}

/// Glob over tool identifiers (`fs.read`, `mcp__github__*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPattern {
    source: String,
    glob: Glob,
}

impl ToolPattern {
    /// Compile a tool-name glob (`*` and `?` only).
    pub fn parse(source: &str) -> Result<Self, PatternError> {
        if source.is_empty() {
            return Err(PatternError::Invalid("empty tool pattern".into()));
        }
        if source.len() > MAX_PATTERN_LEN {
            return Err(PatternError::TooLong);
        }
        Ok(Self {
            source: source.to_owned(),
            glob: Glob::new(source, None),
        })
    }

    /// The original text.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Match a tool identifier.
    #[must_use]
    pub fn matches(&self, tool_id: &str) -> bool {
        self.glob.is_match(tool_id)
    }

    /// Whether the pattern is anything other than a bare wildcard.
    #[must_use]
    pub fn is_narrow(&self) -> bool {
        !self.glob.is_match_all()
    }
}

/// Which kind of target a pattern constrains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatternKind {
    /// Shell command.
    Command,
    /// Filesystem path.
    Path,
    /// Network host or URL.
    Network,
    /// Tool identifier.
    Tool,
}

/// A refinement attached to a policy beyond category and scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "PatternSpec", into = "PatternSpec")]
pub enum TargetPattern {
    /// Matches shell commands.
    Command(CommandPattern),
    /// Matches filesystem paths.
    Path(PathPattern),
    /// Matches network destinations.
    Network(HostPattern),
    /// Matches tool identifiers.
    Tool(ToolPattern),
}

impl TargetPattern {
    /// Compile a pattern of the given kind.
    pub fn parse(kind: PatternKind, source: &str) -> Result<Self, PatternError> {
        Ok(match kind {
            PatternKind::Command => Self::Command(CommandPattern::parse(source)?),
            PatternKind::Path => Self::Path(PathPattern::parse(source)?),
            PatternKind::Network => Self::Network(HostPattern::parse(source)?),
            PatternKind::Tool => Self::Tool(ToolPattern::parse(source)?),
        })
    }

    /// The kind of target this pattern constrains.
    #[must_use]
    pub const fn kind(&self) -> PatternKind {
        match self {
            Self::Command(_) => PatternKind::Command,
            Self::Path(_) => PatternKind::Path,
            Self::Network(_) => PatternKind::Network,
            Self::Tool(_) => PatternKind::Tool,
        }
    }

    /// The pattern text.
    #[must_use]
    pub fn source(&self) -> &str {
        match self {
            Self::Command(p) => p.source(),
            Self::Path(p) => p.source(),
            Self::Network(p) => p.source(),
            Self::Tool(p) => p.source(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct PatternSpec {
    kind: PatternKind,
    pattern: String,
}

impl TryFrom<PatternSpec> for TargetPattern {
    type Error = PatternError;
    fn try_from(spec: PatternSpec) -> Result<Self, Self::Error> {
        Self::parse(spec.kind, &spec.pattern)
    }
}

impl From<TargetPattern> for PatternSpec {
    fn from(p: TargetPattern) -> Self {
        Self {
            kind: p.kind(),
            pattern: p.source().to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_patterns() {
        let p = ToolPattern::parse("mcp__server__*").unwrap();
        assert!(p.matches("mcp__server__read"));
        assert!(!p.matches("mcp__other__read"));
        assert!(p.is_narrow());
        assert!(!ToolPattern::parse("*").unwrap().is_narrow());
        assert!(ToolPattern::parse("").is_err());
    }

    #[test]
    fn serde_roundtrip_validates() {
        let p = TargetPattern::parse(PatternKind::Command, "git status *").unwrap();
        let j = serde_json::to_string(&p).unwrap();
        assert_eq!(j, r#"{"kind":"command","pattern":"git status *"}"#);
        assert_eq!(serde_json::from_str::<TargetPattern>(&j).unwrap(), p);
        assert!(
            serde_json::from_str::<TargetPattern>(r#"{"kind":"command","pattern":"a; b"}"#)
                .is_err()
        );
    }
}
