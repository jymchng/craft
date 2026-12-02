//! Locating, and if necessary building, the executables under test.
//!
//! The tests run the real `craft` and `craft-daemon` binaries, which belong to
//! other packages, so Cargo does not build them for `cargo test -p craft-e2e`.
//! The first test that needs them runs `cargo build --bins -p craft-cli -p
//! craft-daemon` with the profile and target directory of the running test
//! executable (a no-op when they are up to date). Set `CRAFT_E2E_BIN_DIR` to
//! a directory that already holds both executables to skip the build.
//!
//! The tests are gated only on the binaries being buildable: a build failure
//! fails the test, it never skips it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// Environment variable naming a directory with prebuilt `craft` and
/// `craft-daemon` executables.
pub const BIN_DIR_ENV: &str = "CRAFT_E2E_BIN_DIR";

/// Paths of the executables under test.
#[derive(Debug, Clone)]
pub struct Binaries {
    /// The `craft` CLI (and, without arguments, the TUI).
    pub craft: PathBuf,
    /// The daemon.
    pub daemon: PathBuf,
}

/// The executables, built on first use.
///
/// # Panics
///
/// When they cannot be built or found: the test must fail, not pass vacuously.
pub fn binaries() -> &'static Binaries {
    static BINARIES: OnceLock<Binaries> = OnceLock::new();
    BINARIES.get_or_init(|| match locate() {
        Ok(found) => found,
        Err(why) => panic!("the executables under test are not available: {why}"),
    })
}

fn exe(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn locate() -> Result<Binaries, String> {
    if let Some(dir) = std::env::var_os(BIN_DIR_ENV) {
        let dir = PathBuf::from(dir);
        let found = Binaries {
            craft: exe(&dir, "craft"),
            daemon: exe(&dir, "craft-daemon"),
        };
        for path in [&found.craft, &found.daemon] {
            if !path.is_file() {
                return Err(format!("{BIN_DIR_ENV}: {} does not exist", path.display()));
            }
        }
        return Ok(found);
    }
    build()
}

/// `target/<profile>/deps/<test>` → (`target`, `<profile>`).
fn layout() -> Result<(PathBuf, PathBuf, String), String> {
    let current = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let deps = current
        .parent()
        .ok_or("the test executable has no directory")?;
    let profile_dir = deps
        .parent()
        .ok_or("the test executable is not in <target>/<profile>/deps")?;
    let target_dir = profile_dir
        .parent()
        .ok_or("the test executable is not in <target>/<profile>/deps")?;
    let profile = profile_dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("unreadable profile directory name")?;
    let profile = match profile {
        "debug" => "dev",
        "release" => "release",
        other => other,
    }
    .to_owned();
    Ok((target_dir.to_path_buf(), profile_dir.to_path_buf(), profile))
}

fn build() -> Result<Binaries, String> {
    let (target_dir, profile_dir, profile) = layout()?;
    let cargo = std::env::var_os("CARGO")
        .map(PathBuf::from)
        .or_else(|| option_env!("CARGO").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("cargo"));
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .ok_or("cannot find the workspace root")?
        .to_path_buf();
    let output = Command::new(&cargo)
        .current_dir(&workspace)
        .args(["build", "--bins", "-p", "craft-cli", "-p", "craft-daemon"])
        .arg("--profile")
        .arg(&profile)
        .arg("--target-dir")
        .arg(&target_dir)
        .output()
        .map_err(|e| format!("cannot run {}: {e}", cargo.display()))?;
    if !output.status.success() {
        return Err(format!(
            "`cargo build --bins -p craft-cli -p craft-daemon` failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let found = Binaries {
        craft: exe(&profile_dir, "craft"),
        daemon: exe(&profile_dir, "craft-daemon"),
    };
    for path in [&found.craft, &found.daemon] {
        if !path.is_file() {
            return Err(format!("built, but {} does not exist", path.display()));
        }
    }
    Ok(found)
}
