//! Configuration version migration framework.
//!
//! Each [`Migration`] upgrades a raw TOML table from exactly one version to the
//! next. [`MigrationRegistry::migrate`] chains them. Migrations operate on raw
//! tables, before typed deserialisation, so they can rename or move keys that no
//! longer exist in the typed model.
//!
//! Layers are migrated individually (a user file written for v1 keeps working
//! after the daemon moves to v2). Rewriting a file to disk drops comments;
//! callers that persist migrated output should keep a backup.

use toml::{Table, Value};

use crate::model::CURRENT_CONFIG_VERSION;

/// Errors raised by migration.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MigrationError {
    /// The configuration is newer than this build understands.
    #[error("configuration version {found} is newer than the supported version {supported}")]
    TooNew {
        /// Version found.
        found: u32,
        /// Highest supported version.
        supported: u32,
    },
    /// No registered migration leads from `from`.
    #[error("no migration registered from configuration version {from} (target {target})")]
    NoPath {
        /// Version with no outgoing migration.
        from: u32,
        /// Requested target.
        target: u32,
    },
    /// `config_version` is not a non-negative integer.
    #[error("`config_version` must be a positive integer")]
    InvalidVersion,
    /// A migration step failed.
    #[error("migration {from} -> {to} failed: {message}")]
    Step {
        /// Source version.
        from: u32,
        /// Destination version.
        to: u32,
        /// Reason.
        message: String,
    },
}

/// A single-version-step migration over a raw table.
pub trait Migration: Send + Sync + std::fmt::Debug {
    /// Version this migration upgrades from.
    fn source_version(&self) -> u32;
    /// Version this migration produces; must be `from_version() + 1`.
    fn target_version(&self) -> u32 {
        self.source_version() + 1
    }
    /// Short human-readable description.
    fn description(&self) -> String;
    /// Applies the structural change. The registry updates `config_version`.
    fn apply(&self, table: &mut Table) -> Result<(), String>;
}

/// Renames (moves) a key, creating intermediate tables as needed. If the new
/// key is already set it wins and the old key is dropped.
#[derive(Debug, Clone)]
pub struct RenameKey {
    from_version: u32,
    old_path: String,
    new_path: String,
}

impl RenameKey {
    /// Creates a rename migration from `from_version` to `from_version + 1`.
    pub fn new(from_version: u32, old_path: &str, new_path: &str) -> Self {
        Self {
            from_version,
            old_path: old_path.to_owned(),
            new_path: new_path.to_owned(),
        }
    }
}

impl Migration for RenameKey {
    fn source_version(&self) -> u32 {
        self.from_version
    }
    fn description(&self) -> String {
        format!("rename `{}` to `{}`", self.old_path, self.new_path)
    }
    fn apply(&self, table: &mut Table) -> Result<(), String> {
        let Some(value) = remove_path(table, &self.old_path) else {
            return Ok(());
        };
        if get_path(table, &self.new_path).is_none() {
            set_path(table, &self.new_path, value)?;
        }
        Ok(())
    }
}

fn remove_path(table: &mut Table, path: &str) -> Option<Value> {
    let mut parts: Vec<&str> = path.split('.').collect();
    let last = parts.pop()?;
    let mut cur = table;
    for p in parts {
        cur = cur.get_mut(p)?.as_table_mut()?;
    }
    cur.remove(last)
}

fn get_path<'a>(table: &'a Table, path: &str) -> Option<&'a Value> {
    let mut parts = path.split('.');
    let mut cur = table.get(parts.next()?)?;
    for p in parts {
        cur = cur.as_table()?.get(p)?;
    }
    Some(cur)
}

fn set_path(table: &mut Table, path: &str, value: Value) -> Result<(), String> {
    let mut parts: Vec<&str> = path.split('.').collect();
    let Some(last) = parts.pop() else {
        return Err("empty path".to_owned());
    };
    let mut cur = table;
    for p in parts {
        let entry = cur
            .entry(p.to_owned())
            .or_insert_with(|| Value::Table(Table::new()));
        cur = entry
            .as_table_mut()
            .ok_or_else(|| format!("`{p}` is not a table"))?;
    }
    cur.insert(last.to_owned(), value);
    Ok(())
}

/// Result of a successful migration.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MigrationReport {
    /// Version before migration.
    pub from: u32,
    /// Version after migration.
    pub to: u32,
    /// Descriptions of applied steps.
    pub steps: Vec<String>,
}

impl MigrationReport {
    /// Whether anything was changed.
    pub fn migrated(&self) -> bool {
        self.from != self.to
    }
}

/// An ordered set of migrations.
#[derive(Debug, Default)]
pub struct MigrationRegistry {
    migrations: Vec<Box<dyn Migration>>,
}

impl MigrationRegistry {
    /// Migrations shipped with this build. There are none yet:
    /// `CURRENT_CONFIG_VERSION` is 1. Future schema changes register here.
    pub fn builtin() -> Self {
        Self::default()
    }

    /// Adds a migration.
    #[must_use]
    pub fn with(mut self, migration: impl Migration + 'static) -> Self {
        self.migrations.push(Box::new(migration));
        self
    }

    /// The version a table claims to be, defaulting to `default` when absent.
    pub fn version_of(table: &Table, default: u32) -> Result<u32, MigrationError> {
        match table.get("config_version") {
            None => Ok(default),
            Some(Value::Integer(i)) => u32::try_from(*i)
                .ok()
                .filter(|v| *v >= 1)
                .ok_or(MigrationError::InvalidVersion),
            Some(_) => Err(MigrationError::InvalidVersion),
        }
    }

    /// Migrates `table` in place up to `target`. A missing `config_version` is
    /// treated as `target` (the file is assumed current).
    pub fn migrate(
        &self,
        table: &mut Table,
        target: u32,
    ) -> Result<MigrationReport, MigrationError> {
        let from = Self::version_of(table, target)?;
        if from > target {
            return Err(MigrationError::TooNew {
                found: from,
                supported: target,
            });
        }
        let mut report = MigrationReport {
            from,
            to: from,
            steps: Vec::new(),
        };
        let mut version = from;
        while version < target {
            let step = self
                .migrations
                .iter()
                .find(|m| m.source_version() == version)
                .ok_or(MigrationError::NoPath {
                    from: version,
                    target,
                })?;
            step.apply(table).map_err(|message| MigrationError::Step {
                from: step.source_version(),
                to: step.target_version(),
                message,
            })?;
            version = step.target_version();
            table.insert(
                "config_version".to_owned(),
                Value::Integer(i64::from(version)),
            );
            report.steps.push(format!(
                "v{} -> v{}: {}",
                step.source_version(),
                version,
                step.description()
            ));
        }
        report.to = version;
        Ok(report)
    }

    /// Migrates TOML text to [`CURRENT_CONFIG_VERSION`] and returns the new text.
    pub fn migrate_str(
        &self,
        input: &str,
    ) -> Result<(String, MigrationReport), crate::ConfigError> {
        self.migrate_str_to(input, CURRENT_CONFIG_VERSION)
    }

    /// Migrates TOML text to `target`.
    pub fn migrate_str_to(
        &self,
        input: &str,
        target: u32,
    ) -> Result<(String, MigrationReport), crate::ConfigError> {
        let mut table: Table = toml::from_str(input).map_err(|e| crate::ConfigError::Parse {
            source_name: "<input>".to_owned(),
            message: e.to_string(),
        })?;
        let report = self.migrate(&mut table, target)?;
        let out = toml::to_string_pretty(&table)
            .map_err(|e| crate::ConfigError::Serialize(e.to_string()))?;
        Ok((out, report))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Table {
        toml::from_str(s).unwrap()
    }

    /// Example: v1 used `heartbeat_secs`; v2 renamed it.
    fn example_registry() -> MigrationRegistry {
        MigrationRegistry::default().with(RenameKey::new(
            1,
            "server.background.heartbeat_secs",
            "server.background.heartbeat_interval_seconds",
        ))
    }

    #[test]
    fn example_rename_migration_v1_to_v2() {
        let mut table =
            t("config_version = 1\n[server.background]\nheartbeat_secs = 7\nenabled = true\n");
        let report = example_registry().migrate(&mut table, 2).unwrap();
        assert_eq!(report.from, 1);
        assert_eq!(report.to, 2);
        assert!(report.migrated());
        assert_eq!(report.steps.len(), 1);
        assert_eq!(
            table,
            t(
                "config_version = 2\n[server.background]\nheartbeat_interval_seconds = 7\nenabled = true\n"
            )
        );
    }

    #[test]
    fn existing_new_key_wins_and_old_is_dropped() {
        let mut table = t(
            "config_version = 1\n[server.background]\nheartbeat_secs = 7\nheartbeat_interval_seconds = 9\n",
        );
        example_registry().migrate(&mut table, 2).unwrap();
        assert_eq!(
            table,
            t("config_version = 2\n[server.background]\nheartbeat_interval_seconds = 9\n")
        );
    }

    #[test]
    fn current_version_is_a_no_op_and_missing_version_means_current() {
        let mut table = t("[server]\nport = 1\n");
        let report = MigrationRegistry::builtin().migrate(&mut table, 1).unwrap();
        assert!(!report.migrated());
        assert_eq!(table, t("[server]\nport = 1\n"));
    }

    #[test]
    fn newer_than_supported_is_rejected() {
        let mut table = t("config_version = 9\n");
        assert_eq!(
            MigrationRegistry::builtin().migrate(&mut table, 1),
            Err(MigrationError::TooNew {
                found: 9,
                supported: 1
            })
        );
    }

    #[test]
    fn missing_step_is_reported() {
        let mut table = t("config_version = 1\n");
        assert_eq!(
            MigrationRegistry::builtin().migrate(&mut table, 3),
            Err(MigrationError::NoPath { from: 1, target: 3 })
        );
    }

    #[test]
    fn invalid_version_values() {
        for bad in [
            "config_version = 0",
            "config_version = -1",
            "config_version = \"1\"",
        ] {
            let mut table = t(bad);
            assert_eq!(
                MigrationRegistry::builtin().migrate(&mut table, 1),
                Err(MigrationError::InvalidVersion)
            );
        }
    }

    #[test]
    fn chains_multiple_steps() {
        let reg = example_registry().with(RenameKey::new(2, "agent.model", "agent.default_model"));
        let mut table = t(
            "config_version = 1\n[agent]\nmodel = \"m\"\n[server.background]\nheartbeat_secs = 1\n",
        );
        let report = reg.migrate(&mut table, 3).unwrap();
        assert_eq!(report.steps.len(), 2);
        assert_eq!(table.get("config_version"), Some(&Value::Integer(3)));
        assert_eq!(
            table
                .get("agent")
                .and_then(Value::as_table)
                .and_then(|a| a.get("default_model")),
            Some(&Value::String("m".into()))
        );
    }

    #[test]
    fn migrate_str_round_trips() {
        let (out, report) = example_registry()
            .migrate_str_to(
                "config_version = 1\n[server.background]\nheartbeat_secs = 3\n",
                2,
            )
            .unwrap();
        assert!(report.migrated());
        assert!(out.contains("heartbeat_interval_seconds = 3"));
        assert!(out.contains("config_version = 2"));
    }
}
