//! [`SkillRegistry`]: the loaded skills of the user and of every workspace
//! that was asked about.
//!
//! * **Cheap to clone** (`Arc` inside) and safe to share between tasks.
//! * **No background work.** Nothing watches the file system. A location is
//!   scanned the first time it is needed and again on [`SkillRegistry::reload`]
//!   (`skill.list` reloads; a turn that names a skill the registry does not
//!   know reloads once).
//! * **Hashing is lazy.** Scanning never hashes skill contents; it uses a
//!   cache keyed by `(canonical directory, newest mtime, total size, file
//!   count)`. [`SkillRegistry::verify`] hashes the skills whose lock state is
//!   `pending` (the daemon calls it from `skill.list` on a blocking thread),
//!   so a prompt is never built behind a 25 MB hash.
//! * **Duplicates.** The same directory reached through two paths (the CLI's
//!   `.claude/skills/<name> -> ../../.agents/skills/<name>` link) is loaded
//!   once.
//! * **Bounded.** At most `limits.max_cached_workspaces` workspaces are kept
//!   (least recently used are dropped). All file I/O is synchronous and
//!   bounded; async callers run it on a blocking thread.
//!
//! ## Precedence
//!
//! In a **trusted** workspace project skills win over user skills, which win
//! over built-in skills. In an **untrusted** workspace the trusted sources win
//! (user, then built-in, then project): a repository cannot hijack the name of
//! a skill the user installed, so activating `code-review` always means the
//! user's `code-review` there. Every hidden skill is reported in
//! [`SkillSet::shadowed`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::Serialize;

use crate::config::SkillsConfig;
use crate::diagnostic::Diagnostic;
use crate::load::{HashKey, Layer, MissingSkill, Shadowed, load_locations};
use crate::lock::{Integrity, hash_inventory, inventory, read_lock_at, read_lock_file};
use crate::parse::parse_skill_md;
use crate::skill::{Provenance, Skill};

/// A skill as seen from one workspace.
#[derive(Debug, Clone, PartialEq)]
pub struct SkillEntry {
    /// The skill.
    pub skill: Arc<Skill>,
    /// User and built-in skills are trusted; project skills only when the
    /// caller trusts the workspace.
    pub trusted: bool,
}

impl SkillEntry {
    /// The name.
    #[must_use]
    pub fn name(&self) -> &str {
        self.skill.name()
    }

    /// True when the skill can be activated.
    #[must_use]
    pub fn available(&self) -> bool {
        self.skill.available()
    }
}

/// The skills visible from one workspace (or from no workspace: user and
/// built-in skills only).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SkillSet {
    /// The workspace.
    pub workspace: Option<PathBuf>,
    /// True when the workspace's project skills are trusted.
    pub workspace_trusted: bool,
    /// Skills by name.
    pub entries: BTreeMap<String, SkillEntry>,
    /// Skills hidden by a name collision.
    pub shadowed: Vec<Shadowed>,
    /// Lock entries (project or user-level lock) without an installed skill.
    pub missing: Vec<MissingSkill>,
    /// Everything reported while loading.
    pub diagnostics: Vec<Diagnostic>,
}

impl SkillSet {
    /// Every skill, sorted by name.
    #[must_use]
    pub fn list(&self) -> Vec<&SkillEntry> {
        self.entries.values().collect()
    }

    /// One skill.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&SkillEntry> {
        self.entries.get(name)
    }
}

/// What a reload changed.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ReloadReport {
    /// Names that appeared.
    pub added: Vec<String>,
    /// Names that disappeared.
    pub removed: Vec<String>,
    /// Names whose `SKILL.md`, location, integrity or availability changed.
    pub changed: Vec<String>,
    /// Diagnostics of the reloaded view.
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Default)]
struct Cache {
    user: Option<Arc<Layer>>,
    projects: BTreeMap<PathBuf, (u64, Arc<Layer>)>,
    clock: u64,
}

type HashCache = BTreeMap<PathBuf, (HashKey, Result<String, String>)>;

/// Most cached skill hashes.
const MAX_CACHED_HASHES: usize = 4_096;

#[derive(Debug)]
struct Inner {
    config: SkillsConfig,
    builtin: Layer,
    cache: Mutex<Cache>,
    hashes: Mutex<HashCache>,
}

/// Loaded skills; see the module docs.
#[derive(Debug, Clone)]
pub struct SkillRegistry {
    inner: Arc<Inner>,
}

fn workspace_key(ws: &Path) -> PathBuf {
    std::fs::canonicalize(ws).unwrap_or_else(|_| ws.to_path_buf())
}

impl SkillRegistry {
    /// A registry without built-in skills.
    #[must_use]
    pub fn new(config: SkillsConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                builtin: Layer::default(),
                cache: Mutex::new(Cache::default()),
                hashes: Mutex::new(HashCache::new()),
            }),
        }
    }

    /// A registry with built-in skills, given as `(name, SKILL.md text)`.
    /// Built-in skills that do not parse are reported and skipped.
    #[must_use]
    pub fn with_builtin(config: SkillsConfig, builtin: &[(&str, &str)]) -> Self {
        let mut layer = Layer::default();
        for (name, text) in builtin {
            let path = PathBuf::from(format!("builtin:{name}/SKILL.md"));
            match parse_skill_md(&path, text, Some(name), &config.limits) {
                Ok(p) => {
                    layer.diagnostics.extend(p.warnings);
                    layer.insert(Arc::new(Skill {
                        fingerprint: format!("builtin:{name}:{}", text.len()),
                        manifest: p.manifest,
                        body: p.body,
                        provenance: Provenance::BuiltIn,
                        location: PathBuf::from("builtin:"),
                        dir: PathBuf::from(format!("builtin:{name}")),
                        canonical: PathBuf::from(format!("builtin:{name}")),
                        integrity: Integrity::NoLockFile,
                        lock_source: None,
                        lock_source_type: None,
                        file_count: 1,
                        size_bytes: u64::try_from(text.len()).unwrap_or(u64::MAX),
                        problem: None,
                    }));
                }
                Err(e) => layer.diagnostics.extend(e),
            }
        }
        Self {
            inner: Arc::new(Inner {
                config,
                builtin: layer,
                cache: Mutex::new(Cache::default()),
                hashes: Mutex::new(HashCache::new()),
            }),
        }
    }

    /// The configuration.
    #[must_use]
    pub fn config(&self) -> &SkillsConfig {
        &self.inner.config
    }

    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.inner
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn hashes(&self) -> MutexGuard<'_, HashCache> {
        self.inner
            .hashes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn cached_hash(&self, dir: &Path, key: HashKey) -> Option<Result<String, String>> {
        match self.hashes().get(dir) {
            Some((k, h)) if *k == key => Some(h.clone()),
            _ => None,
        }
    }

    fn load_user(&self) -> Layer {
        let config = &self.inner.config;
        let (lock, lock_diag) = match &config.discovery.user_lock {
            Some(path) => match read_lock_at(path, &config.limits) {
                Ok(l) => (l, None),
                Err(d) => (None, Some(d)),
            },
            None => (None, None),
        };
        let mut layer = load_locations(
            &config.discovery.user_locations(),
            lock.as_ref(),
            config,
            &|d, k| self.cached_hash(d, k),
        );
        if let Some(d) = lock_diag {
            layer.diagnostics.insert(0, d);
        }
        layer
    }

    fn load_project(&self, ws: &Path) -> Layer {
        let config = &self.inner.config;
        let (lock, lock_diag) = match read_lock_file(ws, &config.limits) {
            Ok(l) => (l, None),
            Err(d) => (None, Some(d)),
        };
        let mut layer = load_locations(
            &config.discovery.project_locations(ws),
            lock.as_ref(),
            config,
            &|d, k| self.cached_hash(d, k),
        );
        if let Some(d) = lock_diag {
            layer.diagnostics.insert(0, d);
        }
        layer
    }

    fn store_project(&self, key: PathBuf, layer: Arc<Layer>) {
        let mut cache = self.cache();
        cache.clock += 1;
        let stamp = cache.clock;
        cache.projects.insert(key, (stamp, layer));
        let max = self.inner.config.limits.max_cached_workspaces.max(1);
        while cache.projects.len() > max {
            let Some(oldest) = cache
                .projects
                .iter()
                .min_by_key(|(_, (s, _))| *s)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            cache.projects.remove(&oldest);
        }
    }

    fn layers(&self, ws: Option<&Path>) -> (Arc<Layer>, Option<Arc<Layer>>) {
        let (user, project) = {
            let mut cache = self.cache();
            cache.clock += 1;
            let stamp = cache.clock;
            let project = ws.and_then(|w| {
                cache.projects.get_mut(&workspace_key(w)).map(|(s, l)| {
                    *s = stamp;
                    Arc::clone(l)
                })
            });
            (cache.user.clone(), project)
        };
        let user = user.unwrap_or_else(|| {
            let layer = Arc::new(self.load_user());
            self.cache().user = Some(Arc::clone(&layer));
            layer
        });
        let project = match (ws, project) {
            (Some(w), None) => {
                let layer = Arc::new(self.load_project(w));
                self.store_project(workspace_key(w), Arc::clone(&layer));
                Some(layer)
            }
            (_, p) => p,
        };
        (user, project)
    }

    fn merge(&self, ws: Option<&Path>, user: &Layer, project: Option<&Layer>) -> SkillSet {
        let trusted_ws = ws.is_some_and(|w| self.inner.config.trust.trusts(w));
        let mut merged = Layer::default();
        let builtin = &self.inner.builtin;
        let mut order: Vec<&Layer> = Vec::new();
        if trusted_ws {
            order.extend(project);
            order.push(user);
            order.push(builtin);
        } else {
            order.push(user);
            order.push(builtin);
            order.extend(project);
        }
        let mut diagnostics = Vec::new();
        let mut shadowed = Vec::new();
        let mut missing = Vec::new();
        for layer in [project, Some(user), Some(builtin)].into_iter().flatten() {
            diagnostics.extend(layer.diagnostics.iter().cloned());
            shadowed.extend(layer.shadowed.iter().cloned());
            missing.extend(layer.missing.iter().cloned());
        }
        for layer in order {
            for skill in layer.skills.values() {
                merged.insert(Arc::clone(skill));
            }
        }
        diagnostics.append(&mut merged.diagnostics);
        shadowed.append(&mut merged.shadowed);
        let entries = merged
            .skills
            .into_iter()
            .map(|(name, skill)| {
                let trusted = skill.provenance != Provenance::Project || trusted_ws;
                (name, SkillEntry { skill, trusted })
            })
            .collect();
        SkillSet {
            workspace: ws.map(Path::to_path_buf),
            workspace_trusted: trusted_ws,
            entries,
            shadowed,
            missing,
            diagnostics,
        }
    }

    /// Hash every visible skill whose lock state is `pending` (bounded reads,
    /// synchronous: run it on a blocking thread), cache the results and
    /// rescan so the new states apply. Returns how many skills were hashed.
    /// Never called while building a prompt.
    pub fn verify(&self, workspace: Option<&Path>) -> usize {
        let set = self.resolve_for(workspace);
        let limits = &self.inner.config.limits;
        let mut hashed = 0;
        for e in set.entries.values() {
            if e.skill.integrity != Integrity::Pending {
                continue;
            }
            let (key, result) = match inventory(&e.skill.dir, limits) {
                Ok(inv) => (
                    inv.cache_key(),
                    hash_inventory(&inv, limits).map_err(|d| d.message),
                ),
                Err(d) => ((0, 0, 0), Err(d.message)),
            };
            let mut cache = self.hashes();
            if cache.len() >= MAX_CACHED_HASHES
                && let Some(first) = cache.keys().next().cloned()
            {
                cache.remove(&first);
            }
            cache.insert(e.skill.canonical.clone(), (key, result));
            hashed += 1;
        }
        if hashed > 0 {
            let _ = self.reload(workspace);
        }
        hashed
    }

    /// [`Self::reload`] followed by [`Self::verify`]: what `skill.list` does.
    /// The report's diagnostics describe the verified state.
    #[must_use]
    pub fn reload_and_verify(&self, workspace: Option<&Path>) -> ReloadReport {
        let mut report = self.reload(workspace);
        if self.verify(workspace) > 0 {
            report.diagnostics = self.resolve_for(workspace).diagnostics;
        }
        report
    }

    /// The skills visible from `workspace` (loads locations not loaded yet).
    #[must_use]
    pub fn resolve_for(&self, workspace: Option<&Path>) -> SkillSet {
        let (user, project) = self.layers(workspace);
        self.merge(workspace, &user, project.as_deref())
    }

    /// Like [`Self::resolve_for`], but reloads once when one of `names` is
    /// unknown (a skill installed since the last scan).
    #[must_use]
    pub fn resolve_with(&self, workspace: Option<&Path>, names: &[String]) -> SkillSet {
        let set = self.resolve_for(workspace);
        if names.iter().all(|n| set.entries.contains_key(n)) {
            return set;
        }
        let _ = self.reload(workspace);
        self.resolve_for(workspace)
    }

    /// Every skill visible from `workspace`, sorted by name.
    #[must_use]
    pub fn list(&self, workspace: Option<&Path>) -> Vec<SkillEntry> {
        self.resolve_for(workspace).entries.into_values().collect()
    }

    /// One skill visible from `workspace`.
    #[must_use]
    pub fn get(&self, workspace: Option<&Path>, name: &str) -> Option<SkillEntry> {
        self.resolve_for(workspace).entries.remove(name)
    }

    /// Rescan the user locations and (when given) the workspace, and report
    /// what changed compared with the previous scan.
    #[must_use]
    pub fn reload(&self, workspace: Option<&Path>) -> ReloadReport {
        let (old_user, old_project) = {
            let cache = self.cache();
            (
                cache.user.clone(),
                workspace.and_then(|w| {
                    cache
                        .projects
                        .get(&workspace_key(w))
                        .map(|(_, l)| Arc::clone(l))
                }),
            )
        };
        let before = match &old_user {
            Some(u) => self.merge(workspace, u, old_project.as_deref()).entries,
            None => BTreeMap::new(),
        };
        let user = Arc::new(self.load_user());
        self.cache().user = Some(Arc::clone(&user));
        let project = workspace.map(|w| {
            let layer = Arc::new(self.load_project(w));
            self.store_project(workspace_key(w), Arc::clone(&layer));
            layer
        });
        let after = self.merge(workspace, &user, project.as_deref());
        let mut report = ReloadReport {
            diagnostics: after.diagnostics.clone(),
            ..ReloadReport::default()
        };
        for (name, entry) in &after.entries {
            match before.get(name) {
                None => report.added.push(name.clone()),
                Some(old) if old.skill.fingerprint != entry.skill.fingerprint => {
                    report.changed.push(name.clone());
                }
                Some(_) => {}
            }
        }
        report.removed = before
            .keys()
            .filter(|n| !after.entries.contains_key(*n))
            .cloned()
            .collect();
        report
    }
}
