//! [`OverviewService`]: the daemon capabilities behind multi-session views
//! such as the TUI agent hub (`docs/tui/agent-hub-research.md` §10.12).
//!
//! * a **daemon-wide durable feed** of hub-relevant facts, with the same
//!   replay → high-watermark → live handoff as `session.subscribe`
//!   ([`feed`], ADR 0018);
//! * per-principal **attention** and **seen markers** (`session.mark_seen`);
//! * per-principal **hub preferences** (pins, manual order, grouping);
//! * per-session **activity line** and **usage aggregate**, kept by the
//!   [`Projector`] from committed events (no model call);
//! * **cross-session pending approvals** (`permission.list` without a
//!   session).
//!
//! Everything here is a projection or per-principal state: the session event
//! logs stay the source of truth. The service is optional: without a
//! [`HubStateStore`] every method answers `unsupported` and
//! [`annotate`](OverviewService::annotate) returns nothing, so old embeddings
//! keep working unchanged.

pub mod feed;
pub mod prefs;
pub mod projector;
pub mod text;

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use craft_domain::authz::Operation;
use craft_domain::entities::{ApprovalRequest, Session};
use craft_domain::ids::{ApprovalId, SessionId};
use craft_domain::sequence::Sequence;
use craft_domain::state::ApprovalStatus;

use super::context::ServiceContext;
use super::error::{ServiceError, ServiceResult};
use super::principal::Principal;
use crate::ports::{
    Attention, FeedData, FeedKind, FeedScope, HubStateStore, NewFeedEntry, SessionActivity,
    SessionUsage,
};

pub use feed::{
    FeedFilter, FeedFrame, FeedHub, FeedPage, FeedSubscription, path_has_prefix, visible_to,
};
pub use prefs::{GroupMode, HubPreferences, PreferencesView};
pub use projector::{FanoutSink, Projector};
pub use text::{MAX_ACTIVITY_CHARS, MAX_TITLE_CHARS, suggested_title};

/// The hub view of one session for one principal.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionOverview {
    /// Attention for the principal.
    pub attention: Attention,
    /// The principal's seen marker.
    pub seen_sequence: Option<Sequence>,
    /// Daemon-kept activity line.
    pub activity: Option<SessionActivity>,
    /// Usage aggregate of completed turns (`None` before the first
    /// projection of the session).
    pub usage: Option<SessionUsage>,
}

/// Result of [`OverviewService::mark_seen`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeenResult {
    /// The stored marker (monotonic).
    pub seen_sequence: Sequence,
    /// Attention after the call.
    pub attention: Attention,
}

/// One page of cross-session approvals.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalPage {
    /// Visible approvals, `(created_at, id)` ascending.
    pub items: Vec<ApprovalRequest>,
    /// Keyset of the next page.
    pub next: Option<(DateTime<Utc>, ApprovalId)>,
}

/// See the [module documentation](self).
#[derive(Clone)]
pub struct OverviewService {
    ctx: Arc<ServiceContext>,
    store: Option<Arc<dyn HubStateStore>>,
    feed: Arc<FeedHub>,
}

impl std::fmt::Debug for OverviewService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OverviewService")
            .field("enabled", &self.store.is_some())
            .finish_non_exhaustive()
    }
}

impl OverviewService {
    /// A service without a store: every hub method answers `unsupported`.
    #[must_use]
    pub fn disabled(ctx: Arc<ServiceContext>) -> Self {
        Self {
            ctx,
            store: None,
            feed: Arc::new(FeedHub::default()),
        }
    }

    /// A service over `store`.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>, store: Arc<dyn HubStateStore>) -> Self {
        Self {
            ctx,
            store: Some(store),
            feed: Arc::new(FeedHub::default()),
        }
    }

    /// Whether a store is configured.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.store.is_some()
    }

    /// The live feed hub.
    #[must_use]
    pub fn feed_hub(&self) -> &Arc<FeedHub> {
        &self.feed
    }

    /// The projector feeding this service, when a store is configured.
    #[must_use]
    pub fn projector(&self) -> Option<Arc<Projector>> {
        self.store.as_ref().map(|s| {
            Arc::new(Projector::new(
                Arc::clone(&self.ctx),
                Arc::clone(s),
                Arc::clone(&self.feed),
            ))
        })
    }

    fn store(&self) -> ServiceResult<&Arc<dyn HubStateStore>> {
        self.store.as_ref().ok_or_else(|| {
            ServiceError::unsupported("the agent hub store is not configured on this daemon")
        })
    }

    /// Attention, seen marker, activity and usage of `sessions` for
    /// `principal`. The caller already authorized the sessions. Returns an
    /// empty map when no store is configured.
    pub async fn annotate(
        &self,
        principal: &Principal,
        sessions: &[Session],
    ) -> ServiceResult<HashMap<SessionId, SessionOverview>> {
        let Some(store) = &self.store else {
            return Ok(HashMap::new());
        };
        if sessions.is_empty() {
            return Ok(HashMap::new());
        }
        let ids: Vec<SessionId> = sessions.iter().map(|s| s.id).collect();
        let states: HashMap<_, _> = store.session_states(&ids).await?.into_iter().collect();
        let seen: HashMap<_, _> = store
            .seen_markers(&principal.user_id, &ids)
            .await?
            .into_iter()
            .map(|m| (m.session_id, m.sequence))
            .collect();
        Ok(sessions
            .iter()
            .map(|s| {
                let st = states.get(&s.id);
                let marker = seen.get(&s.id).copied();
                (
                    s.id,
                    SessionOverview {
                        attention: Attention::derive(
                            s.status,
                            st.and_then(|x| x.status_sequence),
                            marker,
                        ),
                        seen_sequence: marker,
                        activity: st.and_then(|x| x.activity.clone()),
                        usage: st.map(|x| x.usage),
                    },
                )
            })
            .collect())
    }

    /// Record that `principal` has seen `session` up to `sequence` (default:
    /// the session head). Monotonic; requires observe access. Appends a
    /// principal-scoped `attention` feed entry.
    pub async fn mark_seen(
        &self,
        principal: &Principal,
        session_id: &SessionId,
        sequence: Option<Sequence>,
    ) -> ServiceResult<SeenResult> {
        let store = self.store()?;
        let (session, _) = self
            .ctx
            .authorize_session(principal, session_id, Operation::Get)
            .await?;
        let head = session.value.last_event_sequence;
        let target = match (sequence, head) {
            (Some(s), Some(h)) if s > h => {
                return Err(ServiceError::validation(
                    "sequence",
                    format!("is ahead of the session head {h}"),
                ));
            }
            (Some(_), None) => {
                return Err(ServiceError::validation(
                    "sequence",
                    "the session has no events",
                ));
            }
            (Some(s), Some(_)) => s,
            (None, Some(h)) => h,
            (None, None) => {
                return Err(ServiceError::validation(
                    "session_id",
                    "the session has no events to mark seen",
                ));
            }
        };
        let now = self.ctx.now();
        let marker = store
            .mark_seen(&principal.user_id, session_id, target, now)
            .await?;
        let state = store.session_state(session_id).await?;
        let attention = Attention::derive(
            session.value.status,
            state.as_ref().and_then(|s| s.status_sequence),
            Some(marker.sequence),
        );
        let entry = NewFeedEntry {
            session_id: Some(*session_id),
            event_sequence: None,
            kind: FeedKind::Attention,
            scope: FeedScope {
                owner_id: Some(session.value.owner_id),
                project_id: Some(session.value.project_id),
                workspace_path: self.workspace_path(&session.value).await,
                principal_id: Some(principal.user_id),
            },
            data: FeedData {
                attention: Some(attention),
                seen_sequence: Some(marker.sequence),
                status: Some(session.value.status),
                ..FeedData::default()
            },
            occurred_at: now,
        };
        // The marker is authoritative; the entry is a change notification.
        // A failure to append it is logged, the call still succeeds.
        match store.append_feed(vec![entry]).await {
            Ok(committed) => self.feed.publish(&committed),
            Err(e) => tracing::warn!(
                component = "application",
                operation = "session.mark_seen",
                error = %e,
                "attention feed entry not written"
            ),
        }
        Ok(SeenResult {
            seen_sequence: marker.sequence,
            attention,
        })
    }

    async fn workspace_path(&self, session: &Session) -> Option<String> {
        self.ctx
            .ports
            .workspaces
            .get(&session.workspace_id)
            .await
            .ok()
            .map(|w| w.working_directory.clone())
    }

    /// The principal's hub preferences (defaults with revision 0 when never
    /// set).
    pub async fn preferences(&self, principal: &Principal) -> ServiceResult<PreferencesView> {
        let store = self.store()?;
        match store.preferences(&principal.user_id).await? {
            None => Ok(PreferencesView {
                preferences: HubPreferences::default(),
                revision: 0,
            }),
            Some(p) => Ok(PreferencesView {
                preferences: serde_json::from_str(&p.doc).map_err(|_| {
                    ServiceError::internal("stored hub preferences cannot be decoded")
                })?,
                revision: p.revision,
            }),
        }
    }

    /// Replace the principal's hub preferences. With `expected_revision`
    /// the write is a compare-and-set (`session_conflict` when stale; `0`
    /// means "never set"). Appends a principal-scoped `preferences` entry.
    pub async fn set_preferences(
        &self,
        principal: &Principal,
        preferences: HubPreferences,
        expected_revision: Option<u64>,
    ) -> ServiceResult<PreferencesView> {
        let store = self.store()?;
        preferences.validate()?;
        let doc = serde_json::to_string(&preferences)
            .map_err(|_| ServiceError::internal("hub preferences cannot be encoded"))?;
        let now = self.ctx.now();
        let stored = store
            .put_preferences(&principal.user_id, doc, expected_revision, now)
            .await?;
        let entry = NewFeedEntry {
            session_id: None,
            event_sequence: None,
            kind: FeedKind::Preferences,
            scope: FeedScope {
                principal_id: Some(principal.user_id),
                ..FeedScope::default()
            },
            data: FeedData {
                revision: Some(stored.revision),
                ..FeedData::default()
            },
            occurred_at: now,
        };
        match store.append_feed(vec![entry]).await {
            Ok(committed) => self.feed.publish(&committed),
            Err(e) => tracing::warn!(
                component = "application",
                operation = "hub.preferences.set",
                error = %e,
                "preferences feed entry not written"
            ),
        }
        Ok(PreferencesView {
            preferences,
            revision: stored.revision,
        })
    }

    /// Subscribe to the feed after `after` (`None`: the whole retained
    /// feed). Visibility is enforced per entry.
    pub async fn subscribe(
        &self,
        principal: &Principal,
        after: Option<u64>,
        filter: FeedFilter,
    ) -> ServiceResult<FeedSubscription> {
        let store = Arc::clone(self.store()?);
        let filter = filter.normalised()?;
        self.feed
            .subscribe(store, principal.clone(), after, filter)
            .await
    }

    /// The current feed head (`0` when empty).
    pub async fn feed_head(&self) -> ServiceResult<u64> {
        Ok(self.store()?.feed_bounds().await?.head.unwrap_or(0))
    }

    /// One page of the feed after `after` (pull model).
    pub async fn replay(
        &self,
        principal: &Principal,
        after: Option<u64>,
        limit: u32,
        filter: FeedFilter,
    ) -> ServiceResult<FeedPage> {
        let store = self.store()?;
        let filter = filter.normalised()?;
        feed::replay_page(store.as_ref(), principal, after, limit, &filter).await
    }

    /// Retention: drop feed entries up to `through` (operator only). Cursors
    /// below the new floor become `cursor_expired`.
    pub async fn prune_feed(&self, principal: &Principal, through: u64) -> ServiceResult<u64> {
        principal.require_operator("feed.prune")?;
        Ok(self.store()?.prune_feed(through).await?)
    }

    /// Approvals of every session `principal` can observe, `(created_at,
    /// id)` ascending, at most `limit`, after the keyset `after`. Scans a
    /// bounded number of store pages so mostly invisible ranges still return
    /// (possibly short pages with a continuation).
    pub async fn list_approvals(
        &self,
        principal: &Principal,
        statuses: &[ApprovalStatus],
        after: Option<(DateTime<Utc>, ApprovalId)>,
        limit: u32,
    ) -> ServiceResult<ApprovalPage> {
        let store = self.store()?;
        let limit = limit.clamp(1, 500);
        let mut cursor = after;
        let mut items = Vec::new();
        let mut visible: HashMap<SessionId, bool> = HashMap::new();
        for _ in 0..16 {
            let page = store.list_approvals(statuses, cursor, limit).await?;
            let full = page.len() >= limit as usize;
            for a in page {
                cursor = Some((a.created_at, a.id));
                let can = match visible.get(&a.session_id) {
                    Some(v) => *v,
                    None => {
                        let v = self
                            .ctx
                            .authorize_session(principal, &a.session_id, Operation::Get)
                            .await
                            .is_ok();
                        visible.insert(a.session_id, v);
                        v
                    }
                };
                if can {
                    items.push(a);
                    if items.len() >= limit as usize {
                        return Ok(ApprovalPage {
                            next: cursor,
                            items,
                        });
                    }
                }
            }
            if !full {
                return Ok(ApprovalPage { items, next: None });
            }
            if !items.is_empty() {
                break;
            }
        }
        Ok(ApprovalPage {
            items,
            next: cursor,
        })
    }
}
