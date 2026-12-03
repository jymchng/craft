//! Hierarchical configuration for craft (PRD section 23).
//!
//! * [`CraftConfig`] is the typed model; secrets are only ever referenced via
//!   [`CredentialRef`].
//! * [`ConfigLoader`] merges layers (defaults, system, user, project, workspace,
//!   session, environment, CLI) and reports [`Provenance`].
//! * [`Diagnostic`]s describe unknown keys, invalid values, cross-field
//!   problems and deprecated settings.
//! * [`MigrationRegistry`] upgrades older `config_version`s.
//! * [`CraftPaths`] resolves platform directories; [`runtime_dir`] vets and
//!   chooses the runtime directory the daemon and its clients share.
//!
//! This crate is a leaf: it performs no logging setup and holds no global state.

mod diagnostic;
mod error;
mod loader;
mod merge;
pub mod migrate;
mod model;
pub mod paths;
pub mod runtime_dir;
mod schema;
mod validate;

pub use diagnostic::{Diagnostic, Severity, has_errors};
pub use error::ConfigError;
pub use loader::{
    ConfigLoader, ConfigSource, ENV_PREFIX, LayerInfo, LoadOutcome, ResolvedConfig,
    UNTRUSTED_LAYER_ALLOWED_SECTIONS, env_var_path, parse_value,
};
pub use merge::{LayerKind, Origin, Provenance, ProvenanceEntry, merge_layer};
pub use migrate::{Migration, MigrationError, MigrationRegistry, MigrationReport, RenameKey};
pub use model::*;
pub use paths::{CraftPaths, PathOverrides, PathsError, Platform};
pub use runtime_dir::{
    Identity, Refusal, RefusalKind, RuntimeDirCandidate, RuntimeDirError, RuntimeDirSelection,
    RuntimeDirSource, VetMode,
};
pub use schema::{DeprecatedKey, ValidationRules, check_structure, find_type_errors};
pub use validate::is_loopback_host;
