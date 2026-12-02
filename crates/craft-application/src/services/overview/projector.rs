//! The hub projection: committed events (from the outbox relay) become the
//! per-session [`SessionHubState`] (activity line, usage aggregate, status
//! sequence) and summarised feed entries.
//!
//! * **Idempotent.** The relay is at-least-once. Events at or below the
//!   stored `projected_sequence` of their session are skipped, and the store
//!   applies the state and appends the entries in one atomic step
//!   ([`HubStateStore::project`]): a redelivered batch never double-counts
//!   usage or duplicates entries.
//! * **No model call.** Every line is derived from event payloads.
//! * **Failure isolation.** A transient store failure fails the relay pass
//!   (the batch is retried); a permanent one (constraint, corrupt data) is
//!   logged and the projection of that batch is skipped, so one bad event can
//!   never block event delivery for every session.
//! * **Side effect.** After a `turn.completed` is projected, a session that
//!   still carries its placeholder title gets a suggested one
//!   ([`SessionService::suggest_title`](crate::services::SessionService::suggest_title)).
//!   Failures there are logged only.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use craft_domain::events::{Event, EventPayload};
use craft_domain::ids::{ProjectId, SessionId, UserId};
use craft_domain::state::SessionStatus;

use super::super::context::ServiceContext;
use super::super::error::ServiceResult;
use super::super::relay::{RelaySink, RelaySinkError};
use super::super::session::SessionService;
use super::feed::FeedHub;
use super::text;
use crate::ports::{
    ActivityKind, Attention, FeedData, FeedKind, FeedScope, HubStateStore, NewFeedEntry, PortError,
    SessionActivity, SessionHubState,
};

/// Cached sessions (owner, project, workspace path) before the cache resets.
const META_CACHE: usize = 4096;

#[derive(Debug, Clone, Default)]
struct SessionMeta {
    owner_id: Option<UserId>,
    project_id: Option<ProjectId>,
    workspace_path: Option<String>,
}

/// Projects committed events into the hub state and the feed.
pub struct Projector {
    ctx: Arc<ServiceContext>,
    store: Arc<dyn HubStateStore>,
    feed: Arc<FeedHub>,
    sessions: SessionService,
    meta: Mutex<HashMap<SessionId, SessionMeta>>,
}

impl std::fmt::Debug for Projector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Projector").finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What one event changes.
struct Step {
    entry: Option<(FeedKind, FeedData)>,
    suggest_title: bool,
}

impl Projector {
    /// A projector over `store`, publishing to `feed`.
    #[must_use]
    pub fn new(
        ctx: Arc<ServiceContext>,
        store: Arc<dyn HubStateStore>,
        feed: Arc<FeedHub>,
    ) -> Self {
        Self {
            sessions: SessionService::new(Arc::clone(&ctx)),
            ctx,
            store,
            feed,
            meta: Mutex::new(HashMap::new()),
        }
    }

    /// Project a batch of committed events (commit order).
    pub async fn project(&self, events: &[Event]) -> ServiceResult<()> {
        // Group by session, keeping each session's commit order.
        let mut order: Vec<SessionId> = Vec::new();
        let mut groups: HashMap<SessionId, Vec<&Event>> = HashMap::new();
        for ev in events {
            let sid = ev.session_id();
            groups
                .entry(sid)
                .or_insert_with(|| {
                    order.push(sid);
                    Vec::new()
                })
                .push(ev);
        }
        for sid in order {
            let evs = groups.remove(&sid).unwrap_or_default();
            match self.project_session(sid, &evs).await {
                Ok(()) => {}
                Err(e) if is_transient(&e) => return Err(e.into()),
                Err(e) => {
                    tracing::error!(
                        component = "application",
                        operation = "hub.project",
                        session_id = %sid,
                        error = %e,
                        "hub projection skipped for this batch"
                    );
                }
            }
        }
        Ok(())
    }

    async fn project_session(&self, sid: SessionId, evs: &[&Event]) -> Result<(), PortError> {
        let mut state = self.store.session_state(&sid).await?.unwrap_or_default();
        let fresh: Vec<&Event> = evs
            .iter()
            .copied()
            .filter(|e| state.projected_sequence.is_none_or(|p| e.sequence > p))
            .collect();
        let Some(last) = fresh.last().map(|e| e.sequence) else {
            return Ok(());
        };
        let meta = self.meta_for(sid, &fresh).await;
        let mut entries = Vec::new();
        let mut suggest = false;
        for ev in &fresh {
            let step = self.apply(&mut state, ev).await;
            suggest |= step.suggest_title;
            if let Some((kind, data)) = step.entry {
                entries.push(NewFeedEntry {
                    session_id: Some(sid),
                    event_sequence: Some(ev.sequence),
                    kind,
                    scope: FeedScope {
                        owner_id: meta.owner_id,
                        project_id: meta.project_id,
                        workspace_path: meta.workspace_path.clone(),
                        principal_id: None,
                    },
                    data,
                    occurred_at: ev.envelope.timestamp,
                });
            }
            if matches!(ev.envelope.payload, EventPayload::SessionDeleted(_)) {
                lock(&self.meta).remove(&sid);
            }
        }
        state.projected_sequence = Some(last);
        let committed = self.store.project(&sid, last, state, entries).await?;
        self.feed.publish(&committed);
        if suggest && !committed.is_empty() {
            if let Err(e) = self.sessions.suggest_title(&sid).await {
                tracing::warn!(
                    component = "application",
                    operation = "session.suggest_title",
                    session_id = %sid,
                    error = %e,
                    "could not apply a suggested title"
                );
            }
        }
        Ok(())
    }

    async fn meta_for(&self, sid: SessionId, evs: &[&Event]) -> SessionMeta {
        if let Some(m) = lock(&self.meta).get(&sid) {
            return m.clone();
        }
        let mut meta = SessionMeta::default();
        let workspace = evs.iter().find_map(|e| match &e.envelope.payload {
            EventPayload::SessionCreated(p) => {
                meta.owner_id = Some(p.owner_id);
                meta.project_id = Some(p.project_id);
                Some(p.workspace_id)
            }
            _ => None,
        });
        let workspace = match workspace {
            Some(w) => Some(w),
            None => match self.ctx.ports.sessions.get(&sid).await {
                Ok(s) => {
                    meta.owner_id = Some(s.value.owner_id);
                    meta.project_id = Some(s.value.project_id);
                    Some(s.value.workspace_id)
                }
                // Deleted: only operators will see its entries.
                Err(_) => None,
            },
        };
        if let Some(w) = workspace
            && let Ok(ws) = self.ctx.ports.workspaces.get(&w).await
        {
            meta.workspace_path = Some(ws.working_directory.clone());
        }
        let mut cache = lock(&self.meta);
        if cache.len() >= META_CACHE {
            cache.clear();
        }
        cache.insert(sid, meta.clone());
        meta
    }

    fn set_activity(state: &mut SessionHubState, ev: &Event, kind: ActivityKind, line: &str) {
        state.activity = Some(SessionActivity {
            kind,
            text: text::activity(line),
            at: ev.envelope.timestamp,
        });
    }

    #[allow(clippy::too_many_lines)]
    async fn apply(&self, state: &mut SessionHubState, ev: &Event) -> Step {
        let mut step = Step {
            entry: None,
            suggest_title: false,
        };
        let turn_id = ev.envelope.turn_id;
        match &ev.envelope.payload {
            EventPayload::SessionCreated(p) => {
                step.entry = Some((
                    FeedKind::SessionCreated,
                    FeedData {
                        status: Some(SessionStatus::Created),
                        title: Some(p.title.clone()),
                        ..FeedData::default()
                    },
                ));
            }
            EventPayload::SessionStatusChanged(p) => {
                state.status_sequence = Some(ev.sequence);
                if p.to == SessionStatus::WaitingForInput {
                    Self::set_activity(
                        state,
                        ev,
                        ActivityKind::WaitingForInput,
                        "waiting for input",
                    );
                }
                step.entry = Some((
                    FeedKind::SessionStatus,
                    FeedData {
                        status: Some(p.to),
                        from_status: Some(p.from),
                        attention: Some(Attention::derive(p.to, Some(ev.sequence), None)),
                        activity: state.activity.clone(),
                        ..FeedData::default()
                    },
                ));
            }
            EventPayload::SessionUpdated(p) if p.changed_fields.iter().any(|f| f == "title") => {
                let title = self
                    .ctx
                    .ports
                    .sessions
                    .get(&ev.session_id())
                    .await
                    .ok()
                    .map(|s| s.value.title);
                step.entry = Some((
                    FeedKind::SessionUpdated,
                    FeedData {
                        title,
                        ..FeedData::default()
                    },
                ));
            }
            EventPayload::SessionArchived(_) => {
                step.entry = Some((FeedKind::SessionArchived, FeedData::default()));
            }
            EventPayload::TurnStarted(_) => {
                Self::set_activity(state, ev, ActivityKind::Responding, "responding");
                step.entry = Some((
                    FeedKind::TurnStarted,
                    FeedData {
                        turn_id,
                        activity: state.activity.clone(),
                        ..FeedData::default()
                    },
                ));
            }
            EventPayload::TurnCompleted(p) => {
                let u = &mut state.usage;
                u.input_tokens = u.input_tokens.saturating_add(p.token_usage.input_tokens);
                u.output_tokens = u.output_tokens.saturating_add(p.token_usage.output_tokens);
                u.cached_input_tokens = u
                    .cached_input_tokens
                    .saturating_add(p.token_usage.cached_input_tokens);
                u.reasoning_tokens = u
                    .reasoning_tokens
                    .saturating_add(p.token_usage.reasoning_tokens);
                u.cost_micros = u.cost_micros.saturating_add(p.cost_micro_usd);
                u.turns = u.turns.saturating_add(1);
                Self::set_activity(state, ev, ActivityKind::Done, "done");
                step.suggest_title = true;
                step.entry = Some(Self::turn_ended(state, turn_id, "completed"));
            }
            EventPayload::TurnFailed(p) => {
                let line = format!("failed: {}", p.error.message);
                Self::set_activity(state, ev, ActivityKind::Failed, &line);
                step.entry = Some(Self::turn_ended(state, turn_id, "failed"));
            }
            EventPayload::TurnInterrupted(_) => {
                Self::set_activity(state, ev, ActivityKind::Interrupted, "interrupted");
                step.entry = Some(Self::turn_ended(state, turn_id, "interrupted"));
            }
            EventPayload::TurnCancelled(_) => {
                Self::set_activity(state, ev, ActivityKind::Cancelled, "cancelled");
                step.entry = Some(Self::turn_ended(state, turn_id, "cancelled"));
            }
            EventPayload::ToolExecutionStarted(p) => {
                let line = if p.input_summary.trim().is_empty() {
                    format!("running {}", p.tool_id)
                } else {
                    format!("running {}: {}", p.tool_id, p.input_summary)
                };
                Self::set_activity(state, ev, ActivityKind::Tool, &line);
                step.entry = Some(Self::activity_entry(state, turn_id));
            }
            EventPayload::ToolExecutionCompleted(_) | EventPayload::ToolExecutionFailed(_) => {
                Self::set_activity(state, ev, ActivityKind::Responding, "responding");
                step.entry = Some(Self::activity_entry(state, turn_id));
            }
            EventPayload::RuntimeRecovering(_) => {
                Self::set_activity(state, ev, ActivityKind::Recovering, "recovering runtime");
                step.entry = Some(Self::activity_entry(state, turn_id));
            }
            EventPayload::PermissionRequested(p) => {
                let line = format!("waiting for approval: {}", p.action_description);
                Self::set_activity(state, ev, ActivityKind::WaitingForApproval, &line);
                step.entry = Some((
                    FeedKind::PermissionRequested,
                    FeedData {
                        approval_id: Some(p.approval_id),
                        turn_id,
                        attention: Some(Attention::NeedsApproval),
                        activity: state.activity.clone(),
                        ..FeedData::default()
                    },
                ));
            }
            EventPayload::PermissionApproved(p) => {
                Self::set_activity(state, ev, ActivityKind::Responding, "responding");
                step.entry = Some(Self::decided(state, p.approval_id, turn_id, "approved"));
            }
            EventPayload::PermissionRejected(p) => {
                Self::set_activity(state, ev, ActivityKind::Responding, "approval rejected");
                step.entry = Some(Self::decided(state, p.approval_id, turn_id, "rejected"));
            }
            EventPayload::PermissionExpired(p) => {
                Self::set_activity(state, ev, ActivityKind::Responding, "approval expired");
                step.entry = Some(Self::decided(state, p.approval_id, turn_id, "expired"));
            }
            EventPayload::AgentSpawned(p) => {
                step.entry = Some((
                    FeedKind::AgentSpawned,
                    FeedData {
                        child_session_id: p.child_session_id,
                        turn_id,
                        ..FeedData::default()
                    },
                ));
            }
            EventPayload::AgentCompleted(p) => {
                step.entry = Some((
                    FeedKind::AgentCompleted,
                    FeedData {
                        child_session_id: Some(p.child_session_id),
                        outcome: Some("completed".to_owned()),
                        turn_id,
                        ..FeedData::default()
                    },
                ));
            }
            EventPayload::AgentFailed(p) => {
                step.entry = Some((
                    FeedKind::AgentCompleted,
                    FeedData {
                        child_session_id: Some(p.child_session_id),
                        outcome: Some("failed".to_owned()),
                        turn_id,
                        ..FeedData::default()
                    },
                ));
            }
            _ => {}
        }
        step
    }

    fn turn_ended(
        state: &SessionHubState,
        turn_id: Option<craft_domain::ids::TurnId>,
        outcome: &str,
    ) -> (FeedKind, FeedData) {
        (
            FeedKind::TurnEnded,
            FeedData {
                turn_id,
                outcome: Some(outcome.to_owned()),
                activity: state.activity.clone(),
                usage: Some(state.usage),
                ..FeedData::default()
            },
        )
    }

    fn activity_entry(
        state: &SessionHubState,
        turn_id: Option<craft_domain::ids::TurnId>,
    ) -> (FeedKind, FeedData) {
        (
            FeedKind::Activity,
            FeedData {
                turn_id,
                activity: state.activity.clone(),
                ..FeedData::default()
            },
        )
    }

    fn decided(
        state: &SessionHubState,
        approval_id: craft_domain::ids::ApprovalId,
        turn_id: Option<craft_domain::ids::TurnId>,
        outcome: &str,
    ) -> (FeedKind, FeedData) {
        (
            FeedKind::PermissionDecided,
            FeedData {
                approval_id: Some(approval_id),
                turn_id,
                outcome: Some(outcome.to_owned()),
                activity: state.activity.clone(),
                ..FeedData::default()
            },
        )
    }
}

fn is_transient(e: &PortError) -> bool {
    matches!(e, PortError::Unavailable(_) | PortError::Other(_))
}

/// The relay sink of a daemon with a hub store: the live session hub first
/// (it never fails), then the projection. A failed projection fails the
/// pass, so the relay retries the batch; the session hub de-duplicates the
/// redelivery by sequence and the projection by `projected_sequence`.
pub struct FanoutSink {
    /// The session subscription hub.
    pub primary: Arc<dyn RelaySink>,
    /// The hub projection.
    pub projector: Arc<Projector>,
}

impl std::fmt::Debug for FanoutSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FanoutSink").finish_non_exhaustive()
    }
}

#[async_trait]
impl RelaySink for FanoutSink {
    async fn deliver(&self, events: &[Event]) -> Result<(), RelaySinkError> {
        self.primary.deliver(events).await?;
        self.projector
            .project(events)
            .await
            .map_err(|e| RelaySinkError(format!("hub projection: {e}")))
    }
}
