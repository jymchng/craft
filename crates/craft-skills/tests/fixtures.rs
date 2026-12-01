//! The `workspace-basic` fixture mirrors the structure of real installed
//! skills: front-matter variety, `references/`, `scripts/`, `assets/`, a
//! catalog layout, a nested `SKILL.md`, an internal skill, a broken skill, a
//! symlinked skill directory and a `skills-lock.json` (v2) whose hashes were
//! computed by an independent implementation of the CLI algorithm.

use std::path::{Path, PathBuf};

use craft_skills::{
    Integrity, IntegrityPolicy, Provenance, SkillRegistry, SkillTrust, SkillsConfig,
    compute_skill_hash,
};

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/workspace-basic")
}

fn registry(config: SkillsConfig) -> SkillRegistry {
    // No user roots: tests never touch the real home directory.
    SkillRegistry::new(config.with_user_roots(Vec::new()))
}

fn codes(set: &craft_skills::SkillSet) -> Vec<(&'static str, Option<String>)> {
    set.diagnostics
        .iter()
        .map(|d| (d.code, d.skill.clone()))
        .collect()
}

#[test]
fn discovers_the_fixture_with_documented_precedence() {
    let ws = fixture();
    let reg = registry(SkillsConfig::default().with_trust(SkillTrust::AllProjects));
    let set = reg.resolve_for(Some(&ws));
    let names: Vec<&str> = set.entries.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        [
            "changelog",
            "claude-only",
            "code-review",
            "nested-parent",
            "pdf-tools",
            "tampered"
        ]
    );
    // `.agents/skills` wins over `.claude/skills`.
    let review = set.get("code-review").unwrap();
    assert!(review.skill.dir.starts_with(ws.join(".agents/skills")));
    assert!(
        set.shadowed
            .iter()
            .any(|s| s.name == "code-review" && s.hidden.starts_with(ws.join(".claude/skills")))
    );
    // The symlinked `.claude/skills/pdf-link` is the same skill: shadowed.
    assert!(
        set.shadowed
            .iter()
            .any(|s| s.name == "pdf-tools" && s.hidden.ends_with("pdf-link"))
    );
    // Catalog layout at level three is found; level four is not.
    assert!(
        set.get("changelog")
            .unwrap()
            .skill
            .dir
            .ends_with("catalog/writing/changelog")
    );
    assert!(set.get("release-notes").is_none());
    // A nested SKILL.md below a skill is not a separate skill.
    assert!(set.get("nested-child").is_none());
    // Internal skills are hidden by default; broken skills are reported.
    assert!(set.get("internal-helper").is_none());
    let c = codes(&set);
    assert!(c.contains(&("internal_skill", Some("internal-helper".into()))));
    assert!(c.contains(&("missing_description", Some("broken-skill".into()))));
    assert!(
        set.entries
            .values()
            .all(|e| e.skill.provenance == Provenance::Project)
    );
}

#[test]
fn manifest_fields_and_sizes() {
    let reg = registry(SkillsConfig::default());
    let pdf = reg.get(Some(&fixture()), "pdf-tools").unwrap();
    let m = &pdf.skill.manifest;
    assert_eq!(m.license.as_deref(), Some("Apache-2.0"));
    assert_eq!(m.argument_hint.as_deref(), Some("[pdf-file]"));
    assert_eq!(m.metadata["author"], "craft-fixtures");
    assert!(pdf.skill.body.starts_with("# PDF tools"));
    // SKILL.md, references/forms.md, scripts/fill.py, assets/logo.bin
    // (metadata.json is excluded).
    assert_eq!(pdf.skill.file_count, 4);
    assert!(pdf.skill.size_bytes > 0);
    let review = reg.get(Some(&fixture()), "code-review").unwrap();
    assert_eq!(
        review.skill.manifest.allowed_tools,
        ["fs_read", "shell(git diff:*)"]
    );
}

#[test]
fn lock_file_integrity() {
    let ws = fixture();
    let reg = registry(SkillsConfig::default());
    let set = reg.resolve_for(Some(&ws));
    assert_eq!(
        set.get("pdf-tools").unwrap().skill.integrity,
        Integrity::Verified
    );
    assert_eq!(
        set.get("code-review").unwrap().skill.integrity,
        Integrity::Verified
    );
    assert_eq!(
        set.get("changelog").unwrap().skill.integrity,
        Integrity::NoLockEntry
    );
    let tampered = set.get("tampered").unwrap();
    assert!(matches!(
        tampered.skill.integrity,
        Integrity::Mismatch { .. }
    ));
    assert!(
        !tampered.available(),
        "a mismatch makes the skill unavailable"
    );
    assert!(codes(&set).contains(&("integrity_mismatch", Some("tampered".into()))));

    let warn = registry(SkillsConfig::default().with_integrity(IntegrityPolicy::Warn));
    assert!(warn.get(Some(&ws), "tampered").unwrap().available());

    assert_eq!(
        compute_skill_hash(&ws.join(".agents/skills/pdf-tools"), &Default::default()).unwrap(),
        "345b22a90d4a7bb60f2aae970008c780a828f66986f09c6f2901b2d1e4fe5662"
    );
}

#[test]
fn claude_dir_can_be_switched_off() {
    let mut config = SkillsConfig::default();
    config.discovery = config.discovery.without_extra_project_dirs();
    let set = registry(config).resolve_for(Some(&fixture()));
    assert!(set.get("claude-only").is_none());
    assert!(set.shadowed.is_empty());
}

#[test]
fn no_workspace_means_no_project_skills() {
    let set = registry(SkillsConfig::default()).resolve_for(None);
    assert!(set.entries.is_empty());
}
