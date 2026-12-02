//! Registry configuration: locations, trust, integrity policy, limits.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::discover::DiscoveryConfig;
use crate::limits::SkillLimits;

/// What to do when a skill does not match its lock file
/// (`skills-lock.json` or the user-level `.skill-lock.json`).
///
/// The default is [`Warn`](Self::Warn) (owner decision): editing an installed
/// skill by hand is a normal workflow, so a modified skill is reported as
/// `modified` with a warning but stays usable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntegrityPolicy {
    /// The skill is unavailable (listed with the reason).
    Enforce,
    /// The skill stays available; a warning is reported. Default.
    #[default]
    Warn,
}

/// Which workspaces' project skills are trusted. The decision belongs to the
/// caller (the daemon's operator); repository content can never change it.
///
/// Untrusted project skills are listed (`trusted: false`) but are not put into
/// the model's context, neither in the catalog nor through the agent profile,
/// unless the user explicitly activates one for a turn. User and built-in
/// skills are always trusted.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillTrust {
    /// No workspace is trusted. Default.
    #[default]
    UntrustedProjects,
    /// Every workspace is trusted (single-user setups that only open their own
    /// repositories).
    AllProjects,
    /// Exactly these workspace roots are trusted (compared after
    /// canonicalization when possible).
    Workspaces(BTreeSet<PathBuf>),
}

impl SkillTrust {
    /// True when project skills of `workspace` are trusted.
    #[must_use]
    pub fn trusts(&self, workspace: &Path) -> bool {
        match self {
            Self::UntrustedProjects => false,
            Self::AllProjects => true,
            Self::Workspaces(set) => {
                if set.contains(workspace) {
                    return true;
                }
                let Ok(canonical) = std::fs::canonicalize(workspace) else {
                    return false;
                };
                set.iter().any(|t| {
                    *t == canonical || std::fs::canonicalize(t).ok().as_ref() == Some(&canonical)
                })
            }
        }
    }
}

/// Everything the registry needs. Serializable so that the daemon can hand
/// its configuration to worker processes.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SkillsConfig {
    /// Locations.
    pub discovery: DiscoveryConfig,
    /// Workspace trust.
    pub trust: SkillTrust,
    /// Lock-file mismatch policy.
    pub integrity: IntegrityPolicy,
    /// Load skills marked `metadata.internal`.
    pub include_internal: bool,
    /// Resource limits.
    pub limits: SkillLimits,
}

impl SkillsConfig {
    /// Set the user locations.
    #[must_use]
    pub fn with_user_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.discovery.user_roots = roots;
        self
    }

    /// Set the user-level lock file (`.skill-lock.json`).
    #[must_use]
    pub fn with_user_lock(mut self, path: Option<PathBuf>) -> Self {
        self.discovery.user_lock = path;
        self
    }

    /// Set the trust policy.
    #[must_use]
    pub fn with_trust(mut self, trust: SkillTrust) -> Self {
        self.trust = trust;
        self
    }

    /// Set the integrity policy.
    #[must_use]
    pub fn with_integrity(mut self, policy: IntegrityPolicy) -> Self {
        self.integrity = policy;
        self
    }
}
