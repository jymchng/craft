//! Layer merging with provenance tracking.
//!
//! Semantics: tables are merged key by key (deep merge); every other value,
//! including arrays, is replaced wholesale by the higher-precedence layer.

use std::collections::BTreeMap;
use std::fmt;

use serde::Serialize;
use toml::{Table, Value};

/// The kind of a configuration layer, lowest to highest precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerKind {
    /// Built-in defaults.
    Defaults,
    /// System-wide file (`/etc/craft/config.toml`).
    System,
    /// User file (`~/.config/craft/config.toml`).
    User,
    /// Project file (`<project>/.craft/config.toml`).
    Project,
    /// Workspace file (`<workspace>/.craft/workspace.toml`).
    Workspace,
    /// The selected configuration profile (`[profiles.<name>]`, ADR 0031).
    Profile,
    /// Session-level overrides.
    Session,
    /// `CRAFT_*` environment variables.
    Env,
    /// Command-line overrides.
    Cli,
}

impl LayerKind {
    /// Stable lowercase name.
    pub fn as_str(self) -> &'static str {
        match self {
            LayerKind::Defaults => "defaults",
            LayerKind::System => "system",
            LayerKind::User => "user",
            LayerKind::Project => "project",
            LayerKind::Workspace => "workspace",
            LayerKind::Profile => "profile",
            LayerKind::Session => "session",
            LayerKind::Env => "env",
            LayerKind::Cli => "cli",
        }
    }
}

impl fmt::Display for LayerKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where a value came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Origin {
    /// Layer kind.
    pub layer: LayerKind,
    /// Human-readable origin: a file path, an env var name, `--set key=value`, or `built-in`.
    pub source: String,
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} layer ({})", self.layer, self.source)
    }
}

/// Provenance of one configuration key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProvenanceEntry {
    /// The winning origin.
    pub origin: Origin,
    /// Lower-precedence origins that also set this key, oldest first.
    pub shadowed: Vec<Origin>,
}

/// Which layer set each (leaf) key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Provenance {
    entries: BTreeMap<String, ProvenanceEntry>,
}

impl Provenance {
    /// Winning origin for `path`.
    pub fn origin_of(&self, path: &str) -> Option<&Origin> {
        self.entries.get(path).map(|e| &e.origin)
    }
    /// Origin of the first key nested below `path` (for table-valued paths).
    pub fn origin_below(&self, path: &str) -> Option<&Origin> {
        let prefix = format!("{path}.");
        self.entries
            .iter()
            .find(|(k, _)| k.starts_with(&prefix))
            .map(|(_, e)| &e.origin)
    }
    /// Full entry for `path`.
    pub fn entry(&self, path: &str) -> Option<&ProvenanceEntry> {
        self.entries.get(path)
    }
    /// Iterates all entries in key order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &ProvenanceEntry)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), v))
    }
    /// Number of tracked keys.
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    /// Whether nothing is tracked.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Renders a table `key = layer (source)`, one key per line. Keys set only
    /// by built-in defaults are included so the report is complete.
    pub fn report(&self) -> String {
        let width = self.entries.keys().map(String::len).max().unwrap_or(0);
        let mut s = String::new();
        for (k, e) in &self.entries {
            s.push_str(&format!("{k:width$}  {}\n", e.origin));
        }
        s
    }

    fn record(&mut self, path: &str, origin: &Origin) {
        match self.entries.get_mut(path) {
            Some(e) => {
                let prev = std::mem::replace(&mut e.origin, origin.clone());
                e.shadowed.push(prev);
            }
            None => {
                self.entries.insert(
                    path.to_owned(),
                    ProvenanceEntry {
                        origin: origin.clone(),
                        shadowed: Vec::new(),
                    },
                );
            }
        }
    }

    fn forget_below(&mut self, path: &str) {
        let prefix = format!("{path}.");
        self.entries.retain(|k, _| !k.starts_with(&prefix));
    }
}

/// Merges `layer` into `base`, recording provenance for every leaf written.
pub fn merge_layer(base: &mut Table, layer: Table, origin: &Origin, prov: &mut Provenance) {
    merge_tables(base, layer, "", origin, prov);
}

fn join(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{prefix}.{key}")
    }
}

fn merge_tables(
    base: &mut Table,
    layer: Table,
    prefix: &str,
    origin: &Origin,
    prov: &mut Provenance,
) {
    for (key, incoming) in layer {
        let path = join(prefix, &key);
        match (base.get_mut(&key), incoming) {
            (Some(Value::Table(existing)), Value::Table(incoming)) => {
                merge_tables(existing, incoming, &path, origin, prov);
            }
            (slot, incoming) => {
                // Replacement: a table replaced by a non-table drops its
                // children's provenance; a non-table replaced by a table is
                // re-recorded leaf by leaf below.
                let replacing_table = matches!(slot, Some(Value::Table(_)));
                if replacing_table {
                    prov.forget_below(&path);
                }
                match incoming {
                    Value::Table(t) => {
                        // Replace non-table (or insert) with the table's contents.
                        base.remove(&key);
                        prov.entries.remove(&path);
                        let mut fresh = Table::new();
                        merge_tables(&mut fresh, t, &path, origin, prov);
                        base.insert(key, Value::Table(fresh));
                    }
                    other => {
                        base.insert(key, other);
                        prov.record(&path, origin);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Table {
        toml::from_str(s).unwrap()
    }
    fn o(layer: LayerKind, src: &str) -> Origin {
        Origin {
            layer,
            source: src.to_owned(),
        }
    }

    #[test]
    fn tables_deep_merge_scalars_and_arrays_replace() {
        let mut base = t("[a]\nx = 1\ny = [1,2]\n[a.b]\nz = 1\n");
        let mut prov = Provenance::default();
        merge_layer(
            &mut base,
            t("[a]\ny = [3]\n[a.b]\nw = 2\n"),
            &o(LayerKind::User, "u"),
            &mut prov,
        );
        assert_eq!(base, t("[a]\nx = 1\ny = [3]\n[a.b]\nz = 1\nw = 2\n"));
    }

    #[test]
    fn provenance_tracks_winner_and_shadowed() {
        let mut base = Table::new();
        let mut prov = Provenance::default();
        merge_layer(
            &mut base,
            t("[s]\np = 1\nq = 1\n"),
            &o(LayerKind::Defaults, "built-in"),
            &mut prov,
        );
        merge_layer(
            &mut base,
            t("[s]\np = 2\n"),
            &o(LayerKind::User, "/u.toml"),
            &mut prov,
        );
        merge_layer(
            &mut base,
            t("[s]\np = 3\n"),
            &o(LayerKind::Cli, "--set s.p=3"),
            &mut prov,
        );
        let e = prov.entry("s.p").unwrap();
        assert_eq!(e.origin.layer, LayerKind::Cli);
        assert_eq!(
            e.shadowed.iter().map(|o| o.layer).collect::<Vec<_>>(),
            vec![LayerKind::Defaults, LayerKind::User]
        );
        assert_eq!(prov.origin_of("s.q").unwrap().layer, LayerKind::Defaults);
    }

    #[test]
    fn type_changes_replace_and_clean_provenance() {
        let mut base = Table::new();
        let mut prov = Provenance::default();
        merge_layer(
            &mut base,
            t("[a]\nx = 1\ny = 2\n"),
            &o(LayerKind::Defaults, "d"),
            &mut prov,
        );
        merge_layer(&mut base, t("a = 5\n"), &o(LayerKind::User, "u"), &mut prov);
        assert_eq!(base, t("a = 5\n"));
        assert!(prov.origin_of("a.x").is_none());
        assert_eq!(prov.origin_of("a").unwrap().layer, LayerKind::User);
        merge_layer(
            &mut base,
            t("[a]\nk = 1\n"),
            &o(LayerKind::Cli, "c"),
            &mut prov,
        );
        assert_eq!(base, t("[a]\nk = 1\n"));
        assert!(prov.origin_of("a").is_none());
        assert_eq!(prov.origin_of("a.k").unwrap().layer, LayerKind::Cli);
    }

    #[test]
    fn report_lists_keys() {
        let mut base = Table::new();
        let mut prov = Provenance::default();
        merge_layer(
            &mut base,
            t("a = 1\n"),
            &o(LayerKind::Defaults, "built-in"),
            &mut prov,
        );
        assert!(prov.report().contains("a  defaults layer (built-in)"));
    }
}
