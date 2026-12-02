//! The session repository (PRD 01 §6).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::entities::{ExecutionMode, Session};
use craft_domain::events::{Event, NewEvent};
use craft_domain::ids::{ProjectId, SessionId, UserId, WorkspaceId};
use craft_domain::names::AgentId;
use craft_domain::state::SessionStatus;

use super::error::PortResult;
use super::page::{Page, PageRequest, Revision, SortDirection, Versioned};

/// How archived sessions are treated by a listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArchivedFilter {
    /// Only sessions that are not archived (the default).
    #[default]
    Exclude,
    /// Only archived sessions.
    Only,
    /// Both.
    Include,
}

/// Restriction on the session hierarchy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ParentFilter {
    /// Any session.
    #[default]
    Any,
    /// Only root sessions (no parent).
    RootsOnly,
    /// Only direct children of this session.
    ChildrenOf(SessionId),
}

/// Listing filters (PRD 01 §6.3). Every set field must match (logical AND);
/// vectors match any of their elements, except `tags`, which must **all** be
/// present on the session.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionFilter {
    /// Project.
    pub project_id: Option<ProjectId>,
    /// Workspace.
    pub workspace_id: Option<WorkspaceId>,
    /// Any of these statuses.
    pub statuses: Vec<SessionStatus>,
    /// Execution mode.
    pub execution_mode: Option<ExecutionMode>,
    /// Agent profile (`SessionConfig::agent_profile`).
    pub agent_id: Option<AgentId>,
    /// Hierarchy restriction.
    pub parent: ParentFilter,
    /// Owner.
    pub owner_id: Option<UserId>,
    /// Created at or after.
    pub created_after: Option<DateTime<Utc>>,
    /// Created strictly before.
    pub created_before: Option<DateTime<Utc>>,
    /// Last activity (`updated_at`) at or after.
    pub last_activity_after: Option<DateTime<Utc>>,
    /// Last activity strictly before.
    pub last_activity_before: Option<DateTime<Utc>>,
    /// All of these tags.
    pub tags: Vec<String>,
    /// Archived handling.
    pub archived: ArchivedFilter,
    /// Case-insensitive substring of the title.
    pub title_contains: Option<String>,
}

impl SessionFilter {
    /// Reference semantics of the filter. Backends push the same predicate
    /// down to storage; the in-memory backend calls this directly, and the
    /// contract tests pin the behavior.
    #[must_use]
    pub fn matches(&self, s: &Session) -> bool {
        self.project_id.is_none_or(|p| s.project_id == p)
            && self.workspace_id.is_none_or(|w| s.workspace_id == w)
            && (self.statuses.is_empty() || self.statuses.contains(&s.status))
            && self.execution_mode.is_none_or(|m| s.execution_mode == m)
            && self
                .agent_id
                .as_ref()
                .is_none_or(|a| s.config.agent_profile.as_ref() == Some(a))
            && match self.parent {
                ParentFilter::Any => true,
                ParentFilter::RootsOnly => s.parent_session_id.is_none(),
                ParentFilter::ChildrenOf(p) => s.parent_session_id == Some(p),
            }
            && self.owner_id.is_none_or(|o| s.owner_id == o)
            && self.created_after.is_none_or(|t| s.created_at >= t)
            && self.created_before.is_none_or(|t| s.created_at < t)
            && self.last_activity_after.is_none_or(|t| s.updated_at >= t)
            && self.last_activity_before.is_none_or(|t| s.updated_at < t)
            && self.tags.iter().all(|t| s.tags.contains(t))
            && match self.archived {
                ArchivedFilter::Exclude => s.archived_at.is_none(),
                ArchivedFilter::Only => s.archived_at.is_some(),
                ArchivedFilter::Include => true,
            }
            && self
                .title_contains
                .as_ref()
                .is_none_or(|needle| s.title.to_lowercase().contains(&needle.to_lowercase()))
    }
}

/// Sort key of a session listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SessionSortKey {
    /// `updated_at` (default).
    #[default]
    LastActivity,
    /// `created_at`.
    CreatedAt,
    /// Title, case-insensitive.
    Name,
    /// Status wire name.
    Status,
}

/// A session listing request. Ties on the sort key are always broken by
/// session id, so pagination is stable.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionQuery {
    /// What to include.
    pub filter: SessionFilter,
    /// What to sort by.
    pub sort: SessionSortKey,
    /// Direction.
    pub direction: SortDirection,
    /// Which page.
    pub page: PageRequest,
}

/// Sessions and their hierarchy.
///
/// The session's `last_event_sequence` is **owned by the event store**: it is
/// advanced by every append and any value supplied to `update` is ignored in
/// favor of the stored one. Every method that writes events does so in the
/// same atomic step as the session change.
#[async_trait]
pub trait SessionRepo: Send + Sync {
    /// Create `session` and append `initial_events` (typically
    /// `session.created`) atomically. The record starts at
    /// [`Revision::INITIAL`]. [`PortError::AlreadyExists`](super::PortError::AlreadyExists)
    /// if the id exists. Returns the stored session (with its updated
    /// `last_event_sequence`) and the persisted events.
    async fn create(
        &self,
        session: Session,
        initial_events: Vec<NewEvent>,
    ) -> PortResult<(Versioned<Session>, Vec<Event>)>;

    /// Fetch a session with its revision.
    async fn get(&self, id: &SessionId) -> PortResult<Versioned<Session>>;

    /// List sessions per [`SessionQuery`] with stable cursor pagination.
    async fn list(&self, query: &SessionQuery) -> PortResult<Page<Versioned<Session>>>;

    /// Replace the session if the stored revision equals `expected`
    /// (otherwise [`PortError::Conflict`](super::PortError::Conflict)), and
    /// append `events` in the same step. Returns the new revision and events.
    async fn update(
        &self,
        session: Session,
        expected: Revision,
        events: Vec<NewEvent>,
    ) -> PortResult<(Versioned<Session>, Vec<Event>)>;

    /// Delete the session aggregate (turns, items, approvals, tool executions,
    /// leases) if the revision matches, appending `tombstone`
    /// (`session.deleted`) first. The event log itself is **not** erased here:
    /// removal of history is the retention/redaction workflow's job and is
    /// recorded.
    async fn delete(
        &self,
        id: &SessionId,
        expected: Revision,
        tombstone: NewEvent,
    ) -> PortResult<Event>;

    /// Direct children of `parent`, ordered by `(created_at, id)`.
    async fn children(
        &self,
        parent: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<Versioned<Session>>>;

    /// Ancestors of `id`, nearest parent first, root last (empty for a root).
    /// This is what `Session::new_child` needs as its `ancestors` argument
    /// (for the parent).
    async fn ancestors(&self, id: &SessionId) -> PortResult<Vec<SessionId>>;

    /// All descendants of `root` (excluding it) in breadth-first order, i.e.
    /// by `(depth, created_at, id)`, limited to `max_depth` levels below
    /// `root` when given. The session tree.
    async fn descendants(
        &self,
        root: &SessionId,
        max_depth: Option<u32>,
    ) -> PortResult<Vec<Session>>;

    /// Number of non-terminal direct children (for fan-out limits).
    async fn count_active_children(&self, parent: &SessionId) -> PortResult<u32>;

    /// Archive (sets `archived_at`; not a status) with an optimistic check.
    /// Provided in terms of `get` + [`Session::archive`] + `update`; backends
    /// may override for efficiency but must keep the semantics.
    async fn archive(
        &self,
        id: &SessionId,
        expected: Revision,
        now: DateTime<Utc>,
        events: Vec<NewEvent>,
    ) -> PortResult<(Versioned<Session>, Vec<Event>)> {
        let current = self.get(id).await?;
        if current.revision != expected {
            return Err(super::PortError::conflict(
                "session",
                expected,
                current.revision,
            ));
        }
        let mut session = current.value;
        session.archive(now)?;
        self.update(session, expected, events).await
    }

    /// Reverse of [`archive`](Self::archive).
    async fn unarchive(
        &self,
        id: &SessionId,
        expected: Revision,
        now: DateTime<Utc>,
        events: Vec<NewEvent>,
    ) -> PortResult<(Versioned<Session>, Vec<Event>)> {
        let current = self.get(id).await?;
        if current.revision != expected {
            return Err(super::PortError::conflict(
                "session",
                expected,
                current.revision,
            ));
        }
        let mut session = current.value;
        session.unarchive(now)?;
        self.update(session, expected, events).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_domain::clock::test_epoch;
    use craft_domain::entities::NewSession;

    fn session(title: &str, tags: &[&str]) -> Session {
        Session::new_root(
            ProjectId::new(),
            WorkspaceId::new(),
            UserId::new(),
            NewSession {
                title: Some(title.to_owned()),
                description: String::new(),
                execution_mode: ExecutionMode::Foreground,
                config: Default::default(),
                tags: tags.iter().map(|t| (*t).to_owned()).collect(),
            },
            test_epoch(),
        )
        .unwrap()
    }

    #[test]
    fn default_filter_hides_archived_only() {
        let mut s = session("a", &[]);
        let f = SessionFilter::default();
        assert!(f.matches(&s));
        s.archive(test_epoch()).unwrap();
        assert!(!f.matches(&s));
        assert!(
            SessionFilter {
                archived: ArchivedFilter::Include,
                ..Default::default()
            }
            .matches(&s)
        );
        assert!(
            SessionFilter {
                archived: ArchivedFilter::Only,
                ..Default::default()
            }
            .matches(&s)
        );
    }

    #[test]
    fn tags_all_title_case_insensitive_and_parent() {
        let s = session("Fix The Build", &["ci", "rust"]);
        let f = |tags: &[&str], title: Option<&str>| SessionFilter {
            tags: tags.iter().map(|t| (*t).to_owned()).collect(),
            title_contains: title.map(str::to_owned),
            ..Default::default()
        };
        assert!(f(&["ci", "rust"], Some("the BUILD")).matches(&s));
        assert!(!f(&["ci", "docs"], None).matches(&s));
        assert!(!f(&[], Some("deploy")).matches(&s));
        assert!(
            SessionFilter {
                parent: ParentFilter::RootsOnly,
                ..Default::default()
            }
            .matches(&s)
        );
        assert!(
            !SessionFilter {
                parent: ParentFilter::ChildrenOf(SessionId::new()),
                ..Default::default()
            }
            .matches(&s)
        );
    }

    #[test]
    fn time_bounds_are_half_open() {
        let s = session("a", &[]);
        let t = s.created_at;
        let f = |after, before| SessionFilter {
            created_after: after,
            created_before: before,
            ..Default::default()
        };
        assert!(f(Some(t), None).matches(&s), "after is inclusive");
        assert!(!f(None, Some(t)).matches(&s), "before is exclusive");
    }
}
