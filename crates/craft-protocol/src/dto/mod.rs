//! Wire data-transfer objects.
//!
//! These types are the *public* representation of craft resources. They are
//! deliberately independent from any internal domain model (PRD §9, AGENTS.md
//! §7): internal structs are never serialized directly, so internal refactors
//! cannot silently change the wire format.
//!
//! Conventions shared by every DTO:
//!
//! * identifiers are opaque prefixed strings (see [`crate::ids`]);
//! * timestamps are RFC 3339 UTC strings;
//! * every top-level resource carries `schema_version` (defaults to `1` when
//!   absent) so representations can evolve independently of the protocol
//!   version;
//! * mutable resources carry a `revision` used for optimistic concurrency
//!   (`expected_revision` in update requests);
//! * optional fields are omitted when absent; unknown fields are ignored on
//!   input; enums that may grow have a catch-all `Unknown` variant (or `Other`
//!   for [`ItemKind`]).

mod agent;
mod approval;
mod catalog;
mod client;
mod diagnostics;
mod item;
mod process;
mod project;
mod runtime;
mod session;
mod snapshot;
mod turn;

pub use agent::*;
pub use approval::*;
pub use catalog::*;
pub use client::*;
pub use diagnostics::*;
pub use item::*;
pub use process::*;
pub use project::*;
pub use runtime::*;
pub use session::*;
pub use snapshot::*;
pub use turn::*;

/// A free-form JSON object used for extensible metadata bags.
pub type JsonObject = serde_json::Map<String, serde_json::Value>;

/// Default for `schema_version` fields.
#[must_use]
pub const fn default_schema_version() -> u32 {
    crate::version::DTO_SCHEMA_VERSION
}

pub(crate) fn is_empty_object(map: &JsonObject) -> bool {
    map.is_empty()
}
