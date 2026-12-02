//! The `workspace-basic` fixture mirrors the structure of real installed
//! skills: front-matter variety, `references/`, `scripts/`, `assets/`, a
//! catalog layout, a nested `SKILL.md`, an internal skill, a broken skill, a
//! symlinked skill directory (as `npx skills add -a claude-code -a universal`
//! creates) and a `skills-lock.json` (v2) whose hashes were computed by an
//! independent implementation of the CLI algorithm.
//!
//! The fixture's `.claude/` directory is stored as `dot-claude/` (so tools
//! that read `.claude/skills/` do not pick the fixture up as live skills of
//! this repository) and materialised into a temporary copy by every test.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::{Path, PathBuf};

use craft_skills::{
    Integrity, IntegrityPolicy, Provenance, SkillRegistry, SkillTrust, SkillsConfig,
    compute_skill_hash,
};

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/workspace-basic");
    support::materialize(&src)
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
    let (_tmp, ws) = fixture();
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
    // The symlinked `.claude/skills/pdf-link` is the same directory as
    // `.agents/skills/pdf-tools`: counted once, not reported as a collision.
    assert!(!set.shadowed.iter().any(|s| s.name == "pdf-tools"));
    assert!(codes(&set).contains(&("duplicate_directory", Some("pdf-tools".into()))));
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
    let (_tmp, ws) = fixture();
    let reg = registry(SkillsConfig::default());
    let pdf = reg.get(Some(&ws), "pdf-tools").unwrap();
    let m = &pdf.skill.manifest;
    assert_eq!(m.license.as_deref(), Some("Apache-2.0"));
    assert_eq!(m.argument_hint.as_deref(), Some("[pdf-file]"));
    assert_eq!(m.metadata["author"], "craft-fixtures");
    assert!(pdf.skill.body.starts_with("# PDF tools"));
    // SKILL.md, references/forms.md, scripts/fill.py, assets/logo.bin
    // (metadata.json is excluded).
    assert_eq!(pdf.skill.file_count, 4);
    assert!(pdf.skill.size_bytes > 0);
    assert_eq!(pdf.skill.lock_source_type.as_deref(), Some("github"));
    let review = reg.get(Some(&ws), "code-review").unwrap();
    assert_eq!(
        review.skill.manifest.allowed_tools,
        ["fs_read", "shell(git diff:*)"]
    );
}

#[test]
fn lock_state_is_pending_until_verified() {
    let (_tmp, ws) = fixture();
    let reg = registry(SkillsConfig::default());
    // Scanning (the prompt path) never hashes.
    let set = reg.resolve_for(Some(&ws));
    assert_eq!(
        set.get("pdf-tools").unwrap().skill.integrity,
        Integrity::Pending
    );
    assert_eq!(
        set.get("pdf-tools").unwrap().skill.integrity.label(),
        "pending"
    );
    assert!(
        set.get("tampered").unwrap().available(),
        "not known to be modified yet"
    );
    assert_eq!(
        set.get("changelog").unwrap().skill.integrity.label(),
        "untracked"
    );
    // A lock entry without an installed skill is `missing`.
    assert_eq!(set.missing.len(), 1);
    assert_eq!(set.missing[0].name, "removed-skill");

    // Verification hashes the pending skills (three) and caches the result.
    assert_eq!(reg.verify(Some(&ws)), 3);
    assert_eq!(reg.verify(Some(&ws)), 0, "cached");
    let set = reg.resolve_for(Some(&ws));
    assert_eq!(
        set.get("pdf-tools").unwrap().skill.integrity,
        Integrity::Verified
    );
    assert_eq!(
        set.get("pdf-tools").unwrap().skill.integrity.label(),
        "tracked"
    );
    assert_eq!(
        set.get("code-review").unwrap().skill.integrity,
        Integrity::Verified
    );
    let tampered = set.get("tampered").unwrap();
    assert!(matches!(
        tampered.skill.integrity,
        Integrity::Mismatch { .. }
    ));
    assert_eq!(tampered.skill.integrity.label(), "modified");
    assert!(
        tampered.available(),
        "by default (Warn) a verified mismatch is reported but the skill stays usable"
    );
    assert!(codes(&set).contains(&("integrity_mismatch", Some("tampered".into()))));
    assert!(
        set.diagnostics
            .iter()
            .any(|d| d.code == "integrity_mismatch"
                && d.skill.as_deref() == Some("tampered")
                && d.severity == craft_skills::Severity::Warning)
    );
    // The cache survives a rescan; a changed file invalidates it.
    let _ = reg.reload(Some(&ws));
    assert_eq!(
        reg.get(Some(&ws), "pdf-tools").unwrap().skill.integrity,
        Integrity::Verified
    );
    std::fs::write(
        ws.join(".agents/skills/pdf-tools/references/forms.md"),
        "edited, longer\n",
    )
    .unwrap();
    let report = reg.reload(Some(&ws));
    assert_eq!(report.changed, ["pdf-tools"]);
    assert_eq!(
        reg.get(Some(&ws), "pdf-tools").unwrap().skill.integrity,
        Integrity::Pending
    );
    let report = reg.reload_and_verify(Some(&ws));
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code == "integrity_mismatch" && d.skill.as_deref() == Some("pdf-tools"))
    );

    // Enforce makes a verified mismatch unavailable.
    let enforce = registry(SkillsConfig::default().with_integrity(IntegrityPolicy::Enforce));
    let _ = enforce.verify(Some(&ws));
    let tampered = enforce.get(Some(&ws), "tampered").unwrap();
    assert_eq!(tampered.skill.integrity.label(), "modified");
    assert!(
        !tampered.available(),
        "Enforce: a verified mismatch makes the skill unavailable"
    );
}

#[test]
fn fixture_hash_matches_the_lock() {
    let (_tmp, ws) = fixture();
    assert_eq!(
        compute_skill_hash(&ws.join(".agents/skills/pdf-tools"), &Default::default()).unwrap(),
        "345b22a90d4a7bb60f2aae970008c780a828f66986f09c6f2901b2d1e4fe5662"
    );
}

#[test]
fn claude_dir_can_be_switched_off() {
    let (_tmp, ws) = fixture();
    let mut config = SkillsConfig::default();
    config.discovery = config.discovery.without_extra_project_dirs();
    let set = registry(config).resolve_for(Some(&ws));
    assert!(set.get("claude-only").is_none());
    assert!(set.shadowed.is_empty());
}

#[test]
fn no_workspace_means_no_project_skills() {
    let set = registry(SkillsConfig::default()).resolve_for(None);
    assert!(set.entries.is_empty());
}
