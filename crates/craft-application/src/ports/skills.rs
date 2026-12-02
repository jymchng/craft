//! [`SkillCatalog`]: the installed Agent Skills, as clients see them
//! (`skill.list`). Implemented by the composition root over `craft-skills`.
//!
//! Workspace paths are local paths of the daemon's host: project skills are
//! read from `<workspace>/.agents/skills/` (and the configured extra
//! directories) on the local file system.

use std::fmt::Debug;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use craft_domain::names::SkillId;

use super::PortResult;

/// Where a skill is defined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SkillProvenance {
    /// The workspace (repository).
    Project,
    /// The user's skills directories.
    User,
    /// Shipped with Craft.
    BuiltIn,
}

/// One installed skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillSummary {
    /// Name.
    pub name: SkillId,
    /// Description (what the skill does and when to use it).
    pub description: String,
    /// Where it is defined.
    pub provenance: SkillProvenance,
    /// Trusted: user and built-in skills always, project skills when the
    /// workspace is trusted. Untrusted skills are only used when the user
    /// activates them for a turn.
    pub trusted: bool,
    /// False when the skill cannot be activated (see `problem`).
    pub available: bool,
    /// Why the skill is unavailable.
    pub problem: Option<String>,
    /// Lock state in the `skills` CLI vocabulary: `tracked` (matches the
    /// lock), `modified`, `untracked` (not in a lock), `unverifiable`, or
    /// `pending` (not hashed yet).
    pub integrity: String,
    /// `source` of the lock entry.
    pub lock_source: Option<String>,
    /// `sourceType` of the lock entry (`github`, `local`, ...).
    pub lock_source_type: Option<String>,
    /// Argument hint for clients (`argument-hint`).
    pub argument_hint: Option<String>,
    /// Declared `allowed-tools`: pre-approved (no approval prompt) for a turn
    /// that activates the skill.
    pub allowed_tools: Vec<String>,
    /// Kept out of the model's catalog (`disable-model-invocation`).
    pub user_invocable_only: bool,
    /// The skill directory.
    pub path: PathBuf,
    /// Files in the skill directory.
    pub file_count: u64,
    /// Total size of the skill directory.
    pub size_bytes: u64,
}

/// A skill hidden by another of the same name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowedSkill {
    /// Name.
    pub name: SkillId,
    /// The hidden skill's directory.
    pub path: PathBuf,
    /// The hidden skill's provenance.
    pub provenance: SkillProvenance,
    /// Directory of the skill that is used instead.
    pub shadowed_by: PathBuf,
}

/// A loading problem, already rendered for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillProblem {
    /// `info`, `warning` or `error`.
    pub severity: String,
    /// Stable code (`missing_description`, `integrity_mismatch`, ...).
    pub code: String,
    /// File or directory concerned.
    pub path: PathBuf,
    /// Skill concerned, when known.
    pub skill: Option<String>,
    /// Message, with the hint appended when there is one.
    pub message: String,
}

/// Everything `skill.list` shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillListing {
    /// Skills, sorted by name.
    pub skills: Vec<SkillSummary>,
    /// Skills hidden by name collisions.
    pub shadowed: Vec<ShadowedSkill>,
    /// Lock entries without an installed skill (the CLI's `missing`).
    pub missing: Vec<MissingSkill>,
    /// Loading problems.
    pub problems: Vec<SkillProblem>,
    /// Whether project skills of the workspace are trusted.
    pub workspace_trusted: bool,
}

/// A lock entry whose skill is not installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingSkill {
    /// Name in the lock.
    pub name: String,
    /// Project lock or user-level lock.
    pub provenance: SkillProvenance,
    /// `source` of the entry.
    pub source: Option<String>,
    /// `sourceType` of the entry.
    pub source_type: Option<String>,
}

/// What a reload changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillReload {
    /// New names.
    pub added: Vec<String>,
    /// Vanished names.
    pub removed: Vec<String>,
    /// Changed names.
    pub changed: Vec<String>,
    /// Loading problems after the reload.
    pub problems: Vec<SkillProblem>,
}

/// The installed skills.
#[async_trait]
pub trait SkillCatalog: Send + Sync + Debug {
    /// Every skill visible from `workspace` (user and built-in skills only
    /// when `None`). Implementations rescan the locations, so skills installed
    /// since the last call appear, and verify lock hashes (lazily, cached);
    /// this is the one place hashing happens.
    async fn list(&self, workspace: Option<&Path>) -> PortResult<SkillListing>;

    /// One skill (from the last scan; scans when nothing is loaded yet).
    async fn get(
        &self,
        workspace: Option<&Path>,
        name: &SkillId,
    ) -> PortResult<Option<SkillSummary>>;

    /// Rescan and report the difference.
    async fn reload(&self, workspace: Option<&Path>) -> PortResult<SkillReload>;
}
