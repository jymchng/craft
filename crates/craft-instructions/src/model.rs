//! The resolver's data model: configuration, request, bundle entries,
//! diagnostics and on-demand activations.

use serde::{Deserialize, Serialize};

/// Which project instruction file names are read (`instructions.sources`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourcePolicy {
    /// Every file that exists: `AGENTS.md`, `CLAUDE.md`, `.claude/CLAUDE.md`,
    /// `.craft/instructions.md` (Craft's default: many repositories carry
    /// both `AGENTS.md` and `CLAUDE.md`).
    #[default]
    All,
    /// Claude Code's default: `AGENTS.md` only when no `CLAUDE.md`,
    /// `.claude/CLAUDE.md` or `CLAUDE.local.md` exists in any walked
    /// directory.
    ClaudeMdOrAgentsMd,
    /// Never `AGENTS.md`.
    ClaudeMd,
    /// Managed files only; no user, project, rule or local file.
    ManagedOnly,
}

/// Resolver limits and switches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ResolverConfig {
    /// Which project file names are read.
    pub sources: SourcePolicy,
    /// Glob patterns over absolute paths; a matching file is not loaded
    /// (managed files cannot be excluded).
    pub exclude: Vec<String>,
    /// A file above this size is skipped entirely (`too_large`).
    pub max_file_bytes: u64,
    /// On-demand files (nested instruction files, path rules) are cut to
    /// this many characters, with a note telling the model to read the rest.
    pub on_demand_max_chars: usize,
    /// Byte budget of the whole bundle; what does not fit is cut
    /// (`truncated`) or skipped (`budget_exceeded`), never reordered.
    pub max_total_bytes: usize,
    /// At most this many entries.
    pub max_entries: usize,
}

/// Default per-file hard limit (Claude Code skips files above 4 MiB).
pub const DEFAULT_MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Default cap for on-demand files (Claude Code: 40,000 characters).
pub const DEFAULT_ON_DEMAND_MAX_CHARS: usize = 40_000;
/// Default bundle budget: about 48K tokens, a quarter of a 200K window.
pub const DEFAULT_MAX_TOTAL_BYTES: usize = 192 * 1024;
/// Default entry cap.
pub const DEFAULT_MAX_ENTRIES: usize = 128;
/// Imports nest at most this deep (Claude Code: "a maximum depth of four
/// hops").
pub const MAX_IMPORT_DEPTH: u8 = 4;
/// At most this many glob patterns per rule.
pub const MAX_RULE_GLOBS: usize = 1_000;

impl Default for ResolverConfig {
    fn default() -> Self {
        Self {
            sources: SourcePolicy::All,
            exclude: Vec::new(),
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            on_demand_max_chars: DEFAULT_ON_DEMAND_MAX_CHARS,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            max_entries: DEFAULT_MAX_ENTRIES,
        }
    }
}

/// Operator-owned instruction locations (never chosen by a repository).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OperatorSources {
    /// Managed (administrator) files, absolute. Loaded first, cannot be
    /// excluded.
    pub managed_files: Vec<String>,
    /// User files, absolute (`~/.claude/CLAUDE.md`, ...).
    pub user_files: Vec<String>,
    /// User rule directories, absolute (`~/.claude/rules`, ...).
    pub user_rule_dirs: Vec<String>,
    /// The user's home directory, for `~/` imports in operator files.
    pub home: Option<String>,
}

/// What to resolve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolveRequest {
    /// Workspace (repository) root, absolute. The directory walk never goes
    /// above it.
    pub workspace_root: String,
    /// Working directory, absolute, at or below the root. Project and local
    /// files are read in every directory from the root down to it.
    pub cwd: String,
    /// Operator-owned locations.
    pub operator: OperatorSources,
    /// Whether the operator trusts this workspace's repository content. It
    /// only changes the trust label; repository files never grant anything.
    pub trusted: bool,
    /// Durable on-demand activations of the session, in activation order.
    pub activations: Vec<Activation>,
}

impl ResolveRequest {
    /// A request for `root` with no operator files and no activations.
    #[must_use]
    pub fn new(workspace_root: impl Into<String>) -> Self {
        let root = workspace_root.into();
        Self {
            cwd: root.clone(),
            workspace_root: root,
            operator: OperatorSources::default(),
            trusted: false,
            activations: Vec::new(),
        }
    }
}

/// Who the content belongs to; decides the label and the precedence group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Administrator policy files.
    Managed,
    /// The user's own files, for every project.
    User,
    /// Repository files, checked in.
    Project,
    /// Repository-local files that are not meant to be checked in.
    Local,
}

/// How an entry entered the bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    /// An instruction file found by location.
    File,
    /// Pulled in by an `@path` import.
    Import,
    /// An unscoped rule (`.claude/rules/*.md` without `paths:`).
    Rule,
    /// A nested instruction file, activated when the agent touched a file
    /// below its directory.
    Nested,
    /// A path-scoped rule, activated when the agent touched a matching file.
    PathRule,
}

/// Provenance of the content, for the trust label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trust {
    /// Written by the operator or the user (managed and user files).
    Operator,
    /// Repository content the operator trusts.
    TrustedRepository,
    /// Repository content the operator has not trusted.
    UntrustedRepository,
}

/// One file of the bundle, in injection order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionEntry {
    /// Absolute path.
    pub path: String,
    /// Path relative to the workspace root, when inside it.
    pub relative: Option<String>,
    /// Precedence group.
    pub scope: Scope,
    /// How it was found.
    pub kind: EntryKind,
    /// The file that imported it.
    pub importer: Option<String>,
    /// Import depth (0 for a file found by location).
    pub depth: u8,
    /// `paths:` globs of a rule.
    pub globs: Vec<String>,
    /// Trust of the content.
    pub trust: Trust,
    /// The text injected (comments and front matter removed, possibly cut).
    pub content: String,
    /// SHA-256 of the file's bytes on disk (lowercase hex).
    pub sha256: String,
    /// Size of the file on disk.
    pub file_bytes: u64,
    /// The content was cut to fit a limit.
    pub truncated: bool,
}

impl InstructionEntry {
    /// The label shown after the path (`Contents of <path> (<label>):`).
    /// The wording follows Claude Code's; repository content additionally
    /// carries its trust.
    #[must_use]
    pub fn label(&self) -> String {
        let base = match self.scope {
            Scope::Managed => "managed policy instructions, set by the administrator",
            Scope::User => "user's private global instructions for all projects",
            Scope::Project => "project instructions, checked into the codebase",
            Scope::Local => "user's private project instructions, not checked in",
        };
        match self.trust {
            Trust::UntrustedRepository => format!("{base}; untrusted repository content"),
            Trust::Operator | Trust::TrustedRepository => base.to_owned(),
        }
    }
}

/// Machine-readable diagnostic codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticCode {
    /// Above `max_file_bytes`; skipped.
    TooLarge,
    /// Content cut to a limit.
    Truncated,
    /// Skipped: the bundle budget or the entry cap was reached.
    BudgetExceeded,
    /// An import names a file that is already on the import chain.
    ImportCycle,
    /// An import would exceed four hops.
    DepthExceeded,
    /// A repository file imports a path outside the workspace; not loaded
    /// (external imports need an approval Craft does not grant implicitly).
    ExternalImportUntrusted,
    /// An import names a file that does not exist.
    ImportNotFound,
    /// The reader refused the path (outside the allowed roots, sensitive,
    /// symlink escape).
    Denied,
    /// The file could not be read.
    Unreadable,
    /// Matched `instructions.exclude`.
    Excluded,
    /// A rule's front matter could not be parsed; loaded as unscoped.
    InvalidFrontmatter,
    /// A rule glob is invalid or the rule has too many globs.
    InvalidGlob,
    /// An activated on-demand file no longer exists.
    ActivationMissing,
}

/// Why a file is missing from, or altered in, the bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    /// Code.
    pub code: DiagnosticCode,
    /// The file concerned (absolute, or as written for an import).
    pub path: String,
    /// Human-readable explanation (never file content).
    pub message: String,
}

impl Diagnostic {
    pub(crate) fn new(
        code: DiagnosticCode,
        path: impl Into<String>,
        msg: impl Into<String>,
    ) -> Self {
        Self {
            code,
            path: path.into(),
            message: msg.into(),
        }
    }
}

/// Kind of an on-demand activation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivationKind {
    /// A nested instruction file (`docs/CLAUDE.md`).
    Nested,
    /// A path-scoped rule.
    Rule,
}

impl ActivationKind {
    /// Wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nested => "nested",
            Self::Rule => "rule",
        }
    }

    /// Parse a wire name.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "nested" => Some(Self::Nested),
            "rule" => Some(Self::Rule),
            _ => None,
        }
    }
}

/// A file that became part of a session's instructions because the agent
/// touched a path under it. Activations are durable (the caller persists
/// them) and are replayed into every later request of the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activation {
    /// The activated file: workspace-relative for repository files,
    /// absolute for user rules.
    pub path: String,
    /// Kind.
    pub kind: ActivationKind,
    /// SHA-256 of the file when it was activated.
    pub sha256: String,
    /// The touched path that triggered it (workspace-relative).
    pub trigger: String,
}

/// The resolved instructions of one request.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct InstructionBundle {
    /// Entries in injection order.
    pub entries: Vec<InstructionEntry>,
    /// Everything skipped, cut or refused, in discovery order.
    pub diagnostics: Vec<Diagnostic>,
    /// Bytes of injected content.
    pub total_bytes: usize,
    /// The budget it was held to.
    pub budget_bytes: usize,
}
