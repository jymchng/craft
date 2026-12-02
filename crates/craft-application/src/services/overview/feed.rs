//! The daemon-wide feed: live fan-out of committed feed entries and the
//! replay-to-live subscription over the durable feed (ADR 0022).
//!
//! # Replay-to-live handoff
//!
//! [`FeedHub::subscribe`] follows the same *register, then read* order as the
//! session [`SubscriptionHub`](crate::services::SubscriptionHub):
//!
//! 1. **register** the live receiver, so every entry published from now on
//!    is buffered;
//! 2. read the committed feed head `H` and the retained floor;
//! 3. validate the cursor (`after > H` is `cursor_invalid`, `after` below the
//!    floor is `cursor_expired`);
//! 4. replay `(after, H]` from the **store** in pages, filtering visibility;
//! 5. emit [`FeedFrame::Live`], then deliver buffered live entries.
//!
//! The consumer de-duplicates by `feed_sequence` (`<=` its cursor is dropped)
//! and never trusts the live channel for completeness: when a live entry is
//! not `cursor + 1` it re-reads `(cursor, entry]` from the store first. Holes
//! in the store-wide numbering (retention, out-of-order publication by two
//! writers) therefore cost one read and never lose an entry.
//!
//! # Backpressure
//!
//! Each subscriber owns a bounded queue. Publishing never blocks; a full
//! queue terminates the subscription with [`FeedFrame::ResyncRequired`]
//! carrying the cursor to resume from, then [`FeedFrame::Closed`].

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use craft_domain::ids::SessionId;
use tokio::sync::Notify;

use super::super::error::{ErrorKind, ServiceError, ServiceResult};
use super::super::principal::{Grant, Principal};
use crate::ports::{FeedEntry, FeedKind, HubStateStore};

/// Live feed subscriptions allowed at once (daemon-wide).
pub const MAX_FEED_SUBSCRIBERS: usize = 1024;
/// Entries buffered per live subscriber before it must resynchronize.
pub const FEED_BUFFER: usize = 1024;
/// Entries read from the store per replay page.
pub const FEED_REPLAY_PAGE: u32 = 500;
/// Longest accepted workspace path prefix (bytes).
pub const MAX_PATH_PREFIX: usize = 4096;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Which entries a feed consumer wants (visibility is always applied on top).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FeedFilter {
    /// Only sessions whose workspace working directory is this path or below
    /// it (component-wise prefix). Principal entries without a session
    /// (`preferences`) always pass.
    pub workspace_path_prefix: Option<String>,
    /// Only these kinds (empty: all).
    pub kinds: Vec<FeedKind>,
    /// Only these sessions (empty: all).
    pub session_ids: Vec<SessionId>,
}

impl FeedFilter {
    /// Validate and normalise (trailing `/` removed except for the root).
    pub fn normalised(mut self) -> ServiceResult<Self> {
        if let Some(p) = &self.workspace_path_prefix {
            if p.is_empty() || p.len() > MAX_PATH_PREFIX || p.contains('\0') {
                return Err(ServiceError::validation(
                    "workspace_path_prefix",
                    "must be a non-empty path of at most 4096 bytes",
                ));
            }
            let trimmed = p.trim_end_matches('/');
            self.workspace_path_prefix = Some(if trimmed.is_empty() {
                "/".to_owned()
            } else {
                trimmed.to_owned()
            });
        }
        Ok(self)
    }

    /// Whether `entry` passes the filter.
    #[must_use]
    pub fn matches(&self, entry: &FeedEntry) -> bool {
        let e = &entry.entry;
        (self.kinds.is_empty() || self.kinds.contains(&e.kind))
            && (self.session_ids.is_empty()
                || e.session_id.is_some_and(|s| self.session_ids.contains(&s)))
            && match (&self.workspace_path_prefix, &e.scope.workspace_path) {
                (None, _) => true,
                (Some(_), None) => e.session_id.is_none(),
                (Some(prefix), Some(path)) => path_has_prefix(path, prefix),
            }
    }
}

/// Component-wise path prefix: `/a/b` matches `/a/b` and `/a/b/c`, never
/// `/a/bc`.
#[must_use]
pub fn path_has_prefix(path: &str, prefix: &str) -> bool {
    if prefix == "/" {
        return path.starts_with('/');
    }
    let path = path.trim_end_matches('/');
    path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Whether `principal` may see `entry`.
///
/// * principal-scoped entries (attention, preferences): only that user;
/// * session entries: the operator, the session owner, and holders of a
///   session or project grant (every access level may observe);
/// * an entry without owner (its session was deleted before projection):
///   operators only.
#[must_use]
pub fn visible_to(principal: &Principal, entry: &FeedEntry) -> bool {
    let scope = &entry.entry.scope;
    if let Some(p) = scope.principal_id {
        return p == principal.user_id;
    }
    if principal.is_operator() {
        return true;
    }
    if scope.owner_id == Some(principal.user_id) {
        return true;
    }
    principal.grants.iter().any(|g| match g {
        Grant::Session { session_id, .. } => entry.entry.session_id == Some(*session_id),
        Grant::Project { project_id, .. } => scope.project_id == Some(*project_id),
        Grant::RawPayloadRead | Grant::Operator => false,
    })
}

/// One item of a feed subscription.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedFrame {
    /// A visible entry matching the filter.
    Entry(Box<FeedEntry>),
    /// Replay of `(after, H]` is complete; live entries follow.
    Live,
    /// The consumer fell behind (bounded buffer) or the store could not be
    /// read. Resubscribe after `from` (or start over when `None`). `Closed`
    /// follows.
    ResyncRequired {
        /// Last position processed.
        from: Option<u64>,
        /// `slow_consumer` or `history_unavailable`.
        reason: &'static str,
    },
    /// The stream is over.
    Closed,
}

#[derive(Debug, Default)]
struct SubState {
    live: VecDeque<FeedEntry>,
    terminated: bool,
    closed: bool,
}

#[derive(Debug)]
struct SubShared {
    id: u64,
    cap: usize,
    state: Mutex<SubState>,
    notify: Notify,
}

impl SubShared {
    fn push(&self, entry: &FeedEntry) {
        let mut st = lock(&self.state);
        if st.terminated || st.closed {
            return;
        }
        if st.live.len() >= self.cap {
            st.terminated = true;
            st.live.clear();
        } else {
            st.live.push_back(entry.clone());
        }
        drop(st);
        self.notify.notify_one();
    }
}

/// Live fan-out of committed feed entries. Delivery only: the store is
/// authoritative.
#[derive(Debug)]
pub struct FeedHub {
    subs: Mutex<Vec<Arc<SubShared>>>,
    next_id: AtomicU64,
    max_subscribers: usize,
    buffer: usize,
}

impl Default for FeedHub {
    fn default() -> Self {
        Self::new(MAX_FEED_SUBSCRIBERS, FEED_BUFFER)
    }
}

impl FeedHub {
    /// A hub with explicit bounds.
    #[must_use]
    pub fn new(max_subscribers: usize, buffer: usize) -> Self {
        Self {
            subs: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(1),
            max_subscribers: max_subscribers.max(1),
            buffer: buffer.max(1),
        }
    }

    /// Live subscriptions.
    #[must_use]
    pub fn subscriber_count(&self) -> usize {
        lock(&self.subs).len()
    }

    /// Offer committed entries (ascending). Never blocks, never fails.
    pub fn publish(&self, entries: &[FeedEntry]) {
        if entries.is_empty() {
            return;
        }
        let subs = lock(&self.subs).clone();
        for sub in subs {
            for e in entries {
                sub.push(e);
            }
        }
    }

    /// Close every subscription (daemon shutdown).
    pub fn close_all(&self) {
        let subs = std::mem::take(&mut *lock(&self.subs));
        for s in subs {
            lock(&s.state).closed = true;
            s.notify.notify_one();
        }
    }

    fn unregister(&self, id: u64) {
        lock(&self.subs).retain(|s| s.id != id);
    }

    /// Register, read the head, validate the cursor and return a handle that
    /// replays `(after, H]` and then goes live. `after = None` replays the
    /// whole retained feed; use the head as `after` to receive live entries
    /// only.
    pub async fn subscribe(
        self: &Arc<Self>,
        store: Arc<dyn HubStateStore>,
        principal: Principal,
        after: Option<u64>,
        filter: FeedFilter,
    ) -> ServiceResult<FeedSubscription> {
        let shared = Arc::new(SubShared {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            cap: self.buffer,
            state: Mutex::new(SubState::default()),
            notify: Notify::new(),
        });
        {
            let mut subs = lock(&self.subs);
            if subs.len() >= self.max_subscribers {
                return Err(ServiceError::new(
                    ErrorKind::RateLimited,
                    "too many feed subscriptions",
                )
                .with_detail("limit", self.max_subscribers as u64));
            }
            subs.push(shared.clone());
        }
        let mut sub = FeedSubscription {
            hub: Arc::clone(self),
            shared,
            store,
            principal,
            filter,
            cursor: after,
            replay_through: 0,
            live: false,
            reading: None,
            settle: None,
            page: VecDeque::new(),
            frames: VecDeque::new(),
            finished: false,
        };
        let bounds = sub.store.feed_bounds().await?;
        check_cursor(after, bounds)?;
        let head = bounds.head.unwrap_or(0);
        sub.replay_through = head.max(after.unwrap_or(0));
        if after.unwrap_or(0) < head {
            sub.reading = Some(head);
        }
        Ok(sub)
    }
}

/// Validate a feed cursor against the retained range.
pub fn check_cursor(after: Option<u64>, bounds: crate::ports::FeedBounds) -> ServiceResult<()> {
    let head = bounds.head.unwrap_or(0);
    if let Some(a) = after
        && a > head
    {
        return Err(ServiceError::new(
            ErrorKind::CursorInvalid,
            "feed cursor is ahead of the feed head",
        )
        .with_detail("reason", "cursor is ahead of the feed head")
        .with_detail("head_feed_sequence", head));
    }
    let a = after.unwrap_or(0);
    // Entries `(a, earliest)` were pruned: the cursor can no longer be served
    // gap-free. `after = None` means "from the beginning of what is retained".
    if after.is_some()
        && let Some(earliest) = bounds.earliest
        && a.saturating_add(1) < earliest
    {
        return Err(ServiceError::new(
            ErrorKind::CursorExpired,
            "feed history before the requested cursor is no longer retained; reload with session.list and resubscribe from the head",
        )
        .with_detail("requested_after_feed_sequence", a)
        .with_detail("earliest_available_feed_sequence", earliest)
        .with_detail("head_feed_sequence", head));
    }
    if after.is_some() && bounds.earliest.is_none() && a < head {
        // Everything up to the head was pruned.
        return Err(ServiceError::new(
            ErrorKind::CursorExpired,
            "feed history before the requested cursor is no longer retained; reload with session.list and resubscribe from the head",
        )
        .with_detail("requested_after_feed_sequence", a)
        .with_detail("head_feed_sequence", head));
    }
    Ok(())
}

/// A principal's view of the feed: replay, then live. Dropping it
/// unregisters from the hub. [`next`](Self::next) is cancel-safe.
pub struct FeedSubscription {
    hub: Arc<FeedHub>,
    shared: Arc<SubShared>,
    store: Arc<dyn HubStateStore>,
    principal: Principal,
    filter: FeedFilter,
    /// Highest `feed_sequence` processed (delivered or filtered out).
    cursor: Option<u64>,
    /// End of the replay phase (the head observed at subscription time).
    replay_through: u64,
    /// `Live` was emitted.
    live: bool,
    /// Read the store up to this sequence (replay or hole repair).
    reading: Option<u64>,
    /// Once the current page is consumed, the cursor covers this sequence
    /// (holes at the end of a read range).
    settle: Option<u64>,
    page: VecDeque<FeedEntry>,
    frames: VecDeque<FeedFrame>,
    finished: bool,
}

impl std::fmt::Debug for FeedSubscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FeedSubscription")
            .field("cursor", &self.cursor)
            .field("live", &self.live)
            .finish_non_exhaustive()
    }
}

impl Drop for FeedSubscription {
    fn drop(&mut self) {
        self.hub.unregister(self.shared.id);
    }
}

enum LiveNext {
    Entry(Box<FeedEntry>),
    Terminated,
    Closed,
    Idle,
}

impl FeedSubscription {
    /// Highest `feed_sequence` processed so far: the resume cursor.
    #[must_use]
    pub const fn delivered_through(&self) -> Option<u64> {
        self.cursor
    }

    /// End of the replay phase: the head observed at subscription time (or
    /// the cursor when it was already there).
    #[must_use]
    pub const fn replayed_through(&self) -> u64 {
        self.replay_through
    }

    /// Entries buffered for this subscriber.
    #[must_use]
    pub fn buffered_len(&self) -> usize {
        lock(&self.shared.state).live.len()
    }

    /// Stop; the next [`next`](Self::next) yields `Closed` once.
    pub fn close(&mut self) {
        self.hub.unregister(self.shared.id);
        self.page.clear();
        self.reading = None;
        self.frames.clear();
        if !self.finished {
            self.frames.push_back(FeedFrame::Closed);
        }
    }

    fn resync(&mut self, reason: &'static str) {
        self.hub.unregister(self.shared.id);
        self.page.clear();
        self.reading = None;
        self.settle = None;
        self.frames.push_back(FeedFrame::ResyncRequired {
            from: self.cursor,
            reason,
        });
        self.frames.push_back(FeedFrame::Closed);
    }

    fn wants(&self, e: &FeedEntry) -> bool {
        visible_to(&self.principal, e) && self.filter.matches(e)
    }

    /// Advances the cursor over `e`; returns it when the consumer wants it.
    fn consume(&mut self, e: FeedEntry) -> Option<FeedFrame> {
        if self.cursor.is_some_and(|c| e.feed_sequence <= c) {
            return None;
        }
        self.cursor = Some(e.feed_sequence);
        self.wants(&e).then(|| FeedFrame::Entry(Box::new(e)))
    }

    fn pop_live(&self) -> LiveNext {
        let mut st = lock(&self.shared.state);
        if st.terminated {
            LiveNext::Terminated
        } else if let Some(e) = st.live.pop_front() {
            LiveNext::Entry(Box::new(e))
        } else if st.closed {
            LiveNext::Closed
        } else {
            LiveNext::Idle
        }
    }

    /// The next frame, or `None` after `Closed`.
    pub async fn next(&mut self) -> Option<FeedFrame> {
        loop {
            if let Some(f) = self.frames.pop_front() {
                if f == FeedFrame::Closed {
                    self.finished = true;
                }
                return Some(f);
            }
            if self.finished {
                return None;
            }
            if let Some(e) = self.page.pop_front() {
                if let Some(frame) = self.consume(e) {
                    return Some(frame);
                }
                continue;
            }
            if let Some(t) = self.settle.take() {
                self.cursor = self.cursor.max(Some(t));
            }
            if let Some(through) = self.reading {
                self.read_page(through).await;
                continue;
            }
            if !self.live {
                self.live = true;
                return Some(FeedFrame::Live);
            }
            match self.pop_live() {
                LiveNext::Terminated => self.resync("slow_consumer"),
                LiveNext::Closed => self.frames.push_back(FeedFrame::Closed),
                LiveNext::Entry(e) => {
                    let c = self.cursor.unwrap_or(0);
                    if e.feed_sequence <= c {
                        continue;
                    }
                    if e.feed_sequence > c + 1 {
                        // A hole: never trust the channel for completeness;
                        // re-read `(cursor, entry]` from the store.
                        self.reading = Some(e.feed_sequence);
                        continue;
                    }
                    if let Some(frame) = self.consume(*e) {
                        return Some(frame);
                    }
                }
                // `notify_one` keeps a permit when nobody waits, so a publish
                // between the check and the wait is not lost.
                LiveNext::Idle => self.shared.notify.notified().await,
            }
        }
    }

    async fn read_page(&mut self, through: u64) {
        match self
            .store
            .read_feed(self.cursor, Some(through), FEED_REPLAY_PAGE)
            .await
        {
            Ok(entries) => {
                if entries.len() < FEED_REPLAY_PAGE as usize {
                    self.reading = None;
                    self.settle = Some(through);
                }
                self.page = entries.into();
            }
            Err(e) => {
                tracing::warn!(
                    component = "application",
                    operation = "feed.replay",
                    error = %e,
                    "feed read failed; asking the client to resynchronize"
                );
                self.resync("history_unavailable");
            }
        }
    }
}

/// One page of `feed.replay`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedPage {
    /// Visible entries matching the filter, ascending.
    pub entries: Vec<FeedEntry>,
    /// Resume cursor: every entry up to here was examined.
    pub through: u64,
    /// Feed head when the page was read.
    pub head: u64,
    /// More entries exist after `through` (up to `head`).
    pub has_more: bool,
}

/// Read one page of the feed after `after` (pull model for transports that
/// cannot push). Scans at most `4 * limit` stored entries so a mostly
/// invisible range still returns promptly with an advanced cursor.
pub async fn replay_page(
    store: &dyn HubStateStore,
    principal: &Principal,
    after: Option<u64>,
    limit: u32,
    filter: &FeedFilter,
) -> ServiceResult<FeedPage> {
    let bounds = store.feed_bounds().await?;
    check_cursor(after, bounds)?;
    let head = bounds.head.unwrap_or(0);
    let limit = limit.clamp(1, FEED_REPLAY_PAGE);
    let mut cursor = after.unwrap_or(0);
    let mut entries = Vec::new();
    let mut scanned = 0u32;
    'scan: while cursor < head && scanned < limit.saturating_mul(4) {
        let page = store.read_feed(Some(cursor), Some(head), limit).await?;
        if page.is_empty() {
            cursor = head;
            break;
        }
        let full = page.len() >= limit as usize;
        for e in page {
            scanned += 1;
            cursor = e.feed_sequence;
            if visible_to(principal, &e) && filter.matches(&e) {
                entries.push(e);
                if entries.len() >= limit as usize {
                    break 'scan;
                }
            }
        }
        if !full {
            cursor = head;
        }
    }
    Ok(FeedPage {
        entries,
        through: cursor,
        head,
        has_more: cursor < head,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_prefix_is_component_wise() {
        assert!(path_has_prefix("/a/b", "/a/b"));
        assert!(path_has_prefix("/a/b/c", "/a/b"));
        assert!(path_has_prefix("/a/b/", "/a/b"));
        assert!(!path_has_prefix("/a/bc", "/a/b"));
        assert!(!path_has_prefix("/x", "/a"));
        assert!(path_has_prefix("/x", "/"));
    }

    #[test]
    fn filter_normalises_prefix() {
        let f = FeedFilter {
            workspace_path_prefix: Some("/repo/".into()),
            ..FeedFilter::default()
        }
        .normalised()
        .expect("valid");
        assert_eq!(f.workspace_path_prefix.as_deref(), Some("/repo"));
        let root = FeedFilter {
            workspace_path_prefix: Some("///".into()),
            ..FeedFilter::default()
        }
        .normalised()
        .expect("valid");
        assert_eq!(root.workspace_path_prefix.as_deref(), Some("/"));
        assert!(
            FeedFilter {
                workspace_path_prefix: Some(String::new()),
                ..FeedFilter::default()
            }
            .normalised()
            .is_err()
        );
    }

    #[test]
    fn cursor_rules() {
        use crate::ports::FeedBounds;
        let b = FeedBounds {
            earliest: Some(5),
            head: Some(10),
        };
        assert!(check_cursor(None, b).is_ok());
        assert!(check_cursor(Some(4), b).is_ok());
        assert!(check_cursor(Some(10), b).is_ok());
        assert_eq!(
            check_cursor(Some(11), b).map_err(|e| e.kind()),
            Err(ErrorKind::CursorInvalid)
        );
        assert_eq!(
            check_cursor(Some(3), b).map_err(|e| e.kind()),
            Err(ErrorKind::CursorExpired)
        );
        let empty = FeedBounds::default();
        assert!(check_cursor(Some(0), empty).is_ok());
        assert!(check_cursor(None, empty).is_ok());
        let pruned = FeedBounds {
            earliest: None,
            head: Some(7),
        };
        assert!(check_cursor(Some(7), pruned).is_ok());
        assert_eq!(
            check_cursor(Some(2), pruned).map_err(|e| e.kind()),
            Err(ErrorKind::CursorExpired)
        );
    }
}
