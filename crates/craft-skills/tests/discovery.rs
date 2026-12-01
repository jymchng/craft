//! Discovery: symlinks, determinism (property-based), limits, reload diffs,
//! hashing of real directories.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::fs;
use std::path::Path;

use craft_skills::lock::{hash_files, inventory};
use craft_skills::{SkillLimits, SkillRegistry, SkillTrust, SkillsConfig, compute_skill_hash};
use proptest::prelude::*;
use support::{Tree, skill};

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[cfg(unix)]
#[test]
fn symlink_rules() {
    let t = Tree::new();
    let ws = t.workspace();
    let skills = t.project_skills();
    // A canonical store inside the workspace, linked into .agents/skills.
    skill(&ws, "store/linked", "linked", "d", "", "b");
    symlink(&ws.join("store/linked"), &skills.join("linked"));
    // A link escaping the workspace is ignored.
    skill(t.dir.path(), "outside/escaped", "escaped", "d", "", "b");
    symlink(
        &t.dir.path().join("outside/escaped"),
        &skills.join("escaped"),
    );
    // A loop: category -> .agents/skills itself.
    fs::create_dir_all(skills.join("cat")).unwrap();
    symlink(&skills, &skills.join("cat/loop"));
    // A broken link.
    symlink(&ws.join("missing"), &skills.join("broken"));
    // SKILL.md pointing outside its directory.
    fs::create_dir_all(skills.join("sneaky")).unwrap();
    fs::write(
        ws.join("secret.md"),
        "---\nname: sneaky\ndescription: d\n---\nb",
    )
    .unwrap();
    symlink(&ws.join("secret.md"), &skills.join("sneaky/SKILL.md"));

    let reg = SkillRegistry::new(SkillsConfig::default());
    let set = reg.resolve_for(Some(&ws));
    let names: Vec<&str> = set.entries.keys().map(String::as_str).collect();
    assert_eq!(names, ["linked"]);
    let codes: Vec<&str> = set.diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.contains(&"symlink_escapes_workspace"), "{codes:?}");
    assert!(codes.contains(&"broken_symlink"), "{codes:?}");
    assert!(codes.contains(&"duplicate_directory"), "{codes:?}");
    assert!(codes.contains(&"skill_file_escapes"), "{codes:?}");

    // User locations may link anywhere.
    let user = t.user_root();
    symlink(&t.dir.path().join("outside/escaped"), &user.join("escaped"));
    let reg = SkillRegistry::new(SkillsConfig::default().with_user_roots(vec![user]));
    assert!(reg.get(None, "escaped").is_some());
}

#[cfg(unix)]
#[test]
fn hash_follows_internal_symlinks_only_and_skips_loops() {
    let t = Tree::new();
    let dir = t.dir.path().join("s");
    fs::create_dir_all(dir.join("docs")).unwrap();
    fs::write(dir.join("SKILL.md"), "a\n").unwrap();
    fs::write(dir.join("docs/b.md"), "b\n").unwrap();
    fs::write(t.dir.path().join("outside.md"), "x").unwrap();
    symlink(&t.dir.path().join("outside.md"), &dir.join("out.md"));
    symlink(&dir.join("docs"), &dir.join("docs/again"));
    symlink(&dir.join("nope"), &dir.join("dangling"));
    fs::create_dir_all(dir.join(".git")).unwrap();
    fs::write(dir.join(".git/HEAD"), "ref").unwrap();
    fs::create_dir_all(dir.join("__pycache__")).unwrap();
    fs::write(dir.join("__pycache__/x.pyc"), "x").unwrap();
    fs::write(dir.join("docs/metadata.json"), "{}").unwrap();
    // README vector 3: only SKILL.md and docs/b.md count.
    assert_eq!(
        compute_skill_hash(&dir, &SkillLimits::default()).unwrap(),
        "b22c4d22aa319d2924312fa18fcbfedc88fa89c74dbd8f298c683e1caf7b7f24"
    );
    // An internal file symlink counts as its target.
    symlink(&dir.join("docs/b.md"), &dir.join("c.md"));
    assert_eq!(
        compute_skill_hash(&dir, &SkillLimits::default()).unwrap(),
        hash_files([
            ("SKILL.md", b"a\n".as_slice()),
            ("c.md", b"b\n".as_slice()),
            ("docs/b.md", b"b\n".as_slice())
        ])
    );
}

#[test]
fn hash_normalizes_crlf_for_text_and_keeps_binary() {
    let t = Tree::new();
    let dir = t.dir.path().join("s");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("SKILL.md"), "# hi\r\n").unwrap();
    assert_eq!(
        compute_skill_hash(&dir, &SkillLimits::default()).unwrap(),
        "93c36952d8843b33e68ae970ebabcc03e1687c9bb0dd1ecaf357060318952f55"
    );
    fs::write(dir.join("bin"), b"a\r\n\0").unwrap();
    let with_bin = compute_skill_hash(&dir, &SkillLimits::default()).unwrap();
    assert_eq!(
        with_bin,
        hash_files([
            ("SKILL.md", b"# hi\n".as_slice()),
            ("bin", b"a\r\n\0".as_slice())
        ])
    );
}

#[test]
fn size_limits_make_skills_unavailable() {
    let t = Tree::new();
    let root = t.user_root();
    skill(&root, "big", "big", "d", "", "b");
    for i in 0..5 {
        fs::write(root.join(format!("big/f{i}")), "0123456789").unwrap();
    }
    let limits = SkillLimits {
        max_files: 3,
        ..SkillLimits::default()
    };
    let mut config = SkillsConfig::default().with_user_roots(vec![root.clone()]);
    config.limits = limits.clone();
    let e = SkillRegistry::new(config).get(None, "big").unwrap();
    assert!(!e.available());
    assert!(inventory(&root.join("big"), &limits).is_err());

    let mut config = SkillsConfig::default().with_user_roots(vec![root.clone()]);
    config.limits.max_skill_md_bytes = 10;
    let reg = SkillRegistry::new(config);
    let set = reg.resolve_for(None);
    assert!(set.get("big").is_none());
    assert!(set.diagnostics.iter().any(|d| d.code == "unreadable_skill"));
}

#[test]
fn reload_reports_a_diff() {
    let t = Tree::new();
    let ws = t.workspace();
    let skills = t.project_skills();
    skill(&skills, "a", "a", "d", "", "one");
    skill(&skills, "b", "b", "d", "", "one");
    let reg = SkillRegistry::new(SkillsConfig::default().with_trust(SkillTrust::AllProjects));
    let first = reg.reload(Some(&ws));
    assert_eq!(first.added, ["a", "b"]);
    let clone = reg.clone();
    assert!(
        clone.get(Some(&ws), "a").is_some(),
        "clones share the cache"
    );

    skill(&skills, "a", "a", "d", "", "two");
    fs::remove_dir_all(skills.join("b")).unwrap();
    skill(&skills, "c", "c", "d", "", "new");
    // Without reload the cached view stays.
    assert!(reg.get(Some(&ws), "c").is_none());
    let report = reg.reload(Some(&ws));
    assert_eq!(report.added, ["c"]);
    assert_eq!(report.removed, ["b"]);
    assert_eq!(report.changed, ["a"]);
    assert!(reg.get(Some(&ws), "c").is_some());
    let nothing = reg.reload(Some(&ws));
    assert!(nothing.added.is_empty() && nothing.removed.is_empty() && nothing.changed.is_empty());

    // An unknown requested name triggers one reload.
    skill(&skills, "d", "d", "d", "", "late");
    let set = reg.resolve_with(Some(&ws), &["d".to_owned()]);
    assert!(set.get("d").is_some());
}

#[test]
fn workspace_cache_is_bounded() {
    let t = Tree::new();
    let mut config = SkillsConfig::default();
    config.limits.max_cached_workspaces = 2;
    let reg = SkillRegistry::new(config);
    for i in 0..5 {
        let ws = t.dir.path().join(format!("w{i}"));
        skill(&ws.join(".agents/skills"), "s", "s", "d", "", "b");
        assert!(reg.get(Some(&ws), "s").is_some());
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, ..ProptestConfig::default() })]

    /// The parser never panics, whatever the input.
    #[test]
    fn parser_never_panics(s in any::<String>(), fm in "[-a-z:\"'\\[\\]{}&*!|>\n #]{0,200}") {
        let limits = SkillLimits::default();
        let _ = craft_skills::parse_skill_md(Path::new("SKILL.md"), &s, Some("x"), &limits);
        let text = format!("---\n{fm}\n---\nbody");
        let _ = craft_skills::parse_skill_md(Path::new("SKILL.md"), &text, Some("x"), &limits);
    }

    /// Discovery does not depend on the order in which directories were
    /// created (and therefore on directory iteration order).
    #[test]
    fn discovery_is_deterministic(
        layout in proptest::collection::vec(
            (0usize..3, "[a-c]{1,2}", "[a-d]{1,3}"), 1..10),
        seed in any::<u64>(),
    ) {
        let mut entries: Vec<(String, String)> = layout
            .iter()
            .map(|(depth, cat, name)| {
                let rel = match depth {
                    0 => name.clone(),
                    1 => format!("{cat}/{name}"),
                    _ => format!("{cat}/{cat}/{name}"),
                };
                (rel, name.clone())
            })
            .collect();
        entries.sort();
        entries.dedup();
        let build = |order: &[(String, String)]| {
            let t = Tree::new();
            let root = t.user_root();
            for (rel, name) in order {
                if !root.join(rel).join("SKILL.md").exists() {
                    skill(&root, rel, name, "d", "", rel);
                }
            }
            let reg = SkillRegistry::new(SkillsConfig::default().with_user_roots(vec![root.clone()]));
            let set = reg.resolve_for(None);
            let view: Vec<(String, String)> = set
                .entries
                .iter()
                .map(|(n, e)| (n.clone(), e.skill.dir.strip_prefix(&root).unwrap().display().to_string()))
                .collect();
            let shadowed: Vec<String> = set
                .shadowed
                .iter()
                .map(|s| s.hidden.strip_prefix(&root).unwrap().display().to_string())
                .collect();
            (view, shadowed)
        };
        let forward = build(&entries);
        let mut shuffled = entries.clone();
        let len = shuffled.len();
        let mut x = seed;
        for i in (1..len).rev() {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let j = usize::try_from(x >> 33).unwrap() % (i + 1);
            shuffled.swap(i, j);
        }
        let reverse = build(&shuffled);
        prop_assert_eq!(forward, reverse);
    }
}
