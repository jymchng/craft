//! Agent Skills: the registry behind the runner's skill provider and the
//! server's `skill.list`.
//!
//! The configuration comes from [`ComposeOptions::skills`](super::ComposeOptions):
//! the library default has **no user locations and trusts no workspace**, so
//! embedders and tests never read the real home directory. The daemon binary
//! fills the user locations from the environment (`~/.agents/skills`,
//! `$XDG_CONFIG_HOME/agents/skills`, `~/.claude/skills`) and the user-level
//! lock (`$XDG_STATE_HOME/skills/.skill-lock.json` or
//! `~/.agents/.skill-lock.json`), and trusts project skills only with
//! `--trust-project-skills`. Nothing is scanned here: locations are read on
//! first use and on `skill.list` (see `craft_skills::registry`).

use craft_skills::{SkillRegistry, SkillsConfig};

use crate::adapters::SkillsAdapter;

/// Build the skills adapter (no I/O).
#[must_use]
pub fn build(config: &SkillsConfig) -> SkillsAdapter {
    SkillsAdapter::new(SkillRegistry::new(config.clone()))
}
