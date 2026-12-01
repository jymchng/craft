//! `skills-lock.json` and the content hash of a skill directory.
//!
//! The hash follows the `skills` CLI (README "Lock File Content Hash"):
//!
//! 1. collect every file of the skill folder, except entries named
//!    `metadata.json` (file or directory, any depth) and the `.git`,
//!    `__pycache__` and `__pypackages__` directories; a symlink counts as its
//!    target under the link's own name, a symlink that is broken, loops or
//!    points outside the skill folder is left out; a skill with a file name
//!    that is not UTF-8 cannot be hashed (the CLI cannot install it either);
//! 2. paths are relative, `/`-separated;
//! 3. text files (no NUL byte) have CRLF replaced by LF, binary files are
//!    unchanged;
//! 4. files are sorted by the UTF-8 bytes of their path;
//! 5. for each file `path`, NUL, the decimal content length, NUL and the
//!    content are fed into one SHA-256;
//! 6. the result is the lowercase hex digest.
//!
//! Every walk and read is bounded by [`SkillLimits`]. Behaviour and the edge
//! cases were cross-checked against `skills@1.9.1` (`docs/research/skills-cli-study.md`
//! section 4; its edge-case vector is a test).
//!
//! Two lock files exist: the project `skills-lock.json` (version 2,
//! `computedHash`) and the user-level `.skill-lock.json` (version 3,
//! `skillFolderHash`, in `$XDG_STATE_HOME/skills/` or `~/.agents/`). Both use
//! the same hash. Craft only reads them.
//!
//! Hashing is never done on a prompt-building path: the registry hashes on
//! explicit verification (`skill.list`) and caches the result by
//! `(canonical directory, newest mtime, total size, file count)`.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::diagnostic::Diagnostic;
use crate::limits::SkillLimits;

/// File name of the project lock file (at the workspace root).
pub const LOCK_FILE_NAME: &str = "skills-lock.json";

/// File name of the user-level lock file.
pub const GLOBAL_LOCK_FILE_NAME: &str = ".skill-lock.json";

const EXCLUDED_DIRS: [&str; 3] = [".git", "__pycache__", "__pypackages__"];
const EXCLUDED_NAME: &str = "metadata.json";

/// Integrity of an installed skill relative to the lock file. Labels use the
/// `skills` CLI vocabulary (`tracked`, `modified`, `untracked`,
/// `unverifiable`) plus `pending` (not hashed yet).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Integrity {
    /// The content hash matches the lock entry.
    Verified,
    /// The content differs from what was installed.
    Mismatch {
        /// Hash recorded in the lock file.
        expected: String,
        /// Hash of the files on disk.
        actual: String,
    },
    /// The lock file has no entry for this skill.
    NoLockEntry,
    /// No lock file applies (no `skills-lock.json`, or a user-level skill).
    NoLockFile,
    /// The lock entry cannot be checked (version 1 lock, empty or malformed
    /// hash, unreadable files, non-UTF-8 file names).
    Unverified {
        /// Why.
        reason: String,
    },
    /// There is a lock entry but the files have not been hashed yet (hashing
    /// happens on verification, never while building a prompt).
    Pending,
}

impl Integrity {
    /// The lock state in the CLI's vocabulary: `tracked` (matches),
    /// `modified` (differs), `untracked` (no lock entry or no lock file),
    /// `unverifiable`, or `pending` (not hashed yet).
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Verified => "tracked",
            Self::Mismatch { .. } => "modified",
            Self::NoLockEntry | Self::NoLockFile => "untracked",
            Self::Unverified { .. } => "unverifiable",
            Self::Pending => "pending",
        }
    }
}

/// What the lock says about one skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockLookup {
    /// No entry.
    NoEntry,
    /// An entry that cannot be checked, and why.
    Unverifiable(String),
    /// The expected hash (lowercase hex).
    Expected(String),
}

/// One entry of the lock file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockEntry {
    /// Where the skill came from.
    pub source: Option<String>,
    /// `github`, `local`, ...
    pub source_type: Option<String>,
    /// The recorded content hash (`computedHash` in the project lock,
    /// `skillFolderHash` in the user-level lock).
    pub computed_hash: Option<String>,
}

/// A parsed `skills-lock.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockFile {
    /// Path it was read from.
    pub path: PathBuf,
    /// Format version.
    pub version: u64,
    /// Entries by skill name.
    pub skills: BTreeMap<String, LockEntry>,
}

impl LockFile {
    /// Parse the text of a lock file.
    ///
    /// # Errors
    ///
    /// A diagnostic when the JSON or its shape is invalid.
    pub fn parse(path: &Path, text: &str) -> Result<Self, Diagnostic> {
        let value: Value = serde_json::from_str(text).map_err(|e| {
            Diagnostic::error("invalid_lock_file", path, format!("not valid JSON: {e}"))
        })?;
        let Value::Object(obj) = value else {
            return Err(Diagnostic::error(
                "invalid_lock_file",
                path,
                "the lock file must be a JSON object",
            ));
        };
        let version = obj.get("version").and_then(Value::as_u64).unwrap_or(1);
        let mut skills = BTreeMap::new();
        if let Some(Value::Object(entries)) = obj.get("skills") {
            for (name, entry) in entries {
                let field = |k: &str| entry.get(k).and_then(Value::as_str).map(str::to_owned);
                skills.insert(
                    name.clone(),
                    LockEntry {
                        source: field("source"),
                        source_type: field("sourceType"),
                        computed_hash: field("computedHash")
                            .or_else(|| field("skillFolderHash")),
                    },
                );
            }
        }
        Ok(Self {
            path: path.to_path_buf(),
            version,
            skills,
        })
    }

    /// What the lock says about `name`. Versions 2 (project) and 3 (user
    /// level) are checked; version 1 used a different hash and is
    /// unverifiable.
    #[must_use]
    pub fn lookup(&self, name: &str) -> LockLookup {
        let Some(entry) = self.skills.get(name) else {
            return LockLookup::NoEntry;
        };
        if !matches!(self.version, 2 | 3) {
            return LockLookup::Unverifiable(format!(
                "lock file version {} cannot be verified (expected 2 or 3); run `npx skills \
                 install` to upgrade it",
                self.version
            ));
        }
        match &entry.computed_hash {
            Some(h) if is_sha256_hex(h) => LockLookup::Expected(h.to_ascii_lowercase()),
            Some(h) if h.is_empty() => {
                LockLookup::Unverifiable("the lock entry has an empty hash".to_owned())
            }
            _ => LockLookup::Unverifiable("the lock entry has no valid hash".to_owned()),
        }
    }

    /// Check a skill against its entry. `compute` is only called when there is
    /// a checkable entry.
    pub fn integrity_for(
        &self,
        name: &str,
        compute: impl FnOnce() -> Result<String, Diagnostic>,
    ) -> Integrity {
        match self.lookup(name) {
            LockLookup::NoEntry => Integrity::NoLockEntry,
            LockLookup::Unverifiable(reason) => Integrity::Unverified { reason },
            LockLookup::Expected(expected) => compare(expected, compute()),
        }
    }
}

/// Compare an expected hash with a computed one.
#[must_use]
pub fn compare(expected: String, actual: Result<String, Diagnostic>) -> Integrity {
    match actual {
        Ok(actual) if actual == expected => Integrity::Verified,
        Ok(actual) => Integrity::Mismatch { expected, actual },
        Err(d) => Integrity::Unverified { reason: d.message },
    }
}

/// The user-level lock written by `npx skills add -g`:
/// `$XDG_STATE_HOME/skills/.skill-lock.json` when `XDG_STATE_HOME` is set
/// (and absolute), else `~/.agents/.skill-lock.json`.
#[must_use]
pub fn global_lock_path(env: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let abs = |v: &str| {
        env(v)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    match abs("XDG_STATE_HOME") {
        Some(x) => Some(x.join("skills").join(GLOBAL_LOCK_FILE_NAME)),
        None => abs("HOME").map(|h| h.join(".agents").join(GLOBAL_LOCK_FILE_NAME)),
    }
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Read `<workspace>/skills-lock.json`.
///
/// `Ok(None)` when there is no lock file.
///
/// # Errors
///
/// A diagnostic when the file is unreadable, too large or invalid.
pub fn read_lock_file(
    workspace: &Path,
    limits: &SkillLimits,
) -> Result<Option<LockFile>, Diagnostic> {
    read_lock_at(&workspace.join(LOCK_FILE_NAME), limits)
}

/// Read a lock file at `path` (`Ok(None)` when it does not exist).
///
/// # Errors
///
/// A diagnostic when the file is unreadable, too large or invalid.
pub fn read_lock_at(path: &Path, limits: &SkillLimits) -> Result<Option<LockFile>, Diagnostic> {
    let path = path.to_path_buf();
    let meta = match fs::metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(Diagnostic::error(
                "unreadable_lock_file",
                &path,
                e.to_string(),
            ));
        }
    };
    if !meta.is_file() {
        return Err(Diagnostic::error(
            "invalid_lock_file",
            &path,
            "the lock file is not a regular file",
        ));
    }
    let text = read_bounded_string(&path, limits.max_lock_bytes)
        .map_err(|why| Diagnostic::error("unreadable_lock_file", &path, why))?;
    LockFile::parse(&path, &text).map(Some)
}

/// Read a file as UTF-8, failing when it is larger than `max` bytes.
///
/// # Errors
///
/// A human-readable reason.
pub fn read_bounded_string(path: &Path, max: u64) -> Result<String, String> {
    let bytes = read_bounded(path, max)?;
    String::from_utf8(bytes).map_err(|_| "the file is not valid UTF-8".to_owned())
}

fn read_bounded(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    file.take(max.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if u64::try_from(buf.len()).unwrap_or(u64::MAX) > max {
        return Err(format!("the file is larger than {max} bytes"));
    }
    Ok(buf)
}

/// One file of a skill directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryFile {
    /// `/`-separated path relative to the skill directory.
    pub rel: String,
    /// Path to read (through symlinks).
    pub path: PathBuf,
    /// Size on disk.
    pub len: u64,
}

/// Every file of a skill directory that the hash covers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Inventory {
    /// Files, sorted by the UTF-8 bytes of `rel`.
    pub files: Vec<InventoryFile>,
    /// Sum of the file sizes.
    pub total_bytes: u64,
    /// Newest modification time of any file or directory walked
    /// (nanoseconds since the epoch), for the hash cache key.
    pub newest_mtime_ns: u128,
}

impl Inventory {
    /// The hash cache key: `(newest mtime, total size, file count)`.
    #[must_use]
    pub fn cache_key(&self) -> (u128, u64, usize) {
        (self.newest_mtime_ns, self.total_bytes, self.files.len())
    }
}

fn mtime_ns(meta: &fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos())
}

/// Walk a skill directory (bounded, symlink-safe; see the module docs).
///
/// # Errors
///
/// A diagnostic when the directory is unreadable or exceeds a limit.
pub fn inventory(dir: &Path, limits: &SkillLimits) -> Result<Inventory, Diagnostic> {
    let root = fs::canonicalize(dir)
        .map_err(|e| Diagnostic::error("unreadable_skill", dir, e.to_string()))?;
    let mut inv = Inventory::default();
    // (directory to read, relative prefix, depth, canonical ancestors)
    let mut stack: Vec<(PathBuf, String, usize, Vec<PathBuf>)> =
        vec![(root.clone(), String::new(), 0, vec![root.clone()])];
    while let Some((path, prefix, depth, ancestors)) = stack.pop() {
        if let Ok(meta) = fs::metadata(&path) {
            inv.newest_mtime_ns = inv.newest_mtime_ns.max(mtime_ns(&meta));
        }
        let entries = fs::read_dir(&path)
            .map_err(|e| Diagnostic::error("unreadable_skill", &path, e.to_string()))?;
        for entry in entries {
            let entry =
                entry.map_err(|e| Diagnostic::error("unreadable_skill", &path, e.to_string()))?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                return Err(Diagnostic::error(
                    "non_utf8_path",
                    entry.path(),
                    "a file name is not valid UTF-8; the skill cannot be hashed",
                )
                .with_hint("rename the file"));
            };
            if name == EXCLUDED_NAME {
                continue;
            }
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let entry_path = entry.path();
            let Ok(ft) = entry.file_type() else { continue };
            let (target, is_dir, len, mtime) = if ft.is_symlink() {
                // A symlink counts as its target, inside the skill folder only.
                let Ok(target) = fs::canonicalize(&entry_path) else {
                    continue;
                };
                if !target.starts_with(&root) {
                    continue;
                }
                let Ok(meta) = fs::metadata(&target) else {
                    continue;
                };
                (target, meta.is_dir(), meta.len(), mtime_ns(&meta))
            } else if ft.is_dir() {
                (entry_path.clone(), true, 0, 0)
            } else if ft.is_file() {
                let (len, mtime) = entry
                    .metadata()
                    .map(|m| (m.len(), mtime_ns(&m)))
                    .unwrap_or((0, 0));
                (entry_path.clone(), false, len, mtime)
            } else {
                continue;
            };
            inv.newest_mtime_ns = inv.newest_mtime_ns.max(mtime);
            if is_dir {
                if EXCLUDED_DIRS.contains(&name.as_str()) {
                    continue;
                }
                let canonical = if ft.is_symlink() {
                    target.clone()
                } else {
                    fs::canonicalize(&target).unwrap_or_else(|_| target.clone())
                };
                if ancestors.contains(&canonical) {
                    continue; // a loop
                }
                if depth + 1 > limits.max_skill_depth {
                    return Err(Diagnostic::error(
                        "skill_too_deep",
                        &entry_path,
                        format!(
                            "directories are nested deeper than {} levels",
                            limits.max_skill_depth
                        ),
                    ));
                }
                let mut next = ancestors.clone();
                next.push(canonical);
                stack.push((target, rel, depth + 1, next));
            } else {
                inv.total_bytes = inv.total_bytes.saturating_add(len);
                inv.files.push(InventoryFile {
                    rel,
                    path: target,
                    len,
                });
                if inv.files.len() > limits.max_files {
                    return Err(Diagnostic::error(
                        "skill_too_many_files",
                        dir,
                        format!("the skill has more than {} files", limits.max_files),
                    )
                    .with_hint("remove build output and caches from the skill directory"));
                }
                if inv.total_bytes > limits.max_total_bytes {
                    return Err(Diagnostic::error(
                        "skill_too_large",
                        dir,
                        format!("the skill is larger than {} bytes", limits.max_total_bytes),
                    )
                    .with_hint("remove build output and caches from the skill directory"));
                }
            }
        }
    }
    inv.files
        .sort_by(|a, b| a.rel.as_bytes().cmp(b.rel.as_bytes()));
    Ok(inv)
}

/// Normalize line endings of text content (CRLF to LF); binary content (any
/// NUL byte) is returned unchanged.
#[must_use]
pub fn normalize_content(content: Vec<u8>) -> Vec<u8> {
    if content.contains(&0) || !content.windows(2).any(|w| w == b"\r\n") {
        return content;
    }
    let mut out = Vec::with_capacity(content.len());
    let mut i = 0;
    while i < content.len() {
        if content[i] == b'\r' && content.get(i + 1) == Some(&b'\n') {
            i += 1;
            continue;
        }
        out.push(content[i]);
        i += 1;
    }
    out
}

/// Hash in-memory files (relative path, content) exactly like the CLI.
#[must_use]
pub fn hash_files<'a>(files: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> String {
    let mut files: Vec<(&str, &[u8])> = files.into_iter().collect();
    files.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut h = Sha256::new();
    for (rel, content) in files {
        feed(&mut h, rel, normalize_content(content.to_vec()));
    }
    hex(&h.finalize())
}

fn feed(h: &mut Sha256, rel: &str, content: Vec<u8>) {
    h.update(rel.as_bytes());
    h.update([0u8]);
    h.update(content.len().to_string().as_bytes());
    h.update([0u8]);
    h.update(&content);
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Hash the files of an inventory (reads every file, bounded by the limits).
///
/// # Errors
///
/// A diagnostic when a file cannot be read or grew beyond the limits.
pub fn hash_inventory(inv: &Inventory, limits: &SkillLimits) -> Result<String, Diagnostic> {
    let mut h = Sha256::new();
    let mut remaining = limits.max_total_bytes;
    for f in &inv.files {
        let content = read_bounded(&f.path, remaining)
            .map_err(|why| Diagnostic::error("unreadable_skill", &f.path, why))?;
        remaining = remaining.saturating_sub(u64::try_from(content.len()).unwrap_or(u64::MAX));
        feed(&mut h, &f.rel, normalize_content(content));
    }
    Ok(hex(&h.finalize()))
}

/// Compute the lock-file hash of a skill directory.
///
/// # Errors
///
/// See [`inventory`] and [`hash_inventory`].
pub fn compute_skill_hash(dir: &Path, limits: &SkillLimits) -> Result<String, Diagnostic> {
    hash_inventory(&inventory(dir, limits)?, limits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readme_vectors() {
        assert_eq!(
            hash_files([]),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hash_files([("SKILL.md", b"# hi\n".as_slice())]),
            "93c36952d8843b33e68ae970ebabcc03e1687c9bb0dd1ecaf357060318952f55"
        );
        assert_eq!(
            hash_files([
                ("docs/b.md", b"b\n".as_slice()),
                ("SKILL.md", b"a\n".as_slice())
            ]),
            "b22c4d22aa319d2924312fa18fcbfedc88fa89c74dbd8f298c683e1caf7b7f24"
        );
    }

    #[test]
    fn crlf_is_normalized_for_text_only() {
        assert_eq!(normalize_content(b"a\r\nb\r\n".to_vec()), b"a\nb\n");
        assert_eq!(normalize_content(b"a\r\n\0".to_vec()), b"a\r\n\0");
        assert_eq!(normalize_content(b"a\rb".to_vec()), b"a\rb");
        assert_eq!(
            hash_files([("SKILL.md", b"# hi\r\n".as_slice())]),
            hash_files([("SKILL.md", b"# hi\n".as_slice())])
        );
    }

    #[test]
    fn lock_parse_and_integrity() {
        let p = Path::new("skills-lock.json");
        let lock = LockFile::parse(
            p,
            r#"{"version":2,"skills":{"a":{"source":"o/r","sourceType":"github","computedHash":"E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855"},"b":{"computedHash":""}}}"#,
        )
        .unwrap();
        assert_eq!(lock.skills["a"].source_type.as_deref(), Some("github"));
        let empty = || Ok(hash_files([]));
        assert_eq!(lock.integrity_for("a", empty), Integrity::Verified);
        assert!(matches!(
            lock.integrity_for("a", || Ok("0".repeat(64))),
            Integrity::Mismatch { .. }
        ));
        assert!(matches!(
            lock.integrity_for("b", empty),
            Integrity::Unverified { .. }
        ));
        assert_eq!(lock.integrity_for("zzz", empty), Integrity::NoLockEntry);

        let v1 =
            LockFile::parse(p, r#"{"version":1,"skills":{"a":{"computedHash":"abc"}}}"#).unwrap();
        assert!(matches!(
            v1.integrity_for("a", || unreachable!()),
            Integrity::Unverified { .. }
        ));
        assert!(LockFile::parse(p, "[]").is_err());
        assert!(LockFile::parse(p, "{").is_err());
    }
}
