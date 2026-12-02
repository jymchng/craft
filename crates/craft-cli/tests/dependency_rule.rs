//! The CLI is a protocol client (PRD 18, AC-014): among craft crates it may
//! depend only on the SDK, the protocol, configuration, observability and
//! the TUI. This test parses the manifest and fails on anything else, so the
//! rule cannot erode silently.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;

const ALLOWED: [&str; 5] = [
    "craft-client",
    "craft-protocol",
    "craft-config",
    "craft-observability",
    "craft-tui",
];

/// Crates that would turn the CLI into a second execution implementation.
const FORBIDDEN_EXAMPLES: [&str; 6] = [
    "craft-domain",
    "craft-application",
    "craft-storage",
    "craft-runtime",
    "craft-execution",
    "craft-server",
];

fn dependency_names(table: &toml::Table, out: &mut BTreeSet<String>) {
    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        let Some(deps) = table.get(section).and_then(toml::Value::as_table) else {
            continue;
        };
        for (name, spec) in deps {
            // `foo = { package = "craft-storage" }` must not hide a crate.
            let package = spec
                .as_table()
                .and_then(|t| t.get("package"))
                .and_then(toml::Value::as_str)
                .unwrap_or(name);
            out.insert(package.to_owned());
        }
    }
    if let Some(targets) = table.get("target").and_then(toml::Value::as_table) {
        for target in targets.values().filter_map(toml::Value::as_table) {
            dependency_names(target, out);
        }
    }
}

fn manifest_dependencies(manifest: &str) -> BTreeSet<String> {
    let table: toml::Table = toml::from_str(manifest).unwrap();
    let mut names = BTreeSet::new();
    dependency_names(&table, &mut names);
    names
}

fn violations(manifest: &str) -> Vec<String> {
    manifest_dependencies(manifest)
        .into_iter()
        .filter(|name| name.starts_with("craft-") && !ALLOWED.contains(&name.as_str()))
        .collect()
}

#[test]
fn craft_cli_depends_only_on_the_allowed_craft_crates() {
    let manifest =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap();
    let found = violations(&manifest);
    assert!(
        found.is_empty(),
        "craft-cli must stay a protocol client; forbidden dependencies: {found:?}"
    );
    let deps = manifest_dependencies(&manifest);
    for required in ["craft-client", "craft-protocol"] {
        assert!(
            deps.contains(required),
            "{required} is the CLI's only way to the daemon"
        );
    }
}

#[test]
fn the_rule_catches_every_way_of_declaring_a_dependency() {
    for forbidden in FORBIDDEN_EXAMPLES {
        let plain = format!("[dependencies]\n{forbidden} = {{ workspace = true }}\n");
        assert_eq!(violations(&plain), vec![forbidden.to_owned()]);
        let dev = format!("[dev-dependencies]\n{forbidden} = \"1\"\n");
        assert_eq!(violations(&dev), vec![forbidden.to_owned()]);
        let target = format!("[target.'cfg(unix)'.dependencies]\n{forbidden} = \"1\"\n");
        assert_eq!(violations(&target), vec![forbidden.to_owned()]);
        let renamed =
            format!("[dependencies]\nstore = {{ package = \"{forbidden}\", version = \"1\" }}\n");
        assert_eq!(violations(&renamed), vec![forbidden.to_owned()]);
    }
    let fine = "[dependencies]\ncraft-client = { workspace = true }\nserde = \"1\"\n";
    assert!(violations(fine).is_empty());
}

#[test]
fn sources_do_not_name_forbidden_crates() {
    fn visit(dir: &std::path::Path, hits: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(&path, hits);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                for forbidden in FORBIDDEN_EXAMPLES {
                    let ident = format!("{}::", forbidden.replace('-', "_"));
                    if text.contains(&ident) {
                        hits.push(format!("{}: {ident}", path.display()));
                    }
                }
            }
        }
    }
    let mut hits = Vec::new();
    visit(
        std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")),
        &mut hits,
    );
    assert!(
        hits.is_empty(),
        "forbidden crate paths in sources: {hits:?}"
    );
}
