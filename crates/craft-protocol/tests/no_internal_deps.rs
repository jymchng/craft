//! AC-014: third-party clients implement the protocol without linking internal
//! runtime crates, so `craft-protocol` must not depend on any `craft-*` crate.

// Test helpers (outside `#[test]` fns) may unwrap: failing loudly is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::process::Command;

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Inspects `Cargo.toml` textually: no dependency table entry may name a
/// `craft-*` crate (other than the package's own name in `[package]`).
#[test]
fn cargo_toml_declares_no_craft_dependencies() {
    let manifest = std::fs::read_to_string(manifest_dir().join("Cargo.toml")).unwrap();
    let mut in_dep_table = false;
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_dep_table = trimmed.contains("dependencies");
            continue;
        }
        if in_dep_table && !trimmed.starts_with('#') {
            assert!(
                !trimmed.starts_with("craft-") && !trimmed.contains("craft-"),
                "craft-protocol must not depend on internal crates: `{trimmed}`"
            );
        }
    }
}

/// Direct dependencies according to `cargo metadata --no-deps` (needs no
/// network access and sees every dependency kind and optional dependency).
#[test]
fn cargo_metadata_direct_dependencies_have_no_craft_crates() {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let output = Command::new(cargo)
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
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let meta: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let me = meta["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "craft-protocol")
        .expect("craft-protocol package present");
    for dep in me["dependencies"].as_array().unwrap() {
        let name = dep["name"].as_str().unwrap();
        assert!(
            !name.starts_with("craft-"),
            "craft-protocol depends on internal crate `{name}`"
        );
    }
}

/// The resolved (transitive) graph, with every feature enabled, via
/// `cargo tree`. Skipped only if cargo cannot resolve offline.
#[test]
fn resolved_dependency_tree_has_no_craft_crates() {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let output = Command::new(cargo)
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
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8_lossy(&output.stdout);
    for (i, line) in tree.lines().enumerate() {
        // The first line is the package itself.
        if i > 0 {
            assert!(
                !line.starts_with("craft-"),
                "transitive dependency on internal crate: `{line}`"
            );
        }
    }
    assert!(
        tree.lines().count() > 1,
        "unexpectedly empty dependency tree"
    );
}

/// The heavy runtime stacks must not leak into the wire contract either.
#[test]
fn no_runtime_or_transport_stack_in_dependencies() {
    let manifest = std::fs::read_to_string(manifest_dir().join("Cargo.toml")).unwrap();
    for forbidden in ["tokio", "axum", "sqlx", "reqwest", "hyper"] {
        let mut in_dep_table = false;
        for line in manifest.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_dep_table = trimmed.contains("dependencies");
                continue;
            }
            assert!(
                !(in_dep_table && trimmed.starts_with(forbidden)),
                "forbidden dependency `{forbidden}`"
            );
        }
    }
}
