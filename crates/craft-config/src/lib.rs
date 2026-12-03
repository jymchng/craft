//! Hierarchical configuration for craft (PRD section 23).
//!
//! * [`CraftConfig`] is the typed model; secrets are only ever referenced via
//!   [`CredentialRef`].
//! * [`ConfigLoader`] merges layers (defaults, system, user, project, workspace,
//!   session, environment, CLI) and reports [`Provenance`].
//! * [`Diagnostic`]s describe unknown keys, invalid values, cross-field
//!   problems and deprecated settings.
//! * [`MigrationRegistry`] upgrades older `config_version`s.
//! * [`CraftPaths`] resolves platform directories.
//! * [`ConfigProfiles`] are the named configuration profiles
//!   (`[profiles.<name>]`, ADR 0031) and the one selected for a load.
//!
//! This crate is a leaf: it performs no logging setup and holds no global state.

mod diagnostic;
mod error;
mod loader;
mod merge;
pub mod migrate;
mod model;
pub mod paths;
mod profile;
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
pub use profile::{
    ConfigProfile, ConfigProfiles, DEFAULT_PROFILE_KEY, MAX_PROFILE_NAME_LEN, PROFILE_ENV_VAR,
    ProfileKey, ProfileKeyScope, ProfileSelector, SESSION_SCOPED_KEYS, SelectedProfile,
    SessionProfileSettings, is_valid_profile_name,
};
pub use schema::{DeprecatedKey, ValidationRules, check_structure, find_type_errors};
pub use validate::is_loopback_host;
