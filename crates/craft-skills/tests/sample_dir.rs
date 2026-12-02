//! Loads a real skills directory, read-only, when `CRAFT_SKILLS_SAMPLE_DIR`
//! is set (skipped with a printed reason otherwise).
//!
//! The directory is treated as a workspace: `.agents/skills/` (and the other
//! project locations) plus `skills-lock.json` at its root. If it has no
//! project locations but skill directories at its top level (a skill source
//! repository), those are loaded as a user location instead. Every
//! `SKILL.md` must parse, and every skill with a lock entry must verify.
//!
//! ```text
//! CRAFT_SKILLS_SAMPLE_DIR=/path/to/repo cargo test -p craft-skills --test sample_dir -- --nocapture
//! ```

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use craft_skills::{Integrity, IntegrityPolicy, Severity, SkillRegistry, SkillTrust, SkillsConfig};

#[test]
fn sample_directory_loads_and_verifies() {
    let Some(dir) = std::env::var_os("CRAFT_SKILLS_SAMPLE_DIR").map(PathBuf::from) else {
        println!("skipped: CRAFT_SKILLS_SAMPLE_DIR is not set");
        return;
    };
    assert!(dir.is_dir(), "{} is not a directory", dir.display());
    // Warn (the default, explicit here) so mismatches are reported per skill below.
    let mut config = SkillsConfig::default()
        .with_trust(SkillTrust::AllProjects)
        .with_integrity(IntegrityPolicy::Warn);
    config.include_internal = true;
    let reg = SkillRegistry::new(config.clone());
    let mut set = reg.resolve_for(Some(&dir));
    let _ = reg.verify(Some(&dir));
    set = if set.entries.is_empty() {
        println!("no project locations; loading the top level as a skills location");
        let reg = SkillRegistry::new(config.with_user_roots(vec![dir.clone()]));
        let _ = reg.verify(None);
        reg.resolve_for(None)
    } else {
        reg.resolve_for(Some(&dir))
    };
    for m in &set.missing {
        println!(
            "  missing: {} (lock entry without an installed skill)",
            m.name
        );
    }
    println!("{} skill(s) in {}", set.entries.len(), dir.display());
    for e in set.entries.values() {
        println!(
            "  {:<28} {:<8} files={:<5} bytes={:<10} integrity={}",
            e.name(),
            e.skill.provenance.label(),
            e.skill.file_count,
            e.skill.size_bytes,
            e.skill.integrity.label()
        );
    }
    for d in &set.diagnostics {
        println!("  {d}");
    }
    assert!(!set.entries.is_empty(), "no skills found");
    let parse_errors: Vec<String> = set
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error && d.code != "integrity_mismatch")
        .map(ToString::to_string)
        .collect();
    assert!(parse_errors.is_empty(), "errors: {parse_errors:#?}");
    let mismatches: Vec<String> = set
        .entries
        .values()
        .filter_map(|e| match &e.skill.integrity {
            Integrity::Mismatch { expected, actual } => Some(format!(
                "{}: expected {expected}, actual {actual}",
                e.name()
            )),
            _ => None,
        })
        .collect();
    assert!(mismatches.is_empty(), "lock mismatches: {mismatches:#?}");
}
