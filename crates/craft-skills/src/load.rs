//! Loading locations: candidates to [`Skill`]s, lock-file state, duplicate
//! directories and name collisions.
//!
//! Loading never hashes skill contents (that is [`crate::SkillRegistry::verify`]'s
//! job); it consults a hash cache instead, so it is safe on a prompt-building
//! path. A skill with a lock entry whose hash is not cached is `pending`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::config::{IntegrityPolicy, SkillsConfig};
use crate::diagnostic::Diagnostic;
use crate::discover::{Candidate, find_candidates};
use crate::lock::{Integrity, LockFile, LockLookup, compare, inventory, read_bounded_string};
use crate::parse::parse_skill_md;
use crate::skill::{Provenance, Skill, SkillLocation};

/// Cache key of a skill directory's hash: `(newest mtime, total size, file count)`.
pub type HashKey = (u128, u64, usize);

/// Looks up a cached hash for `(canonical directory, key)`; `Err` is a cached
/// hashing failure.
pub type HashLookup<'a> = &'a dyn Fn(&Path, HashKey) -> Option<Result<String, String>>;

/// A skill that lost a name collision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Shadowed {
    /// The name.
    pub name: String,
    /// Directory of the skill that is used.
    pub winner: PathBuf,
    /// Provenance of the skill that is used.
    pub winner_provenance: Provenance,
    /// Directory of the skill that is hidden.
    pub hidden: PathBuf,
    /// Provenance of the skill that is hidden.
    pub hidden_provenance: Provenance,
}

/// A lock entry whose skill is not installed (the CLI's `missing`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MissingSkill {
    /// Name in the lock.
    pub name: String,
    /// Project lock or user-level lock.
    pub provenance: Provenance,
    /// `source` of the entry.
    pub source: Option<String>,
    /// `sourceType` of the entry.
    pub source_type: Option<String>,
}

/// Skills of one or more locations, in precedence order, collisions removed.
#[derive(Debug, Clone, Default)]
pub struct Layer {
    /// Skills by name.
    pub skills: BTreeMap<String, Arc<Skill>>,
    /// Collisions inside the layer.
    pub shadowed: Vec<Shadowed>,
    /// Lock entries without an installed skill.
    pub missing: Vec<MissingSkill>,
    /// Everything reported while loading.
    pub diagnostics: Vec<Diagnostic>,
    /// Canonical directories already loaded (a symlinked second location
    /// pointing at the same directory is counted once).
    seen: BTreeSet<PathBuf>,
}

impl Layer {
    /// Add a skill unless its directory was already loaded (dropped with an
    /// info diagnostic) or its name is taken (recorded as shadowed).
    pub fn insert(&mut self, skill: Arc<Skill>) {
        if !self.seen.insert(skill.canonical.clone()) {
            self.diagnostics.push(
                Diagnostic::info(
                    "duplicate_directory",
                    &skill.dir,
                    "the same skill directory was already loaded through another path (symlink)",
                )
                .for_skill(skill.name()),
            );
            return;
        }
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

fn lock_name(lock: &LockFile) -> &str {
    lock.path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("the lock file")
}

/// Load one candidate. `None` when `SKILL.md` cannot be parsed (the reasons
/// are in `diags`). `lock` is the lock file that applies to the location.
pub fn load_candidate(
    candidate: &Candidate,
    location: &SkillLocation,
    lock: Option<&LockFile>,
    config: &SkillsConfig,
    hashes: HashLookup<'_>,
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
    let entry = lock.and_then(|l| l.skills.get(&name));
    let integrity = match lock.map(|l| l.lookup(&name)) {
        None => Integrity::NoLockFile,
        Some(LockLookup::NoEntry) => Integrity::NoLockEntry,
        Some(LockLookup::Unverifiable(reason)) => Integrity::Unverified { reason },
        Some(LockLookup::Expected(expected)) => match &inv {
            None => Integrity::Unverified {
                reason: "the skill directory could not be inventoried".to_owned(),
            },
            Some(inv) => match hashes(&candidate.canonical, inv.cache_key()) {
                Some(actual) => compare(
                    expected,
                    actual
                        .map_err(|why| Diagnostic::error("unreadable_skill", &candidate.dir, why)),
                ),
                None => Integrity::Pending,
            },
        },
    };
    match &integrity {
        Integrity::Mismatch { expected, actual } => {
            let msg = format!(
                "the files do not match {} (expected {expected}, found {actual})",
                lock.map_or("the lock file", lock_name)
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
        canonical: candidate.canonical.clone(),
        integrity,
        lock_source: entry.and_then(|e| e.source.clone()),
        lock_source_type: entry.and_then(|e| e.source_type.clone()),
        file_count,
        size_bytes,
        problem,
        fingerprint: fp,
    })
}

/// Load the given locations (highest precedence first) into one layer.
/// `lock` applies to every location of the layer (the project lock for
/// project locations, the user-level lock for user locations).
#[must_use]
pub fn load_locations(
    locations: &[SkillLocation],
    lock: Option<&LockFile>,
    config: &SkillsConfig,
    hashes: HashLookup<'_>,
) -> Layer {
    let mut layer = Layer::default();
    let mut dir_names = BTreeSet::new();
    for location in locations {
        let candidates = find_candidates(location, &config.limits, &mut layer.diagnostics);
        for c in &candidates {
            dir_names.insert(c.dir_name.clone());
            let mut diags = Vec::new();
            let skill = load_candidate(c, location, lock, config, hashes, &mut diags);
            layer.diagnostics.append(&mut diags);
            if let Some(skill) = skill {
                layer.insert(Arc::new(skill));
            }
        }
    }
    if let (Some(lock), Some(first)) = (lock, locations.first()) {
        for (name, entry) in &lock.skills {
            if !layer.skills.contains_key(name) && !dir_names.contains(name) {
                layer.missing.push(MissingSkill {
                    name: name.clone(),
                    provenance: first.provenance,
                    source: entry.source.clone(),
                    source_type: entry.source_type.clone(),
                });
            }
        }
    }
    layer
}
