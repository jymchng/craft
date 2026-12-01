//! Shared helpers: build skill trees in temporary directories.

#![allow(dead_code)]

use std::fs;
use std::path::Path;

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
