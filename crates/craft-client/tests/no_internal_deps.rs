//! AC-014: the SDK may depend on `craft-protocol` and on no other craft crate.
//! This mirrors the guard in `craft-protocol` and keeps the SDK honest as a
//! stand-in for third-party clients.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::process::Command;

const ALLOWED: &str = "craft-protocol";

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn cargo() -> String {
    std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned())
}

/// Textual check of every dependency table, including target-specific and
/// optional ones.
#[test]
fn cargo_toml_declares_no_other_craft_dependencies() {
    let manifest = std::fs::read_to_string(manifest_dir().join("Cargo.toml")).unwrap();
    let mut in_dep_table = false;
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_dep_table = trimmed.contains("dependencies");
            continue;
        }
        if in_dep_table && !trimmed.starts_with('#') && trimmed.contains("craft-") {
            assert!(
                trimmed.starts_with(ALLOWED),
                "craft-client may only depend on {ALLOWED}: `{trimmed}`"
            );
        }
    }
}

/// Direct dependencies of every kind according to `cargo metadata`.
#[test]
fn cargo_metadata_shows_only_the_protocol_crate() {
    let output = Command::new(cargo())
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
            "--manifest-path",
        ])
        .arg(manifest_dir().join("Cargo.toml"))
        .output()
        .expect("cargo metadata can be spawned");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let meta: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let me = meta["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "craft-client")
        .expect("craft-client package present");
    let craft_deps: Vec<&str> = me["dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap())
        .filter(|n| n.starts_with("craft-"))
        .collect();
    assert_eq!(craft_deps, vec![ALLOWED], "unexpected craft dependencies");
}

/// The resolved (transitive) graph with every feature: the only craft crates
/// reachable are `craft-client` itself and `craft-protocol`.
#[test]
fn resolved_tree_contains_no_internal_crates_besides_the_protocol() {
    let output = Command::new(cargo())
        .args([
            "tree",
            "--all-features",
            "--offline",
            "--prefix",
            "none",
            "-e",
            "normal,build,dev",
            "--manifest-path",
        ])
        .arg(manifest_dir().join("Cargo.toml"))
        .output()
        .expect("cargo tree can be spawned");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8_lossy(&output.stdout);
    for line in tree.lines().skip(1) {
        if line.starts_with("craft-") {
            assert!(
                line.starts_with(ALLOWED),
                "transitive dependency on internal crate: `{line}`"
            );
        }
    }
    assert!(tree.lines().any(|l| l.starts_with(ALLOWED)));
}

/// The SDK must not reach for the server-side crates in source either.
#[test]
fn source_never_mentions_internal_crates() {
    fn visit(dir: &std::path::Path, hits: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(&path, hits);
            } else if path.extension().is_some_and(|e| e == "rs")
                && path.file_name().is_some_and(|n| n != "no_internal_deps.rs")
            {
                let text = std::fs::read_to_string(&path).unwrap();
                for forbidden in [
                    "craft_domain",
                    "craft_application",
                    "craft_storage",
                    "craft_runtime",
                    "craft_server",
                    "craft_observability",
                    "craft_tools",
                    "craft_config",
                ] {
                    if text.contains(forbidden) {
                        hits.push(format!("{} mentions {forbidden}", path.display()));
                    }
                }
            }
        }
    }
    let mut hits = Vec::new();
    visit(&manifest_dir().join("src"), &mut hits);
    visit(&manifest_dir().join("tests"), &mut hits);
    assert!(hits.is_empty(), "{hits:?}");
}
