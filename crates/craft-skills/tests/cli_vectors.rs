//! Hash vectors and lock layouts observed with `skills@1.9.1`
//! (`docs/research/skills-cli-study.md` section 4, `docs/research/skills-cli/`):
//! the edge-case fixture of `scripts/make_fixture.py` must hash to the value
//! the CLI recorded (`digests/edge-fixture-files.txt`), and the user-level
//! lock (`.skill-lock.json`, version 3, `skillFolderHash`) verifies user skills.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(unix)]

mod support;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use craft_skills::lock::{hash_files, inventory};
use craft_skills::{
    Integrity, IntegrityPolicy, SkillLimits, SkillRegistry, SkillsConfig, compute_skill_hash,
};

/// The value the CLI recorded for the edge-case fixture.
const EDGE_HASH: &str = "d6a0b94b569042c32d782d42198db32c7a921f8449e75f82b0b6254367b61301";

fn w(root: &Path, rel: &str, data: &[u8]) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, data).unwrap();
}

/// A port of `docs/research/skills-cli/scripts/make_fixture.py`.
fn edge_fixture(out: &Path) {
    fs::create_dir_all(out).unwrap();
    let outside = out.with_file_name(format!(
        "{}-outside-target.txt",
        out.file_name().unwrap().to_str().unwrap()
    ));
    fs::write(&outside, "outside the skill folder\n").unwrap();
    w(
        out,
        "SKILL.md",
        b"---\nname: edge-fixture\ndescription: Synthetic skill used only to test hash edge cases.\n---\n# Edge fixture\nbody\n",
    );
    w(out, "crlf.txt", b"one\r\ntwo\r\nthree\r\n");
    w(out, "lone-cr.txt", b"one\rtwo\rthree\r");
    w(out, "mixed.txt", b"a\r\nb\nc\r\n\r\nd\r");
    w(out, "binary-nul.bin", b"\x00\x01\r\n\x02\r\n\xff");
    w(out, "binary-nonul.bin", b"\x89PNG\r\n\x1a\n\x01\x02\r\n");
    w(out, "empty.txt", b"");
    w(out, "exec.sh", b"#!/bin/sh\necho hi\n");
    fs::set_permissions(out.join("exec.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    w(out, "latin1.txt", b"caf\xe9\r\nna\xefve\r\n");
    w(out, "metadata.json", b"{}\n");
    w(out, "sub/metadata.json", b"{}\n");
    w(
        out,
        "metadata.json.d/x.txt",
        b"kept: only exact 'metadata.json' is excluded\n",
    );
    w(out, "__pycache__/x.pyc", b"\x00pyc");
    w(out, "pkg/__pycache__/y.pyc", b"\x00pyc");
    w(out, "__pypackages__/z.txt", b"excluded dir\n");
    w(out, "nested/.git/config", b"[core]\n");
    w(out, "vcs-file/.git", b"a FILE named .git is not excluded\n");
    w(
        out,
        "node_modules/dep/index.js",
        b"// node_modules is NOT excluded in v2\n",
    );
    w(out, ".hidden", b"dotfile kept\n");
    for name in [
        "a/b.txt",
        "a-b.txt",
        "a.b.txt",
        "a_b.txt",
        "B.txt",
        "Z.txt",
        "a.txt",
        "z.txt",
        "a b.txt",
        "\u{e9}.txt",
        "\u{65e5}\u{672c}.md",
        "10.txt",
        "9.txt",
    ] {
        w(out, name, format!("ordering sample {name}\n").as_bytes());
    }
    symlink("SKILL.md", out.join("link-file.md")).unwrap();
    w(out, "realdir/inner.txt", b"inner\n");
    symlink("realdir", out.join("link-dir")).unwrap();
    symlink(&outside, out.join("link-outside.txt")).unwrap();
    symlink("does-not-exist", out.join("link-broken")).unwrap();
    symlink(".", out.join("link-loop")).unwrap();
    symlink("__pycache__", out.join("link-to-pycache")).unwrap();
}

#[test]
fn the_cli_edge_case_fixture_hashes_to_the_recorded_value() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("edge-fixture");
    edge_fixture(&dir);
    let inv = inventory(&dir, &SkillLimits::default()).unwrap();
    assert_eq!(inv.files.len(), 30, "{:#?}", inv.files);
    assert_eq!(
        compute_skill_hash(&dir, &SkillLimits::default()).unwrap(),
        EDGE_HASH
    );
}

#[test]
fn lone_cr_and_binary_without_nul_follow_the_reference() {
    // Lone CR is untouched; a file without NUL is "text" even if binary.
    assert_ne!(
        hash_files([("a", b"x\ry".as_slice())]),
        hash_files([("a", b"x\ny".as_slice())])
    );
    assert_eq!(
        hash_files([("a", b"\x89PNG\r\n".as_slice())]),
        hash_files([("a", b"\x89PNG\n".as_slice())])
    );
}

#[test]
fn non_utf8_file_names_make_a_skill_unhashable() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("s");
    w(&dir, "SKILL.md", b"---\nname: s\ndescription: d\n---\nb\n");
    if fs::write(dir.join(OsStr::from_bytes(b"bad-\xff.txt")), "x").is_err() {
        println!("skipped: the file system rejects non-UTF-8 names");
        return;
    }
    let err = inventory(&dir, &SkillLimits::default()).unwrap_err();
    assert_eq!(err.code, "non_utf8_path");
}

#[test]
fn user_skills_verify_against_the_user_level_lock() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let agents = home.join(".agents/skills");
    support::skill(&agents, "std", "std", "Standard checks.", "", "Run them.");
    support::skill(
        &agents,
        "edited",
        "edited",
        "Edited after install.",
        "",
        "New.",
    );
    let std_hash = compute_skill_hash(&agents.join("std"), &SkillLimits::default()).unwrap();
    // The layout `npx skills add -g` writes (version 3, `skillFolderHash`).
    let lock = home.join(".agents/.skill-lock.json");
    fs::write(
        &lock,
        format!(
            r#"{{"version":3,"skills":{{
              "std":{{"source":"/src","sourceType":"local","sourceUrl":"/src","skillFolderHash":"{std_hash}","installedAt":"2026-12-01T19:01:20.307Z","updatedAt":"2026-12-01T19:01:20.307Z"}},
              "edited":{{"source":"/src","sourceType":"local","skillFolderHash":"{}"}},
              "gone":{{"source":"/src","sourceType":"local","skillFolderHash":"{}"}}
            }},"dismissed":{{}}}}"#,
            "2".repeat(64),
            "3".repeat(64)
        ),
    )
    .unwrap();
    // `-a claude-code -a universal -g` adds a relative symlink in ~/.claude.
    fs::create_dir_all(home.join(".claude/skills")).unwrap();
    symlink("../../.agents/skills/std", home.join(".claude/skills/std")).unwrap();

    let config = SkillsConfig::default()
        .with_user_roots(vec![agents.clone(), home.join(".claude/skills")])
        .with_user_lock(Some(lock));
    let reg = SkillRegistry::new(config);
    assert_eq!(
        reg.get(None, "std").unwrap().skill.integrity,
        Integrity::Pending
    );
    assert_eq!(reg.verify(None), 2);
    let set = reg.resolve_for(None);
    assert_eq!(set.get("std").unwrap().skill.integrity.label(), "tracked");
    assert_eq!(
        set.get("edited").unwrap().skill.integrity.label(),
        "modified"
    );
    // The default policy (Warn) keeps a modified skill usable...
    assert!(set.get("edited").unwrap().available());
    assert_eq!(set.missing.len(), 1);
    assert_eq!(set.missing[0].name, "gone");
    // The symlinked copy is the same directory: no collision reported.
    assert!(set.shadowed.is_empty());
    // ...Enforce makes it unavailable.
    let enforce = SkillRegistry::new(
        reg.config()
            .clone()
            .with_integrity(IntegrityPolicy::Enforce),
    );
    let _ = enforce.verify(None);
    assert!(!enforce.resolve_for(None).get("edited").unwrap().available());
}
