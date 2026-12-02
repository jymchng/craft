//! Agent Skills support for craft (ADR 0016, `docs/extensions/skills.md`).
//!
//! Craft reads skills in the open Agent Skills format, as installed by the
//! `skills` CLI (`npx skills add <source> -a universal`): a directory with a
//! `SKILL.md` (YAML front matter plus Markdown instructions) and optional
//! `references/`, `scripts/` and `assets/`. Craft has no package manager of
//! its own.
//!
//! | module | responsibility |
//! |---|---|
//! | [`discover`] | locations, precedence, deterministic bounded walk, symlink rules |
//! | [`parse`] | `SKILL.md` front matter and validation |
//! | [`lock`] | `skills-lock.json` and the content hash |
//! | [`load`] | candidates to skills, integrity policy, collisions |
//! | [`registry`] | [`SkillRegistry`]: cached, reloadable view per workspace |
//! | [`render`] | progressive disclosure: catalog, activated bodies, `allowed-tools` of activated skills |
//!
//! The crate depends on `craft-domain` only (ADR 0007). The adapters to the
//! runtime (`SkillProvider`) and the application (`SkillCatalog`) live in the
//! composition root.

pub mod config;
pub mod diagnostic;
pub mod discover;
pub mod limits;
pub mod load;
pub mod lock;
pub mod parse;
pub mod registry;
pub mod render;
pub mod skill;

pub use config::{IntegrityPolicy, SkillTrust, SkillsConfig};
pub use diagnostic::{Diagnostic, Severity};
pub use discover::{
    DiscoveryConfig, default_user_roots, user_lock_from_process_env, user_roots_from_process_env,
};
pub use limits::SkillLimits;
pub use load::{MissingSkill, Shadowed};
pub use lock::{Integrity, LOCK_FILE_NAME, compute_skill_hash, global_lock_path};
pub use parse::{SkillManifest, parse_skill_md};
pub use registry::{ReloadReport, SkillEntry, SkillRegistry, SkillSet};
pub use render::{Activation, ContextPlan, RequestedSkill, SkillAllowedTools, SkillSnippet};
pub use skill::{Provenance, Skill, SkillLocation};

/// The skill file name.
pub const SKILL_FILE: &str = "SKILL.md";
