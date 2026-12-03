//! Skill discovery: where skills live and how a location is walked.
//!
//! ## Locations and precedence
//!
//! Highest precedence first; on a name collision the first one wins and the
//! others are reported as shadowed:
//!
//! 1. project: `<workspace>/.agents/skills/` (where `npx skills add -a universal`
//!    and most harnesses install), then every extra project directory in the
//!    configured order (default: `<workspace>/.claude/skills/`);
//! 2. user: `~/.agents/skills/` (where `npx skills add -g` actually installs for
//!    `universal` and the other `.agents/skills` agents, as observed with
//!    `skills@1.9.1`), then `$XDG_CONFIG_HOME/agents/skills/` (default
//!    `~/.config/agents/skills/`, the documented global path), then
//!    `$CLAUDE_CONFIG_DIR/skills/` (default `~/.claude/skills/`, the
//!    `claude-code` global target);
//! 3. built-in skills.
//!
//! ## Walking a location
//!
//! A location is walked level by level, at most three levels deep
//! (`<root>/<name>/SKILL.md`, `<root>/<category>/<name>/SKILL.md`,
//! `<root>/<c1>/<c2>/<name>/SKILL.md`), with the entries of every directory in
//! byte order, so the result never depends on directory iteration order. A
//! directory that contains `SKILL.md` is a skill and is not descended into: a
//! `SKILL.md` at a shallower level shadows anything nested below it. Entries
//! whose name starts with `.` are skipped.
//!
//! ## Symlinks
//!
//! The `skills` CLI may symlink agent directories to a canonical copy, so
//! symlinked directories are followed, with these rules:
//!
//! * every directory is identified by its canonical path; a directory already
//!   seen in the location (a loop or a second link to the same skill) is
//!   skipped, and the walk depth is capped, so loops cannot recurse;
//! * for **project** locations the location and every followed symlink must
//!   resolve inside the workspace root (a repository cannot point Craft at
//!   `~/.ssh`); for **user** locations targets may be anywhere (the user owns
//!   them);
//! * a broken symlink is reported and skipped;
//! * `SKILL.md` itself must resolve inside its skill directory.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use crate::diagnostic::Diagnostic;
use crate::limits::SkillLimits;
use crate::skill::{Provenance, SkillLocation};

/// Primary project location (relative to the workspace root).
pub const PROJECT_SKILLS_DIR: &str = ".agents/skills";
/// Default extra project location (the `claude-code` install target).
pub const CLAUDE_SKILLS_DIR: &str = ".claude/skills";
/// Deepest level at which `SKILL.md` is looked for.
pub const MAX_LEVELS: usize = 3;

/// Where to look for skills.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct DiscoveryConfig {
    /// Extra project directories (relative to the workspace root), searched
    /// after `.agents/skills/` in this order. Default: `.claude/skills`.
    pub extra_project_dirs: Vec<PathBuf>,
    /// User-level locations, highest precedence first. Default: none (use
    /// [`default_user_roots`] to fill it from the environment).
    pub user_roots: Vec<PathBuf>,
    /// The user-level lock file (`.skill-lock.json`, see
    /// [`crate::lock::global_lock_path`]). Default: none.
    pub user_lock: Option<PathBuf>,
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self {
            extra_project_dirs: vec![PathBuf::from(CLAUDE_SKILLS_DIR)],
            user_roots: Vec::new(),
            user_lock: None,
        }
    }
}

impl DiscoveryConfig {
    /// Only `.agents/skills/` in the project.
    #[must_use]
    pub fn without_extra_project_dirs(mut self) -> Self {
        self.extra_project_dirs.clear();
        self
    }

    /// Set the user locations.
    #[must_use]
    pub fn with_user_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.user_roots = roots;
        self
    }

    /// Project locations of `workspace`, highest precedence first. Extra
    /// directories that are absolute or contain `..` are ignored.
    #[must_use]
    pub fn project_locations(&self, workspace: &Path) -> Vec<SkillLocation> {
        let mut out = vec![SkillLocation {
            provenance: Provenance::Project,
            root: workspace.join(PROJECT_SKILLS_DIR),
            confine: Some(workspace.to_path_buf()),
        }];
        for rel in &self.extra_project_dirs {
            let safe = rel.is_relative()
                && rel
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)));
            if safe && rel.as_path() != Path::new(PROJECT_SKILLS_DIR) {
                out.push(SkillLocation {
                    provenance: Provenance::Project,
                    root: workspace.join(rel),
                    confine: Some(workspace.to_path_buf()),
                });
            }
        }
        out
    }

    /// User locations, highest precedence first.
    #[must_use]
    pub fn user_locations(&self) -> Vec<SkillLocation> {
        self.user_roots
            .iter()
            .map(|r| SkillLocation {
                provenance: Provenance::User,
                root: r.clone(),
                confine: None,
            })
            .collect()
    }
}

/// The user locations for an environment, highest precedence first:
/// `$HOME/.agents/skills`, `$XDG_CONFIG_HOME/agents/skills` (or
/// `$HOME/.config/agents/skills`), `$CLAUDE_CONFIG_DIR/skills` (or
/// `$HOME/.claude/skills`). Relative or empty variables are ignored.
#[must_use]
pub fn default_user_roots(env: &dyn Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let abs = |v: &str| {
        env(v)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let home = abs("HOME");
    let mut out = Vec::new();
    if let Some(h) = &home {
        out.push(h.join(".agents").join("skills"));
    }
    match (abs("XDG_CONFIG_HOME"), &home) {
        (Some(x), _) => out.push(x.join("agents").join("skills")),
        (None, Some(h)) => out.push(h.join(".config").join("agents").join("skills")),
        (None, None) => {}
    }
    match (abs("CLAUDE_CONFIG_DIR"), &home) {
        (Some(c), _) => out.push(c.join("skills")),
        (None, Some(h)) => out.push(h.join(".claude").join("skills")),
        (None, None) => {}
    }
    out
}

/// [`default_user_roots`] for the current process environment.
#[must_use]
pub fn user_roots_from_process_env() -> Vec<PathBuf> {
    default_user_roots(&|k| std::env::var_os(k))
}

/// The user-level lock file for the current process environment.
#[must_use]
pub fn user_lock_from_process_env() -> Option<PathBuf> {
    crate::lock::global_lock_path(&|k| std::env::var_os(k))
}

/// A directory that contains a `SKILL.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// The skill directory (as found).
    pub dir: PathBuf,
    /// Its canonical path.
    pub canonical: PathBuf,
    /// `/`-separated path relative to the location root.
    pub rel: String,
    /// The directory name.
    pub dir_name: String,
}

fn sorted_entries(
    dir: &Path,
    limits: &SkillLimits,
    diags: &mut Vec<Diagnostic>,
) -> Vec<(String, PathBuf)> {
    let Ok(read) = fs::read_dir(dir) else {
        diags.push(Diagnostic::warning(
            "unreadable_directory",
            dir,
            "the directory cannot be read",
        ));
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in read.flatten() {
        if out.len() >= limits.max_dir_entries {
            diags.push(Diagnostic::warning(
                "too_many_entries",
                dir,
                format!(
                    "more than {} entries; the rest are ignored",
                    limits.max_dir_entries
                ),
            ));
            break;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        out.push((name, entry.path()));
    }
    out.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    out
}

/// Resolve an entry to a directory, applying the symlink rules. `None` when it
/// is not a directory or must be skipped.
fn resolve_dir(
    path: &Path,
    confine: Option<&Path>,
    diags: &mut Vec<Diagnostic>,
) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() {
        let Ok(target) = fs::canonicalize(path) else {
            diags.push(Diagnostic::warning(
                "broken_symlink",
                path,
                "the symlink is broken; it is ignored",
            ));
            return None;
        };
        if let Some(c) = confine
            && !target.starts_with(c)
        {
            diags.push(
                Diagnostic::warning(
                    "symlink_escapes_workspace",
                    path,
                    format!(
                        "the symlink points outside the workspace ({}); it is ignored",
                        target.display()
                    ),
                )
                .with_hint("install the skill into the project instead of linking it"),
            );
            return None;
        }
        return target.is_dir().then_some(target);
    }
    if meta.is_dir() {
        return fs::canonicalize(path).ok();
    }
    None
}

/// Find the skill directories of one location (deterministic; see the module
/// docs). A location that does not exist yields nothing.
pub fn find_candidates(
    location: &SkillLocation,
    limits: &SkillLimits,
    diags: &mut Vec<Diagnostic>,
) -> Vec<Candidate> {
    let root = &location.root;
    if fs::symlink_metadata(root).is_err() {
        return Vec::new();
    }
    let confine = location
        .confine
        .as_ref()
        .map(|c| fs::canonicalize(c).unwrap_or_else(|_| c.clone()));
    let Some(canonical_root) = resolve_dir(root, confine.as_deref(), diags) else {
        if !diags.iter().any(|d| d.path == *root) {
            diags.push(Diagnostic::warning(
                "invalid_location",
                root,
                "the skills location is not a directory",
            ));
        }
        return Vec::new();
    };
    let mut seen = BTreeSet::from([canonical_root]);
    let mut out = Vec::new();
    let mut level: Vec<(PathBuf, String)> = vec![(root.clone(), String::new())];
    for depth in 1..=MAX_LEVELS {
        let mut next = Vec::new();
        for (dir, rel) in &level {
            for (name, path) in sorted_entries(dir, limits, diags) {
                if name.starts_with('.') {
                    continue;
                }
                let Some(canonical) = resolve_dir(&path, confine.as_deref(), diags) else {
                    continue;
                };
                if !seen.insert(canonical.clone()) {
                    diags.push(Diagnostic::info(
                        "duplicate_directory",
                        &path,
                        "the directory was already found through another path (symlink); skipped",
                    ));
                    continue;
                }
                let child_rel = if rel.is_empty() {
                    name.clone()
                } else {
                    format!("{rel}/{name}")
                };
                if path.join(crate::SKILL_FILE).is_file() {
                    if out.len() >= limits.max_skills_per_location {
                        diags.push(Diagnostic::warning(
                            "too_many_skills",
                            root,
                            format!(
                                "more than {} skills; the rest are ignored",
                                limits.max_skills_per_location
                            ),
                        ));
                        return out;
                    }
                    out.push(Candidate {
                        dir: path,
                        canonical,
                        rel: child_rel,
                        dir_name: name,
                    });
                } else if depth < MAX_LEVELS {
                    next.push((path, child_rel));
                }
            }
        }
        level = next;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_roots_follow_xdg_and_home() {
        let env = |k: &str| match k {
            "HOME" => Some(OsString::from("/home/u")),
            "XDG_CONFIG_HOME" => Some(OsString::from("/cfg")),
            _ => None,
        };
        assert_eq!(
            default_user_roots(&env),
            [
                PathBuf::from("/home/u/.agents/skills"),
                PathBuf::from("/cfg/agents/skills"),
                PathBuf::from("/home/u/.claude/skills")
            ]
        );
        let home_only = |k: &str| (k == "HOME").then(|| OsString::from("/home/u"));
        assert_eq!(
            default_user_roots(&home_only),
            [
                PathBuf::from("/home/u/.agents/skills"),
                PathBuf::from("/home/u/.config/agents/skills"),
                PathBuf::from("/home/u/.claude/skills")
            ]
        );
        assert_eq!(
            crate::lock::global_lock_path(&home_only),
            Some(PathBuf::from("/home/u/.agents/.skill-lock.json"))
        );
        let state = |k: &str| match k {
            "HOME" => Some(OsString::from("/home/u")),
            "XDG_STATE_HOME" => Some(OsString::from("/state")),
            _ => None,
        };
        assert_eq!(
            crate::lock::global_lock_path(&state),
            Some(PathBuf::from("/state/skills/.skill-lock.json"))
        );
        let relative = |k: &str| (k == "HOME").then(|| OsString::from("rel"));
        assert!(default_user_roots(&relative).is_empty());
    }

    #[test]
    fn project_locations_ignore_unsafe_extra_dirs() {
        let cfg = DiscoveryConfig {
            extra_project_dirs: vec![
                PathBuf::from(".claude/skills"),
                PathBuf::from("../escape"),
                PathBuf::from("/abs"),
                PathBuf::from(".agents/skills"),
            ],
            user_roots: Vec::new(),
            user_lock: None,
        };
        let locs = cfg.project_locations(Path::new("/w"));
        let roots: Vec<_> = locs.iter().map(|l| l.root.clone()).collect();
        assert_eq!(
            roots,
            [
                PathBuf::from("/w/.agents/skills"),
                PathBuf::from("/w/.claude/skills")
            ]
        );
        assert!(
            DiscoveryConfig::default()
                .without_extra_project_dirs()
                .project_locations(Path::new("/w"))
                .len()
                == 1
        );
    }
}
