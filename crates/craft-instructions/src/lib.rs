//! Instruction memory for craft: the `CLAUDE.md` / `AGENTS.md` family.
//!
//! A pure resolver (no I/O of its own, every read goes through
//! [`InstructionFs`]) that turns a workspace plus operator-owned locations
//! into an ordered [`InstructionBundle`]:
//!
//! * **discovery** of managed, user, project, rule and local files, the
//!   directory walk from the workspace root down to the working directory
//!   ([`resolve`] module docs give the exact order);
//! * **`@path` imports**: relative to the importing file, at most four hops,
//!   cycles refused, ignored inside code spans and fenced blocks, `\ ` for a
//!   space; a repository file may only import files inside the workspace
//!   (an external import is reported as `external_import_untrusted` and never
//!   read);
//! * **HTML comments** stripped outside code blocks;
//! * **rules** (`.claude/rules/**/*.md`, `.craft/rules/**/*.md`): unscoped
//!   rules load with the project files, rules with `paths:` globs activate on
//!   demand;
//! * **on-demand activation** ([`Resolver::activations_for`]): nested
//!   instruction files and path-scoped rules become part of the session's
//!   instructions when the agent touches a file under them. The caller
//!   persists the returned [`Activation`]s and passes them back on every
//!   later resolution, so they survive compaction, restart and replay;
//! * **caps and diagnostics**: files above 4 MiB are skipped, on-demand files
//!   are cut at 40,000 characters, the bundle has a byte budget; every skip,
//!   cut or refusal is a [`Diagnostic`], never a silent drop.
//!
//! **Trust.** Repository files are context under a trust label
//! ([`Trust`]); the label never grants anything. Permissions are decided by
//! the permission broker, which does not read prompt text.
//!
//! See `docs/architecture/memory.md` for the design.

mod fs;
mod model;
pub mod paths;
mod render;
mod resolve;
pub mod text;

pub use fs::{FsError, InstructionFs, MemoryFs};
pub use model::{
    Activation, ActivationKind, DEFAULT_MAX_ENTRIES, DEFAULT_MAX_FILE_BYTES,
    DEFAULT_MAX_TOTAL_BYTES, DEFAULT_ON_DEMAND_MAX_CHARS, Diagnostic, DiagnosticCode, EntryKind,
    InstructionBundle, InstructionEntry, MAX_IMPORT_DEPTH, MAX_RULE_GLOBS, OperatorSources,
    ResolveRequest, ResolverConfig, Scope, SourcePolicy, Trust,
};
pub use render::{PREFACE, render};
pub use resolve::{Resolver, resolve};
