//! Cursor-based pagination shared by every `*.list` method.
//!
//! * Cursors are **opaque** strings minted by the server. Clients pass back the
//!   `next_cursor` of the previous page unchanged and never parse or construct
//!   one.
//! * A cursor is only valid for the same method and the same filter/sort
//!   parameters that produced it. Misuse yields `-32007` (`cursor_invalid`);
//!   a cursor that refers to data that no longer exists (retention, compaction)
//!   yields `-32008` (`cursor_expired`). In both cases restart from the first
//!   page.
//! * `limit` is a hint: the server clamps it to `1..=MAX_PAGE_LIMIT` and may
//!   return fewer items. The end of the list is signalled by an absent
//!   `next_cursor`, never by a short page.
//!
//! Event replay is paginated by **sequence number** instead of opaque cursors;
//! see [`crate::events`].
//!
//! ```
//! use craft_protocol::pagination::{PageRequest, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT};
//!
//! assert_eq!(PageRequest::default().effective_limit(), DEFAULT_PAGE_LIMIT);
//! let huge = PageRequest { cursor: None, limit: Some(1_000_000) };
//! assert_eq!(huge.effective_limit(), MAX_PAGE_LIMIT);
//! ```

use serde::{Deserialize, Serialize};

/// Page size used when `limit` is absent.
pub const DEFAULT_PAGE_LIMIT: u32 = 50;

/// Largest page size a server must honour.
pub const MAX_PAGE_LIMIT: u32 = 500;

/// Pagination request parameters, flattened into list-method params.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRequest {
    /// Opaque cursor from a previous page's `next_cursor`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Desired page size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

impl PageRequest {
    /// The page size after applying the default and the maximum.
    #[must_use]
    pub fn effective_limit(&self) -> u32 {
        self.limit
            .unwrap_or(DEFAULT_PAGE_LIMIT)
            .clamp(1, MAX_PAGE_LIMIT)
    }
}

/// Pagination information returned alongside a page, flattened into list results.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageInfo {
    /// Cursor for the next page; absent on the last page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// Sort direction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortDirection {
    /// Ascending.
    Asc,
    /// Descending.
    #[default]
    Desc,
}
