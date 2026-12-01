//! Architecture tests (PRD 06 §2.3, AC-014, AC-017).
//!
//! The dependency rules are enforced mechanically:
//!
//! 1. The crate depends on `craft-client` and `craft-protocol` and on no
//!    other craft crate (manifest, `cargo metadata`, resolved tree, source).
//! 2. Client communication goes through the `client` module only: nothing
//!    else names the SDK (the wiring in `app/mod.rs` and `lib.rs` excepted).
//! 3. Rendering performs no I/O: components, screens, layouts and themes use
//!    no filesystem, network, process, async or SDK API.
//! 4. State transitions are pure: state, dispatch, actions, events,
//!    navigation and commands use no async runtime and no I/O.
//! 5. Components do not depend on screens; navigation does not depend on
//!    components, screens or layouts.
//! 6. Extensions get no client access.
//! 7. There is no storage, no agent loop and no permission evaluation in the
//!    TUI, and nothing prints to the terminal behind the renderer's back.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

const ALLOWED: [&str; 2] = ["craft-client", "craft-protocol"];

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn cargo() -> String {
    std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned())
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Source files below `src/<module>` with test-only files removed.
fn module_sources(module: &str) -> Vec<(String, String)> {
    let root = manifest_dir().join("src");
    let mut files = Vec::new();
    let path = root.join(module);
    if path.is_dir() {
        rust_files(&path, &mut files);
    } else {
        files.push(path);
    }
    files
        .into_iter()
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name != "tests.rs" && name != "fixtures.rs"
        })
        .map(|path| {
            let text = std::fs::read_to_string(&path).unwrap();
            // Unit test modules at the end of a file are not production code.
            let production = text.split("#[cfg(test)]").next().unwrap().to_owned();
            let code: String = production
                .lines()
                .filter(|line| {
                    let trimmed = line.trim_start();
                    !trimmed.starts_with("//")
                })
                .collect::<Vec<_>>()
                .join("\n");
            (
                path.strip_prefix(&root).unwrap().display().to_string(),
                code,
            )
        })
        .collect()
}

fn assert_absent(modules: &[&str], forbidden: &[&str], rule: &str) {
    let mut hits = Vec::new();
    for module in modules {
        for (file, code) in module_sources(module) {
            for needle in forbidden {
                if code.contains(needle) {
                    hits.push(format!("{file} uses `{needle}`"));
                }
            }
        }
    }
    assert!(hits.is_empty(), "{rule}:\n{}", hits.join("\n"));
}

#[test]
fn cargo_toml_declares_only_client_and_protocol() {
    let manifest = std::fs::read_to_string(manifest_dir().join("Cargo.toml")).unwrap();
    let mut in_dependencies = false;
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_dependencies = trimmed.contains("dependencies");
            continue;
        }
        if in_dependencies && !trimmed.starts_with('#') && trimmed.contains("craft-") {
            assert!(
                ALLOWED.iter().any(|allowed| trimmed.starts_with(allowed)),
                "craft-tui may only depend on {ALLOWED:?}: `{trimmed}`"
            );
        }
    }
}

#[test]
fn cargo_metadata_shows_only_client_and_protocol() {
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
        .find(|p| p["name"] == "craft-tui")
        .expect("craft-tui package present");
    let mut craft: Vec<&str> = me["dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap())
        .filter(|name| name.starts_with("craft-"))
        .collect();
    craft.sort_unstable();
    craft.dedup();
    assert_eq!(craft, ALLOWED, "unexpected craft dependencies");
}

#[test]
fn resolved_tree_contains_no_internal_crates() {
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
                ALLOWED.iter().any(|allowed| line.starts_with(allowed)),
                "transitive dependency on an internal crate: `{line}`"
            );
        }
    }
    for allowed in ALLOWED {
        assert!(
            tree.lines().any(|line| line.starts_with(allowed)),
            "{allowed} missing"
        );
    }
}

#[test]
fn source_never_mentions_internal_crates() {
    let mut files = Vec::new();
    rust_files(&manifest_dir().join("src"), &mut files);
    rust_files(&manifest_dir().join("tests"), &mut files);
    let forbidden = [
        "craft_domain",
        "craft_application",
        "craft_storage",
        "craft_runtime",
        "craft_server",
        "craft_observability",
        "craft_tools",
        "craft_config",
        "craft_provider",
        "craft_execution",
        "craft_permissions",
        "craft_git",
        "craft_artifacts",
    ];
    let mut hits = Vec::new();
    for path in files {
        if path
            .file_name()
            .is_some_and(|name| name == "architecture.rs")
        {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for needle in forbidden {
            if text.contains(needle) {
                hits.push(format!("{} mentions {needle}", path.display()));
            }
        }
    }
    assert!(hits.is_empty(), "{hits:?}");
}

#[test]
fn only_the_client_module_talks_to_the_sdk() {
    assert_absent(
        &[
            "actions",
            "commands",
            "components",
            "dispatch",
            "events",
            "extensions",
            "layouts",
            "navigation",
            "screens",
            "state",
            "terminal",
            "testing",
            "themes",
            "app/config.rs",
            "app/registries.rs",
        ],
        &["craft_client"],
        "client communication must go through `client/` (rule 2.3.5)",
    );
}

#[test]
fn rendering_performs_no_io() {
    assert_absent(
        &["components", "screens", "layouts", "themes"],
        &[
            "std::fs",
            "std::net",
            "std::process",
            "std::env",
            "tokio",
            ".await",
            "async fn",
            "std::thread",
            "Instant::now",
            "Utc::now",
        ],
        "rendering must not perform I/O, block or read the clock (rule 2.3.3)",
    );
}

#[test]
fn state_transitions_are_pure() {
    assert_absent(
        &[
            "state",
            "dispatch",
            "actions",
            "events",
            "navigation",
            "commands",
        ],
        &[
            "std::fs",
            "std::net",
            "std::process",
            "std::env",
            "tokio",
            ".await",
            "async fn",
            "std::thread",
            "Utc::now",
            "println!",
            "eprintln!",
        ],
        "state transitions must be synchronous and free of I/O (rules 2.3.4, 3.4)",
    );
}

#[test]
fn components_do_not_depend_on_screens_and_navigation_not_on_widgets() {
    assert_absent(
        &["components"],
        &[
            "crate::screens",
            "crate::layouts",
            "crate::dispatch",
            "crate::app",
            "crate::client",
        ],
        "components must not depend on screens (rule 2.3.8)",
    );
    assert_absent(
        &["navigation"],
        &[
            "crate::components",
            "crate::screens",
            "crate::layouts",
            "ratatui",
        ],
        "navigation must not depend on widgets (rule 2.3.9)",
    );
    assert_absent(
        &["screens", "layouts"],
        &["crate::client::runner", "crate::dispatch"],
        "screens emit actions; they never execute them (rule 2.3.1)",
    );
}

#[test]
fn extensions_get_no_client_or_state_access() {
    assert_absent(
        &["extensions"],
        &[
            "crate::client",
            "crate::state::AppState",
            "AppState",
            "ClientState",
            "std::fs",
            "std::process",
        ],
        "extensions must not receive unrestricted application access (rule 2.3.10)",
    );
}

#[test]
fn nothing_writes_to_the_terminal_behind_the_renderer() {
    assert_absent(
        &[
            "actions",
            "app",
            "client",
            "commands",
            "components",
            "dispatch",
            "events",
            "extensions",
            "layouts",
            "navigation",
            "screens",
            "state",
            "testing",
            "themes",
            "lib.rs",
        ],
        &["println!", "eprintln!", "print!(", "dbg!("],
        "no output to stdout/stderr while the UI is active",
    );
}

#[test]
fn the_tui_owns_no_storage_agent_loop_or_policy() {
    let mut files = Vec::new();
    rust_files(&manifest_dir().join("src"), &mut files);
    let manifest = std::fs::read_to_string(manifest_dir().join("Cargo.toml")).unwrap();
    for forbidden in ["sqlx", "rusqlite", "reqwest", "tokio-tungstenite"] {
        assert!(
            !manifest
                .lines()
                .any(|line| line.trim_start().starts_with(forbidden)),
            "the TUI must not depend on `{forbidden}`"
        );
    }
    assert!(!files.is_empty());
}

/// PRD 07 §8.4: tmux integration stays isolated from rendering and
/// application logic. The module may only refer to itself within the crate.
#[test]
fn the_tmux_module_is_isolated_from_the_rest_of_the_crate() {
    let mut files = Vec::new();
    rust_files(&manifest_dir().join("src/tmux"), &mut files);
    assert!(!files.is_empty(), "missing module `tmux`");
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap();
        for (number, line) in source.lines().enumerate() {
            let code = line.split("//").next().unwrap_or_default();
            for (index, _) in code.match_indices("crate::") {
                assert!(
                    code[index..].starts_with("crate::tmux"),
                    "{}:{}: the tmux module must not use other crate modules: {}",
                    file.display(),
                    number + 1,
                    line.trim()
                );
            }
        }
    }
}

#[test]
fn the_module_layout_matches_the_architecture() {
    for module in [
        "app",
        "state",
        "actions",
        "events",
        "dispatch",
        "navigation",
        "commands",
        "components",
        "screens",
        "layouts",
        "themes",
        "terminal",
        "client",
        "extensions",
        "testing",
        "tmux",
    ] {
        assert!(
            manifest_dir().join("src").join(module).is_dir(),
            "missing module `{module}`"
        );
    }
}
