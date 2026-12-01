//! Loading one location: candidates to [`Skill`]s, with integrity checks and
//! in-location name collisions.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::config::{IntegrityPolicy, SkillsConfig};
use crate::diagnostic::Diagnostic;
use crate::discover::{Candidate, find_candidates};
use crate::lock::{Integrity, LockFile, hash_inventory, inventory, read_bounded_string};
use crate::parse::parse_skill_md;
use crate::skill::{Provenance, Skill, SkillLocation};

/// A skill that lost a name collision.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Shadowed {
    /// The name.
    pub name: String,
    /// Directory of the skill that is used.
    pub winner: std::path::PathBuf,
    /// Provenance of the skill that is used.
    pub winner_provenance: Provenance,
    /// Directory of the skill that is hidden.
    pub hidden: std::path::PathBuf,
    /// Provenance of the skill that is hidden.
    pub hidden_provenance: Provenance,
}

/// Skills of one or more locations, in precedence order, collisions removed.
#[derive(Debug, Clone, Default)]
pub struct Layer {
    /// Skills by name.
    pub skills: BTreeMap<String, Arc<Skill>>,
    /// Collisions inside the layer.
    pub shadowed: Vec<Shadowed>,
    /// Everything reported while loading.
    pub diagnostics: Vec<Diagnostic>,
}

impl Layer {
    /// Add a skill unless the name is taken (then record the shadowing).
    pub fn insert(&mut self, skill: Arc<Skill>) {
        match self.skills.get(skill.name()) {
            Some(winner) => {
                self.diagnostics.push(
                    Diagnostic::info(
                        "shadowed_skill",
                        &skill.dir,
                        format!(
                            "hidden by the {} skill at {}",
                            winner.provenance.label(),
                            winner.dir.display()
                        ),
                    )
                    .for_skill(skill.name()),
                );
                self.shadowed.push(Shadowed {
                    name: skill.name().to_owned(),
                    winner: winner.dir.clone(),
                    winner_provenance: winner.provenance,
                    hidden: skill.dir.clone(),
                    hidden_provenance: skill.provenance,
                });
            }
            None => {
                self.skills.insert(skill.name().to_owned(), skill);
            }
        }
    }
}

fn fingerprint(skill_md: &str, dir: &Path, integrity: &Integrity, problem: Option<&str>) -> String {
    let mut h = Sha256::new();
    h.update(skill_md.as_bytes());
    h.update([0]);
    h.update(dir.to_string_lossy().as_bytes());
    h.update([0]);
    h.update(integrity.label().as_bytes());
    h.update([0]);
    h.update(problem.unwrap_or("").as_bytes());
    let digest = h.finalize();
    digest.iter().take(12).fold(String::new(), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Load one candidate. `None` when `SKILL.md` cannot be parsed (the reasons
/// are in `diags`).
pub fn load_candidate(
    candidate: &Candidate,
    location: &SkillLocation,
    lock: Option<&LockFile>,
    config: &SkillsConfig,
    diags: &mut Vec<Diagnostic>,
) -> Option<Skill> {
    let limits = &config.limits;
    let skill_md = candidate.dir.join(crate::SKILL_FILE);
    match fs::canonicalize(&skill_md) {
        Ok(c) if c.starts_with(&candidate.canonical) => {}
        Ok(_) => {
            diags.push(Diagnostic::error(
                "skill_file_escapes",
                &skill_md,
                "SKILL.md is a symlink that points outside its skill directory; the skill is ignored",
            ));
            return None;
        }
        Err(e) => {
            diags.push(Diagnostic::error(
                "unreadable_skill",
                &skill_md,
                e.to_string(),
            ));
            return None;
        }
    }
    let text = match read_bounded_string(&skill_md, limits.max_skill_md_bytes) {
        Ok(t) => t,
        Err(why) => {
            diags.push(
                Diagnostic::error("unreadable_skill", &skill_md, why)
                    .with_hint("SKILL.md must be UTF-8 and at most the configured size"),
            );
            return None;
        }
    };
    let parsed = match parse_skill_md(&skill_md, &text, Some(&candidate.dir_name), limits) {
        Ok(p) => p,
        Err(errors) => {
            diags.extend(errors);
            return None;
        }
    };
    diags.extend(parsed.warnings);
    let manifest = parsed.manifest;
    let name = manifest.name.clone();
    if manifest.internal && !config.include_internal {
        diags.push(
            Diagnostic::info(
                "internal_skill",
                &skill_md,
                "internal skill hidden (enable internal skills to use it)",
            )
            .for_skill(&name),
        );
        return None;
    }

    let mut problem = None;
    let (file_count, size_bytes, inv) = match inventory(&candidate.dir, limits) {
        Ok(inv) => (inv.files.len(), inv.total_bytes, Some(inv)),
        Err(d) => {
            problem = Some(d.message.clone());
            diags.push(d.for_skill(&name));
            (0, 0, None)
        }
    };
    let integrity = match (location.provenance, lock, &inv) {
        (Provenance::Project, Some(lock), Some(inv)) => {
            lock.integrity_for(&name, || hash_inventory(inv, limits))
        }
        (Provenance::Project, Some(_), None) => Integrity::Unverified {
            reason: "the skill directory could not be inventoried".to_owned(),
        },
        _ => Integrity::NoLockFile,
    };
    match &integrity {
        Integrity::Mismatch { expected, actual } => {
            let msg = format!(
                "the files do not match skills-lock.json (expected {expected}, found {actual})"
            );
            let hint =
                "reinstall with `npx skills install`, or update the lock with `npx skills update`";
            match config.integrity {
                IntegrityPolicy::Enforce => {
                    diags.push(
                        Diagnostic::error("integrity_mismatch", &candidate.dir, &msg)
                            .for_skill(&name)
                            .with_hint(hint),
                    );
                    problem.get_or_insert(msg);
                }
                IntegrityPolicy::Warn => diags.push(
                    Diagnostic::warning("integrity_mismatch", &candidate.dir, msg)
                        .for_skill(&name)
                        .with_hint(hint),
                ),
            }
        }
        Integrity::Unverified { reason } => diags.push(
            Diagnostic::warning("integrity_unverified", &candidate.dir, reason.clone())
                .for_skill(&name),
        ),
        _ => {}
    }
    let fp = fingerprint(&text, &candidate.dir, &integrity, problem.as_deref());
    Some(Skill {
        manifest,
        body: parsed.body,
        provenance: location.provenance,
        location: location.root.clone(),
        dir: candidate.dir.clone(),
        integrity,
        file_count,
        size_bytes,
        problem,
        fingerprint: fp,
    })
}

/// Load the given locations (highest precedence first) into one layer.
/// `lock` applies to project skills.
#[must_use]
pub fn load_locations(
    locations: &[SkillLocation],
    lock: Option<&LockFile>,
    config: &SkillsConfig,
) -> Layer {
    let mut layer = Layer::default();
    for location in locations {
        let candidates = find_candidates(location, &config.limits, &mut layer.diagnostics);
        for c in &candidates {
            let mut diags = Vec::new();
            if let Some(skill) = load_candidate(c, location, lock, config, &mut diags) {
                layer.diagnostics.append(&mut diags);
                layer.insert(Arc::new(skill));
            } else {
                layer.diagnostics.append(&mut diags);
            }
        }
    }
    layer
}
