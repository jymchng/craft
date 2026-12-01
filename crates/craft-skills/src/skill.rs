//! A loaded skill and where it came from.

use std::path::PathBuf;

use serde::Serialize;

use crate::lock::Integrity;
use crate::parse::SkillManifest;

/// Where a skill is defined. Earlier variants win name collisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Provenance {
    /// From the workspace (repository). Untrusted until the caller trusts the
    /// workspace.
    Project,
    /// From the user's home directory. Trusted.
    User,
    /// Shipped with Craft. Trusted.
    BuiltIn,
}

impl Provenance {
    /// Lowercase label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::User => "user",
            Self::BuiltIn => "builtin",
        }
    }
}

/// A directory that contains skill directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillLocation {
    /// Project or user.
    pub provenance: Provenance,
    /// The directory, for example `<workspace>/.agents/skills`.
    pub root: PathBuf,
    /// Symlinks (and the location itself) must resolve below this directory
    /// (the workspace root for project locations; `None` for user locations).
    pub confine: Option<PathBuf>,
}

/// A parsed skill.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Skill {
    /// Front matter.
    pub manifest: SkillManifest,
    /// Markdown body.
    #[serde(skip)]
    pub body: String,
    /// Project, user or built in.
    pub provenance: Provenance,
    /// The location the skill was found in.
    pub location: PathBuf,
    /// The skill directory (as found, not canonicalized).
    pub dir: PathBuf,
    /// Its canonical path (duplicate detection, hash cache).
    pub canonical: PathBuf,
    /// Lock-file state.
    pub integrity: Integrity,
    /// `source` of the lock entry, if any.
    pub lock_source: Option<String>,
    /// `sourceType` of the lock entry, if any.
    pub lock_source_type: Option<String>,
    /// Number of files in the skill directory (hash inventory).
    pub file_count: usize,
    /// Total size of those files.
    pub size_bytes: u64,
    /// Why the skill cannot be used, if it cannot.
    pub problem: Option<String>,
    /// Changes whenever the skill's `SKILL.md`, location or status changes.
    pub fingerprint: String,
}

impl Skill {
    /// The skill name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.manifest.name
    }

    /// The `SKILL.md` path.
    #[must_use]
    pub fn skill_md(&self) -> PathBuf {
        self.dir.join(crate::SKILL_FILE)
    }

    /// True when the skill can be activated.
    #[must_use]
    pub fn available(&self) -> bool {
        self.problem.is_none()
    }
}
