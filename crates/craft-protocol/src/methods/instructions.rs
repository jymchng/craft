//! `instructions.resolve`: the instruction files (`CLAUDE.md` family) a
//! session's model requests carry, in injection order, with the reason for
//! every file that was skipped or cut (WP12 T2, `docs/architecture/memory.md`).
//!
//! Addressed by `session_id`; needs **observer** access. The daemon resolves
//! through the workspace's executor exactly as the runtime does for the next
//! model request, including the session's durable on-demand activations
//! (nested instruction files and path-scoped rules). Clients use it for the
//! `/memory` listing; file content is only included on request.

use serde::{Deserialize, Serialize};

use crate::ids::SessionId;

/// Params of `instructions.resolve`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionsResolveParams {
    /// Session whose instructions are resolved.
    pub session_id: SessionId,
    /// Include each entry's injected text (`content`). Default: metadata
    /// only.
    #[serde(default, skip_serializing_if = "crate::methods::is_false")]
    pub include_content: bool,
}

wire_enum!(
    /// Precedence group of an instruction file.
    InstructionScope {
        /// Administrator policy files.
        Managed => "managed",
        /// The user's own files for every project.
        User => "user",
        /// Repository files, checked in.
        Project => "project",
        /// Repository files not meant to be checked in (`CLAUDE.local.md`).
        Local => "local",
    }
);

wire_enum!(
    /// How a file entered the bundle.
    InstructionEntryKind {
        /// Found by location.
        File => "file",
        /// Pulled in by an `@path` import.
        Import => "import",
        /// An unscoped rule (`.claude/rules/*.md` without `paths:`).
        Rule => "rule",
        /// A nested instruction file, activated on demand.
        Nested => "nested",
        /// A path-scoped rule, activated on demand.
        PathRule => "path_rule",
    }
);

wire_enum!(
    /// Trust of the content (a label; it never grants anything).
    InstructionTrust {
        /// Written by the operator or the user.
        Operator => "operator",
        /// Repository content the operator trusts.
        TrustedRepository => "trusted_repository",
        /// Repository content the operator has not trusted.
        UntrustedRepository => "untrusted_repository",
    }
);

/// Why a file was activated on demand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionActivationInfo {
    /// The touched path that triggered it (workspace-relative).
    pub trigger: String,
    /// The tool whose call touched it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// Ordinal of the transcript item after which the file is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activated_at_item: Option<u64>,
    /// When (RFC 3339).
    pub activated_at: String,
}

/// One instruction file, in injection order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionEntryDto {
    /// Absolute path.
    pub path: String,
    /// Path relative to the workspace root, when inside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    /// Precedence group.
    pub scope: InstructionScope,
    /// How it was found.
    pub kind: InstructionEntryKind,
    /// The file that imported it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub importer: Option<String>,
    /// Import depth (0 for a file found by location).
    pub depth: u8,
    /// `paths:` globs of a rule.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub globs: Vec<String>,
    /// Trust of the content.
    pub trust: InstructionTrust,
    /// The label the model sees (`Contents of <path> (<label>):`).
    pub label: String,
    /// Bytes injected.
    pub bytes: u64,
    /// Size of the file on disk.
    pub file_bytes: u64,
    /// SHA-256 of the file on disk (lowercase hex).
    pub sha256: String,
    /// The text was cut to a limit.
    #[serde(default, skip_serializing_if = "crate::methods::is_false")]
    pub truncated: bool,
    /// Set for on-demand entries (`nested`, `path_rule`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation: Option<InstructionActivationInfo>,
    /// The injected text (only with `include_content`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

/// A file that was skipped, cut or refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionDiagnosticDto {
    /// Stable code: `too_large`, `truncated`, `budget_exceeded`,
    /// `import_cycle`, `depth_exceeded`, `external_import_untrusted`,
    /// `import_not_found`, `denied`, `unreadable`, `excluded`,
    /// `invalid_frontmatter`, `invalid_glob`, `activation_missing`. Clients
    /// must accept codes they do not know.
    pub code: String,
    /// The file concerned.
    pub path: String,
    /// Human-readable explanation (never file content).
    pub message: String,
}

/// Result of `instructions.resolve`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionsResolveResult {
    /// Session.
    pub session_id: SessionId,
    /// Whether the daemon loads instructions at all (`[instructions]
    /// enabled`).
    pub enabled: bool,
    /// Entries in injection order.
    pub entries: Vec<InstructionEntryDto>,
    /// Skipped, cut or refused files, in discovery order.
    pub diagnostics: Vec<InstructionDiagnosticDto>,
    /// Bytes of injected text.
    pub total_bytes: u64,
    /// The budget it was held to.
    pub budget_bytes: u64,
}
