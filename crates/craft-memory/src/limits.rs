//! Size and rate limits. They are **policy**, enforced in code (the sanitiser,
//! the index renderer and the memory service), never by prompt text.

/// Limits on one entry and on a scope. The defaults are the WP12 design values
/// (`docs/architecture/memory.md` §Limits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryLimits {
    /// Longest body, in bytes (UTF-8).
    pub max_body_bytes: usize,
    /// Most lines in a body.
    pub max_body_lines: usize,
    /// Most explicit links on one entry (body links are capped by the body size).
    pub max_links: usize,
    /// Most claims kept per revision (extra ones are dropped, not an error).
    pub max_claims: usize,
    /// Most active entries in one scope (enforced by the service).
    pub max_entries_per_scope: usize,
    /// Most body bytes over the active entries of one scope (service).
    pub max_scope_body_bytes: usize,
    /// Most writes in one turn (service).
    pub max_writes_per_turn: u32,
    /// Most writes in one session (service).
    pub max_writes_per_session: u32,
}

impl MemoryLimits {
    /// The design defaults.
    pub const DEFAULT: Self = Self {
        max_body_bytes: 16 * 1024,
        max_body_lines: 400,
        max_links: 32,
        max_claims: 64,
        max_entries_per_scope: 2_000,
        max_scope_body_bytes: 2 * 1024 * 1024,
        max_writes_per_turn: 20,
        max_writes_per_session: 100,
    };
}

impl Default for MemoryLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Caps of the injected memory index (Claude Code's `MEMORY.md` read limits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexLimits {
    /// Most lines, including the overflow line.
    pub max_lines: usize,
    /// Most bytes of the rendered text, including newlines and the overflow line.
    pub max_bytes: usize,
    /// Most characters in one line (descriptions are shortened to fit).
    pub max_line_chars: usize,
    /// Fraction (percent) of either cap at which the write path warns.
    pub near_percent: usize,
}

impl IndexLimits {
    /// 200 lines, 25 KiB, 160 characters per line, warn at 80 %.
    pub const DEFAULT: Self = Self {
        max_lines: 200,
        max_bytes: 25 * 1024,
        max_line_chars: 160,
        near_percent: 80,
    };
}

impl Default for IndexLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}
