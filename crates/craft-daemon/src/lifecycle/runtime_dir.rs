//! Runtime-directory establishment (PRD 01 §7.7: "validate ownership and
//! permissions explicitly"; `docs/research/tui/claude-code-daemon-directories.md`).
//!
//! The runtime directory holds the socket, the pid file and the lock file.
//! The daemon owns it: it chooses it with
//! [`CraftPaths::establish_runtime_dir`], which walks the candidates
//! (`CRAFT_RUNTIME_DIR`, `$XDG_RUNTIME_DIR/craft`, `<tmp>/craft-<uid>`,
//! `<state>/run`), creates the directory `0700` whatever the umask, tightens
//! one the user owns, and never uses or changes one another user owns or one
//! reached through a symlink. Clients resolve the same directory without
//! changing anything ([`CraftPaths::probe_runtime_dir`]).
//!
//! A refused automatic candidate is a warning and the next one is tried; an
//! explicit `CRAFT_RUNTIME_DIR` that is refused, or no usable candidate at
//! all, stops the start: the daemon cannot serve without a private socket
//! directory, so it never degrades silently.
//!
//! After the lock is taken, [`verify_owner`] checks the directory against the
//! owner of the lock file the daemon just created, independently of the uid
//! the resolver used.

use std::path::Path;

use craft_config::CraftPaths;
use craft_config::runtime_dir::RuntimeDirSelection;

use super::LifecycleError;

/// Choose and create the runtime directory, log each refused candidate as a
/// warning, and point `paths` at the directory in use.
///
/// # Errors
///
/// [`LifecycleError::RuntimeDir`] when the explicit directory is refused or
/// no candidate is usable; its message lists every refusal and the remedy.
pub fn establish(paths: &mut CraftPaths) -> Result<RuntimeDirSelection, LifecycleError> {
    let selection = paths
        .establish_runtime_dir()
        .map_err(LifecycleError::RuntimeDir)?;
    for refusal in &selection.refused {
        tracing::warn!(
            component = "daemon",
            source = refusal.source.name(),
            kind = refusal.kind.name(),
            "{}",
            refusal.log_line()
        );
    }
    for line in selection.warnings() {
        tracing::warn!(component = "daemon", "{line}");
    }
    tracing::info!(
        component = "daemon",
        runtime_dir = %selection.dir.display(),
        source = selection.source.name(),
        "runtime directory in use"
    );
    Ok(selection)
}

/// Refuse a runtime directory owned by another user. `own_uid` is the owner
/// of a file this process created (see
/// [`DaemonLock::owner_uid`](super::DaemonLock::owner_uid)).
#[cfg(unix)]
pub fn verify_owner(dir: &Path, own_uid: u32) -> Result<(), LifecycleError> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(dir)
        .map_err(|e| LifecycleError::io("stat the runtime directory", dir, &e))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(LifecycleError::InsecureRuntimeDir {
            path: dir.to_path_buf(),
            reason: "it is not a real directory".to_owned(),
        });
    }
    if meta.uid() != own_uid {
        return Err(LifecycleError::InsecureRuntimeDir {
            path: dir.to_path_buf(),
            reason: format!(
                "it is owned by uid {} but the daemon runs as uid {own_uid}",
                meta.uid()
            ),
        });
    }
    Ok(())
}

/// No ownership model to check on this platform.
#[cfg(not(unix))]
pub fn verify_owner(_dir: &Path, _own_uid: u32) -> Result<(), LifecycleError> {
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use craft_config::RuntimeDirSource;

    use super::*;

    fn rooted() -> (tempfile::TempDir, CraftPaths) {
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let paths = CraftPaths::rooted(root.path());
        (root, paths)
    }

    #[test]
    fn creates_a_private_directory() {
        let (root, mut paths) = rooted();
        let selection = establish(&mut paths).unwrap();
        let dir = root.path().join("run");
        assert_eq!(selection.dir, dir);
        assert_eq!(selection.source, RuntimeDirSource::Override);
        let meta = std::fs::metadata(&dir).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o700);
        verify_owner(&dir, meta.uid()).unwrap();
    }

    #[test]
    fn an_explicit_directory_open_to_others_is_refused_and_left_alone() {
        let (root, mut paths) = rooted();
        let dir = root.path().join("run");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let error = establish(&mut paths).unwrap_err();
        assert!(matches!(error, LifecycleError::RuntimeDir(_)));
        let text = error.to_string();
        assert!(text.contains("mode 0755"), "{text}");
        assert!(text.contains("chmod 700"), "{text}");
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    #[test]
    fn a_symlink_is_refused() {
        let (root, mut paths) = rooted();
        let real = root.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink(&real, root.path().join("run")).unwrap();
        let error = establish(&mut paths).unwrap_err();
        assert!(error.to_string().contains("symlink"), "{error}");
        assert!(matches!(
            verify_owner(&root.path().join("run"), 0),
            Err(LifecycleError::InsecureRuntimeDir { .. })
        ));
    }

    #[test]
    fn a_foreign_owner_is_refused() {
        let (_root, mut paths) = rooted();
        let selection = establish(&mut paths).unwrap();
        let uid = std::fs::metadata(&selection.dir).unwrap().uid();
        assert!(matches!(
            verify_owner(&selection.dir, uid.wrapping_add(1)),
            Err(LifecycleError::InsecureRuntimeDir { .. })
        ));
    }
}
