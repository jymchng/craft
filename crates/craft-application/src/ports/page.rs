//! Cursor-based pagination and optimistic-concurrency revisions shared by
//! the repository ports.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Page size used when the caller does not choose one.
pub const DEFAULT_PAGE_LIMIT: u32 = 50;
/// Hard upper bound on a page; larger requests are clamped.
pub const MAX_PAGE_LIMIT: u32 = 500;

/// An opaque continuation token.
///
/// Callers must treat it as a black box: its content is chosen by the backend
/// that produced it and is only valid for the same query (same filter and
/// sort). A malformed or foreign cursor yields
/// [`PortError::Constraint`](super::PortError::Constraint).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PageCursor(String);

impl PageCursor {
    /// Wrap a backend-chosen token.
    #[must_use]
    pub fn new(token: impl Into<String>) -> Self {
        Self(token.into())
    }

    /// The token text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PageCursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Which page to fetch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRequest {
    /// Continue after this cursor (`None` = first page).
    #[serde(default)]
    pub cursor: Option<PageCursor>,
    /// Maximum number of items (clamped to `1..=MAX_PAGE_LIMIT`).
    pub limit: u32,
}

impl Default for PageRequest {
    fn default() -> Self {
        Self::first(DEFAULT_PAGE_LIMIT)
    }
}

impl PageRequest {
    /// The first page with `limit` items.
    #[must_use]
    pub const fn first(limit: u32) -> Self {
        Self {
            cursor: None,
            limit,
        }
    }

    /// The page after `cursor`.
    #[must_use]
    pub fn after(cursor: PageCursor, limit: u32) -> Self {
        Self {
            cursor: Some(cursor),
            limit,
        }
    }

    /// `limit` clamped to `1..=MAX_PAGE_LIMIT`.
    #[must_use]
    pub fn effective_limit(&self) -> usize {
        self.limit.clamp(1, MAX_PAGE_LIMIT) as usize
    }
}

/// One page of results.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page<T> {
    /// Items in query order.
    pub items: Vec<T>,
    /// Cursor of the next page; `None` when this is the last page.
    #[serde(default)]
    pub next_cursor: Option<PageCursor>,
}

impl<T> Page<T> {
    /// A page with no continuation.
    #[must_use]
    pub fn last(items: Vec<T>) -> Self {
        Self {
            items,
            next_cursor: None,
        }
    }

    /// Whether more pages follow.
    #[must_use]
    pub const fn has_more(&self) -> bool {
        self.next_cursor.is_some()
    }

    /// Transform the items, keeping the cursor.
    pub fn map<U>(self, f: impl FnMut(T) -> U) -> Page<U> {
        Page {
            items: self.items.into_iter().map(f).collect(),
            next_cursor: self.next_cursor,
        }
    }
}

/// Sort direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortDirection {
    /// Smallest first.
    Ascending,
    /// Largest first (newest first for time keys).
    #[default]
    Descending,
}

/// Monotonic version of a stored record, used for optimistic concurrency.
///
/// A record starts at [`Revision::INITIAL`] and every successful update
/// increments it by one. Writers present the revision they read
/// (`expected`); a mismatch is a [`PortError::Conflict`](super::PortError::Conflict).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Revision(u64);

impl Revision {
    /// Revision of a freshly created record.
    pub const INITIAL: Self = Self(1);

    /// Wrap a raw value (backends only).
    #[must_use]
    pub const fn from_raw(value: u64) -> Self {
        Self(value)
    }

    /// The raw value.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The revision after one more update.
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

impl fmt::Display for Revision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "rev {}", self.0)
    }
}

/// A record together with its current [`Revision`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Versioned<T> {
    /// Current revision.
    pub revision: Revision,
    /// The record.
    pub value: T,
}

impl<T> Versioned<T> {
    /// Pair a value with its revision.
    #[must_use]
    pub const fn new(revision: Revision, value: T) -> Self {
        Self { revision, value }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_are_clamped() {
        assert_eq!(PageRequest::first(0).effective_limit(), 1);
        assert_eq!(PageRequest::first(10).effective_limit(), 10);
        assert_eq!(
            PageRequest::first(u32::MAX).effective_limit(),
            MAX_PAGE_LIMIT as usize
        );
        assert_eq!(PageRequest::default().limit, DEFAULT_PAGE_LIMIT);
    }

    #[test]
    fn revisions_increment() {
        assert_eq!(Revision::INITIAL.next().get(), 2);
        assert!(Revision::INITIAL < Revision::INITIAL.next());
        assert_eq!(Revision::INITIAL.to_string(), "rev 1");
    }

    #[test]
    fn page_map_keeps_cursor() {
        let p = Page {
            items: vec![1, 2],
            next_cursor: Some(PageCursor::new("x")),
        };
        let q = p.map(|n| n * 2);
        assert_eq!(q.items, vec![2, 4]);
        assert!(q.has_more());
        assert!(!Page::<u8>::last(vec![]).has_more());
    }
}
