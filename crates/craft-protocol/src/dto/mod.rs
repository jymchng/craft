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
mod artifact_ref;
mod catalog;
mod checkpoint;
mod client;
mod diagnostics;
mod execution;
mod governance;
mod hub;
mod item;
mod memory;
mod process;
mod profile;
mod project;
mod provider_invocation;
mod replay;
mod runtime;
mod session;
mod snapshot;
mod timeline;
mod tool_invocation;
mod trace;
mod transcript;
mod turn;

pub use agent::*;
pub use approval::*;
pub use artifact_ref::*;
pub use catalog::*;
pub use checkpoint::*;
pub use client::*;
pub use diagnostics::*;
pub use execution::*;
pub use governance::*;
pub use hub::*;
pub use item::*;
pub use memory::*;
pub use process::*;
pub use profile::*;
pub use project::*;
pub use provider_invocation::*;
pub use replay::*;
pub use runtime::*;
pub use session::*;
pub use snapshot::*;
pub use timeline::*;
pub use tool_invocation::*;
pub use trace::*;
pub use transcript::*;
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
