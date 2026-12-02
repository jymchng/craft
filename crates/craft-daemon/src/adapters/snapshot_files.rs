//! Local adapters of the file snapshot ports (ADR 0021):
//!
//! * [`LocalWorkspaceFiles`]: reads pre-images and current states from a
//!   local workspace and writes restored files back;
//! * [`FsSnapshotBlobs`]: content-addressed pre-image blobs under
//!   `<data>/snapshots/blobs/<aa>/<sha256>`.
//!
//! # Workspace boundary (security review)
//!
//! Every operation takes the workspace root and a workspace-relative path:
//!
//! * the relative path must consist of normal components only: absolute
//!   paths, `.`/`..`, empty segments, backslashes and NUL are rejected;
//! * the root is canonicalised once; every intermediate component is checked
//!   with `lstat` and a **symlink anywhere on the way is refused** (Craft never
//!   restores through a link, even one that stays inside the workspace);
//! * the final component is opened with `O_NOFOLLOW`; a symlink, directory or
//!   device there is reported as "not a regular file" and never written;
//! * writes go to a fresh temporary file (`O_EXCL`) in the target directory
//!   and are renamed over the target, so a link planted at the target is
//!   replaced, not followed; the parent is re-checked against the root after
//!   the directories are created.
//!
//! Nothing here touches `.git`: the snapshot policy marks paths under `.git`
//! as not restorable before they reach this adapter.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use craft_application::ports::{
    FileState, PortError, PortResult, PreImage, SnapshotBlobStore, WorkspaceFiles,
};
use craft_application::services::rewind::is_safe_relative;
use sha2::{Digest, Sha256};

fn hex(digest: &[u8]) -> String {
    let mut s = String::with_capacity(digest.len() * 2);
    for b in digest {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn constraint(msg: &str) -> PortError {
    PortError::Constraint(msg.to_owned())
}

fn io_err(op: &str, e: &io::Error) -> PortError {
    PortError::Unavailable(format!("{op}: {}", e.kind()))
}

#[cfg(unix)]
fn nofollow(options: &mut OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt;
    options.custom_flags(nix::fcntl::OFlag::O_NOFOLLOW.bits());
}

#[cfg(not(unix))]
fn nofollow(_options: &mut OpenOptions) {}

#[cfg(unix)]
fn mode_of(meta: &fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(meta.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
fn mode_of(_meta: &fs::Metadata) -> Option<u32> {
    None
}

fn what(meta: &fs::Metadata) -> &'static str {
    let t = meta.file_type();
    if t.is_symlink() {
        "symlink"
    } else if t.is_dir() {
        "directory"
    } else {
        "special file"
    }
}

/// Where a workspace-relative path lives, after the boundary checks.
struct Located {
    root: PathBuf,
    parent: PathBuf,
    target: PathBuf,
    /// A parent directory does not exist (the path cannot exist either).
    parent_missing: bool,
}

/// Check `rel` and walk its parents under `root` with `lstat`. With
/// `create`, missing parent directories are created (one level at a time,
/// never through a link).
fn locate(root: &Path, rel: &str, create: bool) -> PortResult<Located> {
    if !is_safe_relative(rel) {
        return Err(constraint(
            "the path must be workspace-relative, without `..` or empty segments",
        ));
    }
    let root = fs::canonicalize(root).map_err(|e| io_err("workspace root", &e))?;
    let parts: Vec<&str> = rel.split('/').collect();
    let (name, dirs) = parts
        .split_last()
        .ok_or_else(|| constraint("the path is empty"))?;
    let mut cur = root.clone();
    let mut parent_missing = false;
    for d in dirs {
        cur.push(d);
        if parent_missing {
            if create {
                fs::create_dir(&cur).map_err(|e| io_err("create directory", &e))?;
            }
            continue;
        }
        match fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(constraint("a parent directory is a symlink"));
            }
            Ok(m) if m.is_dir() => {}
            Ok(_) => return Err(constraint("a parent of the path is not a directory")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                parent_missing = true;
                if create {
                    fs::create_dir(&cur).map_err(|e| io_err("create directory", &e))?;
                }
            }
            Err(e) => return Err(io_err("inspect parent directory", &e)),
        }
    }
    if create {
        // The chain may have been swapped while it was created: re-check that
        // the parent resolves inside the root.
        let real = fs::canonicalize(&cur).map_err(|e| io_err("parent directory", &e))?;
        if !real.starts_with(&root) {
            return Err(constraint(
                "the parent directory resolves outside the workspace",
            ));
        }
        parent_missing = false;
    }
    let target = cur.join(name);
    Ok(Located {
        root,
        parent: cur,
        target,
        parent_missing,
    })
}

fn open_nofollow(path: &Path) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.read(true);
    nofollow(&mut o);
    o.open(path)
}

fn hash_file(path: &Path) -> io::Result<String> {
    let mut f = open_nofollow(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

fn read_pre_image(root: &Path, rel: &str, max_bytes: u64) -> PortResult<PreImage> {
    let loc = match locate(root, rel, false) {
        Ok(l) => l,
        // A path that runs through a link is recorded, but never restored.
        Err(PortError::Constraint(msg)) if msg.contains("symlink") => {
            return Ok(PreImage::Other {
                what: "path through a symlink".to_owned(),
            });
        }
        Err(e) => return Err(e),
    };
    if loc.parent_missing {
        return Ok(PreImage::Missing);
    }
    let meta = match fs::symlink_metadata(&loc.target) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(PreImage::Missing),
        Err(e) => return Err(io_err("inspect file", &e)),
    };
    if !meta.is_file() {
        return Ok(PreImage::Other {
            what: what(&meta).to_owned(),
        });
    }
    let mode = mode_of(&meta);
    if meta.len() > max_bytes {
        return Ok(PreImage::TooLarge {
            size: meta.len(),
            mode,
        });
    }
    let f = open_nofollow(&loc.target).map_err(|e| io_err("open file", &e))?;
    let mut bytes = Vec::new();
    f.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| io_err("read file", &e))?;
    if bytes.len() as u64 > max_bytes {
        return Ok(PreImage::TooLarge {
            size: bytes.len() as u64,
            mode,
        });
    }
    Ok(PreImage::File { bytes, mode })
}

fn current_state(root: &Path, rel: &str) -> PortResult<FileState> {
    let loc = match locate(root, rel, false) {
        Ok(l) => l,
        Err(PortError::Constraint(msg)) if msg.contains("symlink") => {
            return Ok(FileState::Other {
                what: "path through a symlink".to_owned(),
            });
        }
        Err(e) => return Err(e),
    };
    if loc.parent_missing {
        return Ok(FileState::Missing);
    }
    match fs::symlink_metadata(&loc.target) {
        Ok(m) if m.is_file() => Ok(FileState::File {
            sha256: hash_file(&loc.target).map_err(|e| io_err("hash file", &e))?,
        }),
        Ok(m) => Ok(FileState::Other {
            what: what(&m).to_owned(),
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(FileState::Missing),
        Err(e) => Err(io_err("inspect file", &e)),
    }
}

fn write_file(root: &Path, rel: &str, bytes: &[u8], mode: Option<u32>) -> PortResult<()> {
    let loc = locate(root, rel, true)?;
    match fs::symlink_metadata(&loc.target) {
        Ok(m) if !m.is_file() => {
            return Err(constraint(
                "the path is not a regular file; it is never written",
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_err("inspect file", &e)),
    }
    let tmp = loc.parent.join(format!(
        ".craft-restore-{}.tmp",
        uuid_like(&loc.target, bytes.len())
    ));
    let result = (|| -> io::Result<()> {
        let mut o = OpenOptions::new();
        o.write(true).create_new(true);
        nofollow(&mut o);
        let mut f = o.open(&tmp)?;
        f.write_all(bytes)?;
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(mode & 0o7777))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, &loc.target)
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(io_err("write file", &e));
    }
    debug_assert!(loc.target.starts_with(&loc.root));
    Ok(())
}

/// A temporary-file suffix unique enough within one directory.
fn uuid_like(target: &Path, len: usize) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let mut h = Sha256::new();
    h.update(target.to_string_lossy().as_bytes());
    h.update(nanos.to_le_bytes());
    h.update(len.to_le_bytes());
    h.update(std::process::id().to_le_bytes());
    hex(&h.finalize()[..8])
}

fn remove_file(root: &Path, rel: &str) -> PortResult<()> {
    let loc = locate(root, rel, false)?;
    if loc.parent_missing {
        return Ok(());
    }
    match fs::symlink_metadata(&loc.target) {
        Ok(m) if m.is_file() => fs::remove_file(&loc.target).map_err(|e| io_err("remove file", &e)),
        Ok(_) => Err(constraint(
            "the path is not a regular file; it is never removed",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_err("inspect file", &e)),
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> PortResult<T> + Send + 'static,
) -> PortResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| PortError::Unavailable("file task panicked".to_owned()))?
}

/// [`WorkspaceFiles`] over the local file system. See the module docs.
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalWorkspaceFiles;

#[async_trait]
impl WorkspaceFiles for LocalWorkspaceFiles {
    async fn read_pre_image(&self, root: &Path, rel: &str, max_bytes: u64) -> PortResult<PreImage> {
        let (root, rel) = (root.to_path_buf(), rel.to_owned());
        blocking(move || read_pre_image(&root, &rel, max_bytes)).await
    }

    async fn current_state(&self, root: &Path, rel: &str) -> PortResult<FileState> {
        let (root, rel) = (root.to_path_buf(), rel.to_owned());
        blocking(move || current_state(&root, &rel)).await
    }

    async fn write_file(
        &self,
        root: &Path,
        rel: &str,
        bytes: &[u8],
        mode: Option<u32>,
    ) -> PortResult<()> {
        let (root, rel, bytes) = (root.to_path_buf(), rel.to_owned(), bytes.to_vec());
        blocking(move || write_file(&root, &rel, &bytes, mode)).await
    }

    async fn remove_file(&self, root: &Path, rel: &str) -> PortResult<()> {
        let (root, rel) = (root.to_path_buf(), rel.to_owned());
        blocking(move || remove_file(&root, &rel)).await
    }
}

/// Content-addressed pre-image blobs on the local file system.
#[derive(Debug, Clone)]
pub struct FsSnapshotBlobs {
    root: PathBuf,
}

impl FsSnapshotBlobs {
    /// Blobs under `root` (created owner-only when missing).
    ///
    /// # Errors
    ///
    /// The directory cannot be created.
    pub fn open(root: &Path) -> io::Result<Self> {
        fs::create_dir_all(root)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root, fs::Permissions::from_mode(0o700))?;
        }
        Ok(Self {
            root: root.to_path_buf(),
        })
    }

    fn path_of(&self, sha256: &str) -> PortResult<PathBuf> {
        let valid = sha256.len() == 64
            && sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !valid {
            return Err(constraint("malformed snapshot blob hash"));
        }
        Ok(self.root.join(&sha256[..2]).join(sha256))
    }
}

#[async_trait]
impl SnapshotBlobStore for FsSnapshotBlobs {
    async fn put(&self, bytes: &[u8]) -> PortResult<String> {
        let sha = hex(&Sha256::digest(bytes));
        let path = self.path_of(&sha)?;
        let bytes = bytes.to_vec();
        blocking(move || {
            if path.is_file() {
                return Ok(());
            }
            let dir = path
                .parent()
                .ok_or_else(|| constraint("blob path has no parent"))?;
            fs::create_dir_all(dir).map_err(|e| io_err("create blob directory", &e))?;
            let tmp = dir.join(format!(".tmp-{}", uuid_like(&path, bytes.len())));
            let r = (|| -> io::Result<()> {
                let mut o = OpenOptions::new();
                o.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    o.mode(0o600);
                }
                let mut f = o.open(&tmp)?;
                f.write_all(&bytes)?;
                f.sync_all()?;
                drop(f);
                fs::rename(&tmp, &path)
            })();
            if let Err(e) = r {
                let _ = fs::remove_file(&tmp);
                return Err(io_err("store snapshot blob", &e));
            }
            Ok(())
        })
        .await?;
        Ok(sha)
    }

    async fn get(&self, sha256: &str) -> PortResult<Vec<u8>> {
        let path = self.path_of(sha256)?;
        let expected = sha256.to_owned();
        blocking(move || {
            let bytes = match fs::read(&path) {
                Ok(b) => b,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    return Err(PortError::NotFound {
                        entity: "snapshot_blob",
                        id: expected,
                    });
                }
                Err(e) => return Err(io_err("read snapshot blob", &e)),
            };
            if hex(&Sha256::digest(&bytes)) != expected {
                return Err(PortError::Corrupt(
                    "snapshot blob does not match its hash".to_owned(),
                ));
            }
            Ok(bytes)
        })
        .await
    }

    async fn delete(&self, sha256: &str) -> PortResult<()> {
        let path = self.path_of(sha256)?;
        blocking(move || match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_err("delete snapshot blob", &e)),
        })
        .await
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn ws() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[tokio::test]
    async fn round_trip_restores_bytes_and_mode() {
        let dir = ws();
        let files = LocalWorkspaceFiles;
        files
            .write_file(dir.path(), "a/b/c.txt", b"hello", Some(0o640))
            .await
            .unwrap();
        let pre = files
            .read_pre_image(dir.path(), "a/b/c.txt", 1024)
            .await
            .unwrap();
        assert_eq!(
            pre,
            PreImage::File {
                bytes: b"hello".to_vec(),
                mode: Some(0o640)
            }
        );
        let st = files.current_state(dir.path(), "a/b/c.txt").await.unwrap();
        assert_eq!(st.sha256(), Some(hex(&Sha256::digest(b"hello")).as_str()));
        files.remove_file(dir.path(), "a/b/c.txt").await.unwrap();
        assert_eq!(
            files.current_state(dir.path(), "a/b/c.txt").await.unwrap(),
            FileState::Missing
        );
        assert_eq!(
            files.current_state(dir.path(), "x/y/z").await.unwrap(),
            FileState::Missing
        );
    }

    #[tokio::test]
    async fn too_large_is_reported() {
        let dir = ws();
        fs::write(dir.path().join("big"), vec![b'x'; 100]).unwrap();
        let pre = LocalWorkspaceFiles
            .read_pre_image(dir.path(), "big", 10)
            .await
            .unwrap();
        assert!(matches!(pre, PreImage::TooLarge { size: 100, .. }));
    }

    #[tokio::test]
    async fn dot_dot_and_absolute_paths_are_rejected() {
        let dir = ws();
        let files = LocalWorkspaceFiles;
        for bad in ["../escape", "a/../../escape", "/etc/passwd", "a//b", ""] {
            let e = files
                .write_file(dir.path(), bad, b"x", None)
                .await
                .unwrap_err();
            assert!(matches!(e, PortError::Constraint(_)), "{bad}: {e:?}");
        }
        assert!(!dir.path().parent().unwrap().join("escape").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinks_are_never_followed() {
        let outside = ws();
        let dir = ws();
        let files = LocalWorkspaceFiles;
        // A link to a directory outside the workspace.
        std::os::unix::fs::symlink(outside.path(), dir.path().join("out")).unwrap();
        let e = files
            .write_file(dir.path(), "out/pwned.txt", b"x", None)
            .await
            .unwrap_err();
        assert!(matches!(e, PortError::Constraint(_)), "{e:?}");
        assert!(!outside.path().join("pwned.txt").exists());
        // A link at the final component, to a file outside.
        fs::write(outside.path().join("target.txt"), b"keep").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("target.txt"),
            dir.path().join("link.txt"),
        )
        .unwrap();
        let e = files
            .write_file(dir.path(), "link.txt", b"x", None)
            .await
            .unwrap_err();
        assert!(matches!(e, PortError::Constraint(_)), "{e:?}");
        let e = files.remove_file(dir.path(), "link.txt").await.unwrap_err();
        assert!(matches!(e, PortError::Constraint(_)), "{e:?}");
        assert_eq!(
            fs::read(outside.path().join("target.txt")).unwrap(),
            b"keep"
        );
        assert_eq!(
            files.current_state(dir.path(), "link.txt").await.unwrap(),
            FileState::Other {
                what: "symlink".to_owned()
            }
        );
        assert!(matches!(
            files.read_pre_image(dir.path(), "out/x", 10).await.unwrap(),
            PreImage::Other { .. }
        ));
    }

    #[tokio::test]
    async fn blobs_are_content_addressed_and_verified() {
        let dir = ws();
        let blobs = FsSnapshotBlobs::open(dir.path()).unwrap();
        let sha = blobs.put(b"pre-image").await.unwrap();
        assert_eq!(sha.len(), 64);
        assert_eq!(blobs.put(b"pre-image").await.unwrap(), sha);
        assert_eq!(blobs.get(&sha).await.unwrap(), b"pre-image");
        fs::write(dir.path().join(&sha[..2]).join(&sha), b"tampered").unwrap();
        assert!(matches!(
            blobs.get(&sha).await.unwrap_err(),
            PortError::Corrupt(_)
        ));
        blobs.delete(&sha).await.unwrap();
        blobs.delete(&sha).await.unwrap();
        assert!(matches!(
            blobs.get(&sha).await.unwrap_err(),
            PortError::NotFound { .. }
        ));
        assert!(matches!(
            blobs.get("../../etc").await.unwrap_err(),
            PortError::Constraint(_)
        ));
    }
}
