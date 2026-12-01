//! Shared helpers: build skill trees in temporary directories.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};

/// Copy a stored fixture into a temporary directory, preserving symlinks and
/// renaming top-level `dot-<name>` entries to `.<name>` (fixtures keep
/// `.claude/` as `dot-claude/` so tools reading `.claude/skills/` do not pick
/// them up as live skills of this repository). Returns the temporary
/// directory and the materialised workspace.
pub fn materialize(src: &Path) -> (tempfile::TempDir, PathBuf) {
    fn copy(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            let ft = entry.file_type().unwrap();
            if ft.is_symlink() {
                #[cfg(unix)]
                std::os::unix::fs::symlink(fs::read_link(entry.path()).unwrap(), &target)
                    .unwrap();
            } else if ft.is_dir() {
                copy(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), &target).unwrap();
            }
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    fs::create_dir_all(&ws).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        let dest = match name.strip_prefix("dot-") {
            Some(rest) => ws.join(format!(".{rest}")),
            None => ws.join(&name),
        };
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), &dest).unwrap();
        }
    }
    (tmp, ws)
}

/// Write `<root>/<rel>/SKILL.md` with the given front matter fields and body.
pub fn skill(root: &Path, rel: &str, name: &str, description: &str, extra: &str, body: &str) {
    let dir = root.join(rel);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {description}\n{extra}---\n\n{body}\n"),
    )
    .unwrap();
}

/// A workspace with `.agents/skills/` and a separate user root.
pub struct Tree {
    pub dir: tempfile::TempDir,
}

impl Tree {
    pub fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    pub fn workspace(&self) -> std::path::PathBuf {
        let w = self.dir.path().join("ws");
        fs::create_dir_all(&w).unwrap();
        w
    }

    pub fn project_skills(&self) -> std::path::PathBuf {
        let p = self.workspace().join(".agents/skills");
        fs::create_dir_all(&p).unwrap();
        p
    }

    pub fn user_root(&self) -> std::path::PathBuf {
        let p = self.dir.path().join("home/.agents/skills");
        fs::create_dir_all(&p).unwrap();
        p
    }
}
