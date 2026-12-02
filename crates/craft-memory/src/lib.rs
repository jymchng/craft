//! # craft-memory
//!
//! The pure core of craft's **agentic memory** (WP12; design in
//! `docs/architecture/memory.md`, study in `docs/research/tui/claude-code-memory.md` §4).
//! Durable state lives in the daemon database behind the `MemoryRepository`
//! port (`craft-application`); this crate holds the logic every writer and
//! reader shares, with no I/O:
//!
//! | Module | Contents |
//! |---|---|
//! | [`limits`] | [`MemoryLimits`] and [`IndexLimits`] (body 16 KiB, index 200 lines / 25 KiB / 160 characters) |
//! | [`sanitize`] | markup neutralisation, secret rejection, size and line caps ([`SecretDetector`]) |
//! | [`slug`] | [`slugify`]: free text to a [`MemoryName`](craft_domain::entities::MemoryName) |
//! | [`links`] | `[[name]]` parsing outside code |
//! | [`claims`] | path and symbol claims for staleness checks |
//! | [`draft`] | [`prepare`]: the one write normaliser (sanitise, links, claims, validation) |
//! | [`index`] | the cache-stable memory index renderer with bucketed ages |
//! | [`codec`] | the Claude Code file layout (frontmatter + Markdown, `MEMORY.md`) for export and import |
//!
//! ## Rules
//!
//! 1. **Deterministic.** Every function is a pure function of its inputs; time
//!    is a parameter. The index renderer is byte-stable for the same entries
//!    and the same `now` (the turn's recorded start), so retries hit the
//!    provider's prompt cache.
//! 2. **Untrusted text in, inert text out.** Bodies and descriptions are
//!    model-written and may derive from injected tool output: control
//!    characters, bidirectional overrides, zero-width characters and text that
//!    imitates harness markup are neutralised on write *and* on render;
//!    secret-shaped values are rejected, never stored.
//! 3. **Depends on `craft-domain` only.**

#![warn(missing_docs)]

pub mod claims;
pub mod codec;
pub mod draft;
pub mod index;
pub mod limits;
pub mod links;
pub mod sanitize;
pub mod search;
pub mod slug;
pub mod verify;

pub use claims::extract_claims;
pub use codec::{
    CodecError, Field, Frontmatter, ImportedMemory, MemoryFile, MemoryMdLine, parse_memory_md,
    render_memory_md,
};
pub use draft::{MemoryDraft, MemoryInputError, prepare};
pub use index::{
    AgeBucket, INDEX_PREAMBLE, IndexLine, IndexPressure, RenderedIndex, age_bucket, render_index,
};
pub use limits::{IndexLimits, MemoryLimits};
pub use links::{body_links, parse_links};
pub use sanitize::{
    BuiltinSecretDetector, SanitizeError, SecretDetector, neutralize, sanitize_body,
    sanitize_description,
};
pub use slug::slugify;
