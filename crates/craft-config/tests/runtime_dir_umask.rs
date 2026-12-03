//! The runtime directory is private whatever the umask
//! (`docs/research/tui/claude-code-daemon-directories.md`, acceptance A6).
//!
//! The umask is process-wide, so this file holds a single test: it runs in
//! its own test process and changes the umask without racing other tests.

#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use craft_config::runtime_dir::{self, RuntimeDirCandidate, RuntimeDirSource, VetMode};
use craft_config::{Identity, PathOverrides};
use nix::sys::stat::{Mode, umask};

fn mode_of(path: &Path) -> u32 {
    std::fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

#[test]
fn created_levels_are_0700_under_any_umask() {
    let me = Identity::current();
    let previous = umask(Mode::from_bits_truncate(0o022));
    for mask in [0o002, 0o022, 0o000, 0o077] {
        umask(Mode::from_bits_truncate(mask));
        let tmp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();

        // Every missing level of an automatic candidate.
        let dir = tmp.path().join("state").join("craft").join("run");
        let candidate = RuntimeDirCandidate::new(RuntimeDirSource::StateDir, &dir);
        runtime_dir::vet(&candidate, me, VetMode::Establish).unwrap();
        for level in [
            tmp.path().join("state"),
            tmp.path().join("state").join("craft"),
            dir.clone(),
        ] {
            assert_eq!(
                mode_of(&level),
                0o700,
                "umask {mask:03o}: {}",
                level.display()
            );
        }

        // Through `CraftPaths`, the per-user temporary directory.
        let sticky = tmp.path().join("tmp");
        std::fs::create_dir(&sticky).unwrap();
        std::fs::set_permissions(&sticky, std::fs::Permissions::from_mode(0o1777)).unwrap();
        let home = tmp.path().join("home");
        let pairs = [
            ("HOME".to_owned(), home.into_os_string()),
            ("TMPDIR".to_owned(), sticky.clone().into_os_string()),
        ];
        let env = move |k: &str| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        let mut paths = craft_config::CraftPaths::resolve_for(
            craft_config::Platform::Unix,
            &env,
            &PathOverrides::default(),
            Some(me.uid),
        )
        .unwrap();
        let chosen = paths.establish_runtime_dir_as(me).unwrap();
        assert_eq!(chosen.dir, sticky.join(format!("craft-{}", me.uid)));
        assert_eq!(mode_of(&chosen.dir), 0o700, "umask {mask:03o}");
        assert!(chosen.refused.is_empty());
    }
    umask(previous);
}
