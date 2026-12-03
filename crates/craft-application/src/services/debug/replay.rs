//! [`ReplayService`]: the control-plane side of replay (PRD 04 §11).
//!
//! # Where a replay lives
//!
//! Every replay gets its own **replay session**, created with the manifest. It
//! is a root session in the source's project and workspace, tagged `replay`
//! and carrying `metadata.replay`. Its event log holds the replay's `replay.*`
//! events and, for executing modes, the replay **execution** (kind `replay`,
//! or `branch` for branch replays) with its turn, items, provider attempts
//! and tool invocations. The source session is **never written** by a replay:
//! its event count, revision, transcript and records are identical before and
//! after (the original history is not overwritten, and not even appended to).
//!
//! # Lifecycle
//!
//! * `create` resolves the source (execution, checkpoint or sequence),
//!   captures input references and the honest list of missing dependencies,
//!   and stores the manifest (`Created`).
//! * `start` requires an explicit acknowledgement when the replay
//!   [may cause external side effects](ReplayManifest::may_cause_external_side_effects).
//!   Inspection and comparison complete synchronously. Executing modes are
//!   refused unless the composition installed a replay-capable runtime
//!   ([`ReplayRuntime`]); otherwise the replay execution, its turn (the
//!   original user input) and its events are committed in one unit of work
//!   and the turn is handed to the **normal scheduler**: it runs on a worker
//!   like any turn (fenced, observable, cancellable), and the worker's
//!   replay-aware runner substitutes recorded providers and tools.
//! * `reconcile` (lazy on every read, and periodically from the daemon)
//!   finishes a running replay once its turn is terminal: it compares the
//!   replay execution with the source, appends one `replay.diverged` per
//!   divergence (the first one is the first divergence point) and
//!   `replay.completed` (a diverged replay still completes). A cancelled
//!   replay ends `Failed` with code `replay.cancelled`.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use craft_domain::authz::Operation;
use craft_domain::entities::{
    ComparisonSettings, Divergence, ErrorInfo, Execution, ExecutionKind, Item, ItemPayload,
    NewReplay, NewSession, ReplayConfiguration, ReplayManifest, ReplayMode, Session, Turn,
    UserMessage,
};
use craft_domain::events::payloads::{
    ExecutionCreatedPayload, ItemCreatedPayload, ReplayCompletedPayload, ReplayCreatedPayload,
    ReplayDivergedPayload, ReplayFailedPayload, ReplayStartedPayload, SessionCreatedPayload,
    TurnCreatedPayload,
};
use craft_domain::events::{EventPayload, NewEvent};
use craft_domain::ids::{CheckpointId, ExecutionId, ReplayId, SessionId, ToolExecutionId};
use craft_domain::sequence::{Ordinal, Sequence};
use craft_domain::state::{ReplayStatus, SessionStatus, TurnStatus};

use super::compare::{Comparison, compare_records};
use super::inputs::capture;
use super::records::{ExecutionRecord, load_execution};
use super::timeline::{TimelineEntry, TimelineQuery, timeline};
use crate::ports::{
    AppendOptions, NoReplayRuntime, PortResult, Precondition, ReplayPlan, ReplayRecords,
    ReplayRuntime, TranscriptAnchor, TranscriptFilter, WriteBatch,
};
use crate::services::context::{CommandCtx, ServiceContext};
use crate::services::error::{ServiceError, ServiceResult};
use crate::services::principal::Principal;
use crate::services::transitions::move_session;

/// Tag carried by every replay session.
pub const REPLAY_SESSION_TAG: &str = "replay";
/// Most `replay.diverged` events appended per replay (the count is exact).
pub const MAX_DIVERGENCE_EVENTS: usize = 100;
/// Error code of a cancelled replay.
pub const REPLAY_CANCELLED: &str = "replay.cancelled";
/// Seconds a claimed replay may run without its execution before a reconcile
/// declares the start failed (`replay.execution_missing`).
pub const START_GRACE_SECS: i64 = 60;

/// Parameters of [`ReplayService::create`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateReplay {
    /// Session of the source history.
    pub session_id: SessionId,
    /// Mode.
    pub mode: ReplayMode,
    /// Source execution.
    pub source_execution_id: Option<ExecutionId>,
    /// Source checkpoint.
    pub source_checkpoint_id: Option<CheckpointId>,
    /// Last source sequence included (default: the head).
    pub source_event_sequence: Option<Sequence>,
    /// Overrides and policies.
    pub configuration: ReplayConfiguration,
    /// Free-text label.
    pub label: Option<String>,
}

/// Result of [`ReplayService::compare`].
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayComparisonReport {
    /// The replay.
    pub replay_id: ReplayId,
    /// Settings applied.
    pub settings: ComparisonSettings,
    /// The comparison; `None` when the replay has no execution to compare
    /// yet (or never will: inspection).
    pub comparison: Option<Comparison>,
    /// Baseline execution.
    pub baseline_execution_id: ExecutionId,
    /// Generation time.
    pub generated_at: DateTime<Utc>,
}

/// Which side(s) of the replay timeline to return.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimelineSide {
    /// Both, aligned.
    #[default]
    Both,
    /// Only the original.
    Original,
    /// Only the replay.
    Replayed,
}

/// One aligned row of the replay timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayTimelineRow {
    /// Row position.
    pub index: u32,
    /// Original entry.
    pub original: Option<TimelineEntry>,
    /// Replayed entry.
    pub replayed: Option<TimelineEntry>,
    /// Divergence at this row.
    pub divergence: Option<Divergence>,
    /// Replayed minus original duration.
    pub timing_delta_ms: Option<i64>,
}

/// A page of the replay timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayTimelinePage {
    /// Rows.
    pub rows: Vec<ReplayTimelineRow>,
    /// Total divergences of the replay.
    pub total_divergences: u32,
    /// Next page cursor (row offset).
    pub next_cursor: Option<String>,
}

/// Replay use cases.
#[derive(Clone)]
pub struct ReplayService {
    ctx: Arc<ServiceContext>,
    runtime: Arc<dyn ReplayRuntime>,
    runtime_version: String,
}

impl std::fmt::Debug for ReplayService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReplayService")
            .field("runtime", &self.runtime)
            .finish_non_exhaustive()
    }
}

fn replay_cmd(ctx: &ServiceContext, operation: &'static str) -> CommandCtx {
    ctx.command(&Principal::system(), operation)
}

impl ReplayService {
    /// A service that can inspect and compare but not execute replays.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Self {
        Self {
            ctx,
            runtime: Arc::new(NoReplayRuntime),
            runtime_version: env!("CARGO_PKG_VERSION").to_owned(),
        }
    }

    /// Install the execution plane's replay capability.
    #[must_use]
    pub fn with_runtime(mut self, runtime: Arc<dyn ReplayRuntime>) -> Self {
        self.runtime = runtime;
        self
    }

    /// The runtime version stamped on manifests and replay executions.
    #[must_use]
    pub fn with_runtime_version(mut self, version: impl Into<String>) -> Self {
        self.runtime_version = version.into();
        self
    }

    /// Whether `mode` can be started by this composition.
    #[must_use]
    pub fn can_execute(&self, mode: ReplayMode) -> bool {
        matches!(mode, ReplayMode::Inspection | ReplayMode::Comparative)
            || self.runtime.supports(mode)
    }

    // ---- create ------------------------------------------------------------

    /// Create a manifest (and the replay session). Nothing executes.
    pub async fn create(
        &self,
        principal: &Principal,
        req: CreateReplay,
    ) -> ServiceResult<ReplayManifest> {
        let ctx = &self.ctx;
        let cmd = ctx.command(principal, "replay.create");
        ctx.traced(&cmd, Some(req.session_id), async {
            let (src, _) = ctx
                .authorize_session(principal, &req.session_id, Operation::SubmitInput)
                .await?;
            let src = src.value;
            let (execution_id, checkpoint_id) = self.resolve_source(&req).await?;
            if let Some(other) = req.configuration.compare_with_execution_id {
                let o = ctx.ports.executions.get(&other).await?.value;
                ctx.authorize_session(principal, &o.session_id, Operation::Get)
                    .await?;
            } else if req.mode == ReplayMode::Comparative {
                return Err(ServiceError::validation(
                    "configuration.compare_with_execution_id",
                    "comparative replay needs an execution to compare with",
                ));
            }
            let head = ctx.ports.events.last_sequence(&req.session_id).await?;
            let sequence = match (req.source_event_sequence, head) {
                (Some(s), Some(h)) if s > h => {
                    return Err(ServiceError::validation(
                        "source.event_sequence",
                        "is beyond the session's event head",
                    ));
                }
                (Some(s), _) => s,
                (None, Some(h)) => h,
                (None, None) => Sequence::new(1).map_err(ServiceError::internal)?,
            };
            let record = load_execution(ctx, &execution_id).await?;
            let mut checkpoint_id = checkpoint_id;
            if req.mode == ReplayMode::Branch && checkpoint_id.is_none() {
                // Branch from a turn: pin the starting point with an
                // explicit control-plane checkpoint of the source.
                let c = super::checkpoint::create_explicit(
                    ctx,
                    &cmd,
                    &req.session_id,
                    Some(execution_id),
                    &self.runtime_version,
                )
                .await;
                // A branch never writes the source: if the checkpoint cannot
                // be taken, refuse rather than continue without one.
                checkpoint_id = Some(c?.id);
            }
            let mut manifest = ReplayManifest::new(
                NewReplay {
                    source_session_id: req.session_id,
                    source_execution_id: execution_id,
                    source_checkpoint_id: checkpoint_id,
                    source_event_sequence: sequence,
                    mode: req.mode,
                    configuration: req.configuration.clone(),
                    runtime_version: self.runtime_version.clone(),
                    requested_by: Some(principal.user_id),
                },
                ctx.now(),
            )?;
            let captured = capture(&record, req.mode, &self.runtime_version);
            manifest.inputs = captured.inputs;
            manifest.artifact_references = captured.artifacts;
            manifest.missing_dependencies = captured.missing;
            manifest.label = req.label.clone();
            let replay_session = self.create_replay_session(&cmd, &src, &manifest).await?;
            manifest.replay_session_id = Some(replay_session);
            ctx.ports.replays.create(manifest.clone()).await?;
            Ok(manifest)
        })
        .await
    }

    async fn resolve_source(
        &self,
        req: &CreateReplay,
    ) -> ServiceResult<(ExecutionId, Option<CheckpointId>)> {
        let ctx = &self.ctx;
        let checkpoint = match req.source_checkpoint_id {
            Some(c) => {
                let cp = ctx.ports.checkpoints.get(&c).await?;
                if cp.session_id != req.session_id {
                    return Err(ServiceError::validation(
                        "source.checkpoint_id",
                        "the checkpoint belongs to another session",
                    ));
                }
                Some(cp)
            }
            None => None,
        };
        let execution = match (req.source_execution_id, &checkpoint) {
            (Some(e), _) => e,
            (None, Some(cp)) => {
                let from_payload = cp.payload().ok().and_then(|p| p.execution_id);
                match from_payload {
                    Some(e) => e,
                    None => self
                        .execution_of_turn(&req.session_id, cp.turn_id)
                        .await?
                        .ok_or_else(|| {
                            ServiceError::validation(
                                "source.checkpoint_id",
                                "the checkpoint names no execution",
                            )
                        })?,
                }
            }
            (None, None) => {
                return Err(ServiceError::validation(
                    "source",
                    "needs execution_id or checkpoint_id",
                ));
            }
        };
        let ex = ctx.ports.executions.get(&execution).await?.value;
        if ex.session_id != req.session_id {
            return Err(ServiceError::validation(
                "source.execution_id",
                "the execution belongs to another session",
            ));
        }
        Ok((execution, checkpoint.map(|c| c.id)))
    }

    async fn execution_of_turn(
        &self,
        session: &SessionId,
        turn: Option<craft_domain::ids::TurnId>,
    ) -> ServiceResult<Option<ExecutionId>> {
        let Some(turn) = turn else { return Ok(None) };
        let mut page = crate::ports::PageRequest::first(crate::ports::MAX_PAGE_LIMIT);
        loop {
            let p = self
                .ctx
                .ports
                .executions
                .list_by_session(session, &page)
                .await?;
            if let Some(e) = p
                .items
                .iter()
                .find(|e| e.value.trigger_turn_id == Some(turn))
            {
                return Ok(Some(e.value.id));
            }
            match p.next_cursor {
                Some(c) => page = crate::ports::PageRequest::after(c, crate::ports::MAX_PAGE_LIMIT),
                None => return Ok(None),
            }
        }
    }

    async fn create_replay_session(
        &self,
        cmd: &CommandCtx,
        src: &Session,
        manifest: &ReplayManifest,
    ) -> ServiceResult<SessionId> {
        let ctx = &self.ctx;
        let owner = manifest.requested_by.unwrap_or(src.owner_id);
        let mode = serde_json::to_value(manifest.mode)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        let title: String = format!("Replay ({mode}): {}", src.title)
            .chars()
            .take(120)
            .collect();
        // Provider overrides apply through the replay session's own
        // configuration (a session override wins over agent defaults).
        let mut config = src.config.clone();
        let c = &manifest.configuration;
        if let Some(m) = &c.model_override {
            config.model = Some(m.clone());
        }
        if let Some(p) = &c.provider_override {
            config.provider = Some(p.clone());
        }
        if let Some(t) = c
            .parameter_overrides
            .get("temperature")
            .and_then(serde_json::Value::as_f64)
        {
            #[allow(clippy::cast_possible_truncation)]
            {
                config.temperature = Some(t as f32);
            }
        }
        let mut s = Session::new_root(
            src.project_id,
            src.workspace_id,
            owner,
            NewSession {
                title: Some(title),
                description: String::new(),
                execution_mode: src.execution_mode,
                config,
                tags: vec![REPLAY_SESSION_TAG.to_owned()],
            },
            ctx.now(),
        )?;
        s.metadata.insert(
            "replay".to_owned(),
            serde_json::json!({
                "replay_id": manifest.id.to_string(),
                "mode": mode,
                "source_session_id": manifest.source_session_id.to_string(),
                "source_execution_id": manifest.source_execution_id.to_string(),
                "source_event_sequence": manifest.source_event_sequence.get(),
            }),
        );
        let created = ctx.event(
            cmd,
            s.id,
            EventPayload::SessionCreated(SessionCreatedPayload {
                project_id: s.project_id,
                workspace_id: s.workspace_id,
                owner_id: s.owner_id,
                parent_session_id: None,
                title: s.title.clone(),
                execution_mode: s.execution_mode,
            }),
        )?;
        let replay_created = ctx.event(
            cmd,
            s.id,
            EventPayload::ReplayCreated(ReplayCreatedPayload {
                replay_id: manifest.id,
                mode: manifest.mode,
                source_execution_id: manifest.source_execution_id,
                source_event_sequence: manifest.source_event_sequence,
                may_cause_external_side_effects: manifest.may_cause_external_side_effects(),
            }),
        )?;
        let (stored, _) = ctx
            .ports
            .sessions
            .create(s, vec![created, replay_created])
            .await?;
        Ok(stored.value.id)
    }

    // ---- reads ---------------------------------------------------------------

    async fn authorized(
        &self,
        principal: &Principal,
        id: &ReplayId,
        op: Operation,
    ) -> ServiceResult<ReplayManifest> {
        let m = self.ctx.ports.replays.get(id).await?;
        self.ctx
            .authorize_session(principal, &m.source_session_id, op)
            .await
            .map_err(|e| {
                if e.kind() == crate::services::ErrorKind::NotFound {
                    ServiceError::not_found("replay", id)
                } else {
                    e
                }
            })?;
        Ok(m)
    }

    /// Fetch a manifest (reconciling a running replay first).
    pub async fn get(&self, principal: &Principal, id: &ReplayId) -> ServiceResult<ReplayManifest> {
        self.authorized(principal, id, Operation::Get).await?;
        self.reconcile(id).await
    }

    /// Whether `replay.start` must carry an explicit side-effect confirmation.
    #[must_use]
    pub fn requires_confirmation(manifest: &ReplayManifest) -> bool {
        manifest.may_cause_external_side_effects()
    }

    // ---- start -----------------------------------------------------------------

    /// Start a replay. `confirm_side_effects` is the requester's explicit
    /// acknowledgement for replays that may cause external side effects.
    pub async fn start(
        &self,
        principal: &Principal,
        id: &ReplayId,
        confirm_side_effects: bool,
    ) -> ServiceResult<ReplayManifest> {
        let mut m = self
            .authorized(principal, id, Operation::SubmitInput)
            .await?;
        let ctx = &self.ctx;
        let cmd = ctx.command(principal, "replay.start");
        ctx.traced(&cmd, m.replay_session_id, async {
            if m.status != ReplayStatus::Created {
                return Err(ServiceError::conflict(format!(
                    "replay is {}; only a created replay can start",
                    m.status
                )));
            }
            if Self::requires_confirmation(&m) {
                if !confirm_side_effects {
                    return Err(ServiceError::validation(
                        "confirm_side_effects",
                        "this replay may cause external side effects and must be confirmed",
                    ));
                }
                m.acknowledge_side_effects();
            }
            if !self.can_execute(m.mode) {
                return Err(ServiceError::unsupported(format!(
                    "replay mode {:?} needs a replay-capable runtime",
                    m.mode
                )));
            }
            let replay_session = m.replay_session_id.ok_or_else(|| {
                ServiceError::conflict(
                    "the replay has no replay session (created by an older build)",
                )
            })?;
            match m.mode {
                ReplayMode::Inspection => self.finish_without_execution(&cmd, m, Vec::new()).await,
                ReplayMode::Comparative => {
                    let other = m.configuration.compare_with_execution_id.ok_or_else(|| {
                        ServiceError::validation(
                            "configuration.compare_with_execution_id",
                            "missing",
                        )
                    })?;
                    let a = load_execution(ctx, &m.source_execution_id).await?;
                    let b = load_execution(ctx, &other).await?;
                    let c = compare_records(&a, &b, &m.configuration.settings());
                    self.finish_without_execution(&cmd, m, c.divergences).await
                }
                _ => self.start_execution(&cmd, m, replay_session).await,
            }
        })
        .await
    }

    async fn finish_without_execution(
        &self,
        cmd: &CommandCtx,
        mut m: ReplayManifest,
        divergences: Vec<Divergence>,
    ) -> ServiceResult<ReplayManifest> {
        let ctx = &self.ctx;
        let sid = m
            .replay_session_id
            .ok_or_else(|| ServiceError::internal("no replay session"))?;
        let now = ctx.now();
        m.start(None, now)?;
        let mut events = vec![ctx.event(
            cmd,
            sid,
            EventPayload::ReplayStarted(ReplayStartedPayload {
                replay_id: m.id,
                target_execution_id: None,
            }),
        )?];
        for d in &divergences {
            m.record_divergence()?;
            if events.len() <= MAX_DIVERGENCE_EVENTS {
                events.push(self.diverged_event(cmd, sid, &m, d)?);
            }
        }
        m.complete(now)?;
        events.push(ctx.event(
            cmd,
            sid,
            EventPayload::ReplayCompleted(ReplayCompletedPayload {
                replay_id: m.id,
                divergence_count: m.divergence_count,
            }),
        )?);
        ctx.ports
            .replays
            .update(m.clone(), ReplayStatus::Created)
            .await?;
        ctx.ports
            .events
            .append(&sid, events, AppendOptions::default())
            .await?;
        Ok(m)
    }

    fn diverged_event(
        &self,
        cmd: &CommandCtx,
        sid: SessionId,
        m: &ReplayManifest,
        d: &Divergence,
    ) -> ServiceResult<NewEvent> {
        let mut ev = self.ctx.event(
            cmd,
            sid,
            EventPayload::ReplayDiverged(ReplayDivergedPayload {
                replay_id: m.id,
                kind: d.kind,
                source_sequence: d.source_sequence,
                replay_sequence: d.replay_sequence,
                description: d.description.clone(),
                divergence: Some(Box::new(d.clone())),
            }),
        )?;
        if let Some(e) = m.target_execution_id {
            ev = ev.with_execution(e);
        }
        Ok(ev)
    }

    async fn start_execution(
        &self,
        cmd: &CommandCtx,
        mut m: ReplayManifest,
        sid: SessionId,
    ) -> ServiceResult<ReplayManifest> {
        let ctx = &self.ctx;
        let source = load_execution(ctx, &m.source_execution_id).await?;
        let text = source.user_input().ok_or_else(|| {
            ServiceError::validation(
                "source",
                "the source execution has no recorded user input to replay",
            )
        })?;
        let session = ctx.ports.sessions.get(&sid).await?;
        let now = ctx.now();
        let kind = if m.mode == ReplayMode::Branch {
            ExecutionKind::Branch
        } else {
            ExecutionKind::Replay
        };
        let mut exec = Execution::for_replay(
            &source.execution,
            sid,
            kind,
            m.id,
            self.runtime_version.clone(),
            now,
        )?;
        exec.source_checkpoint_id = m.source_checkpoint_id;

        let ordinal = Ordinal::FIRST;
        // The replay turn's input takes the replayed turn's original ordinal,
        // so the source prefix (ordinals below it) and the replay session's
        // items form one increasing sequence for the agent loop.
        let next = ctx.ports.items.next_ordinal(&sid).await?;
        let aligned = m
            .inputs
            .prefix_before_ordinal
            .and_then(|o| Ordinal::new(o).ok())
            .unwrap_or(next);
        let item_ordinal = aligned.max(next);
        let mut turn = Turn::new(sid, ordinal, None, None, now);
        let mut item = Item::new(
            sid,
            turn.id,
            item_ordinal,
            ItemPayload::UserMessage(UserMessage {
                text,
                author: None,
                file_references: Vec::new(),
            }),
            now,
        );
        item.complete(None, now)?;
        item.execution_id = Some(exec.id);
        turn.input_item_id = Some(item.id);
        turn.queue(now)?;
        exec.trigger_turn_id = Some(turn.id);
        exec.start(now)?;

        // Claim the replay first: a concurrent start loses here.
        m.start(Some(exec.id), now)?;
        ctx.ports
            .replays
            .update(m.clone(), ReplayStatus::Created)
            .await?;

        let mut s = session.value;
        s.updated_at = now;
        let mut events = vec![
            ctx.event(
                cmd,
                sid,
                EventPayload::ExecutionCreated(ExecutionCreatedPayload {
                    execution_id: exec.id,
                    kind,
                    parent_execution_id: exec.parent_execution_id,
                    runtime_version: exec.runtime_version.clone(),
                }),
            )?
            .with_execution(exec.id),
            ctx.event(
                cmd,
                sid,
                EventPayload::TurnCreated(TurnCreatedPayload {
                    ordinal,
                    input_item_id: Some(item.id),
                }),
            )?
            .with_turn(turn.id)
            .with_execution(exec.id),
            ctx.event(
                cmd,
                sid,
                EventPayload::ItemCreated(ItemCreatedPayload {
                    item_id: item.id,
                    ordinal: item.ordinal,
                    kind: item.kind(),
                    payload: item.payload.clone(),
                }),
            )?
            .with_turn(turn.id)
            .with_execution(exec.id),
            ctx.event(cmd, sid, EventPayload::TurnQueued(Default::default()))?
                .with_turn(turn.id)
                .with_execution(exec.id),
        ];
        if crate::services::session::SessionService::accepts_new_turn(s.status) {
            events.extend(move_session(ctx, cmd, &mut s, SessionStatus::Queued, None)?);
        }
        events.push(
            ctx.event(
                cmd,
                sid,
                EventPayload::ReplayStarted(ReplayStartedPayload {
                    replay_id: m.id,
                    target_execution_id: Some(exec.id),
                }),
            )?
            .with_execution(exec.id),
        );
        let batch = WriteBatch::new()
            .session(s, Precondition::Revision(session.revision))
            .execution(exec.clone())
            .turn(turn.clone(), Precondition::MustNotExist)
            .item(item)
            .append_events(sid, events, AppendOptions::default());
        if let Err(e) = ctx.ports.uow.commit(batch).await {
            let mut failed = m.clone();
            let _ = failed.fail(
                ErrorInfo::new(
                    "replay.start_failed",
                    "the replay execution could not be created",
                ),
                ctx.now(),
            );
            let _ = ctx
                .ports
                .replays
                .update(failed, ReplayStatus::Running)
                .await;
            return Err(e.into());
        }
        if let Err(e) = ctx.collab.scheduler.enqueue(&sid, &turn.id).await {
            tracing::warn!(error = %e, replay_id = %m.id, "scheduler hand-off failed; the replay turn stays queued");
        }
        Ok(m)
    }

    // ---- cancel ----------------------------------------------------------------

    /// Cancel a created or running replay. Its execution's turn is cancelled
    /// through the normal turn-cancellation path; the manifest ends `Failed`
    /// with code `replay.cancelled`. Cancelling a finished replay is a
    /// conflict.
    pub async fn cancel(
        &self,
        principal: &Principal,
        id: &ReplayId,
        reason: Option<&str>,
    ) -> ServiceResult<ReplayManifest> {
        let m = self
            .authorized(principal, id, Operation::SubmitInput)
            .await?;
        let ctx = &self.ctx;
        let cmd = ctx.command(principal, "replay.cancel");
        ctx.traced(&cmd, m.replay_session_id, async {
            if m.status.is_terminal() {
                return Err(ServiceError::conflict(format!(
                    "replay is already {}",
                    m.status
                )));
            }
            if let Some(exec) = m.target_execution_id
                && let Ok(e) = ctx.ports.executions.get(&exec).await
                && let Some(turn) = e.value.trigger_turn_id
            {
                let t = ctx.ports.turns.get(&turn).await?;
                if !t.value.status.is_terminal() {
                    // Operator principal: the replay session is owned by the
                    // requester, but the cancellation was authorized above
                    // against the source session.
                    crate::services::control::cancel_turn(
                        ctx,
                        &Principal::system(),
                        &turn,
                        Some(reason.unwrap_or("replay cancelled")),
                    )
                    .await?;
                }
            }
            self.fail(
                &cmd,
                id,
                ErrorInfo::new(REPLAY_CANCELLED, reason.unwrap_or("cancelled by request")),
            )
            .await
        })
        .await
    }

    async fn fail(
        &self,
        cmd: &CommandCtx,
        id: &ReplayId,
        error: ErrorInfo,
    ) -> ServiceResult<ReplayManifest> {
        let ctx = &self.ctx;
        let mut m = ctx.ports.replays.get(id).await?;
        if m.status.is_terminal() {
            return Ok(m);
        }
        let before = m.status;
        m.fail(error.clone(), ctx.now())?;
        ctx.ports.replays.update(m.clone(), before).await?;
        if let Some(sid) = m.replay_session_id {
            let mut ev = ctx.event(
                cmd,
                sid,
                EventPayload::ReplayFailed(ReplayFailedPayload {
                    replay_id: m.id,
                    error,
                }),
            )?;
            if let Some(e) = m.target_execution_id {
                ev = ev.with_execution(e);
            }
            ctx.ports
                .events
                .append(&sid, vec![ev], AppendOptions::default())
                .await?;
        }
        Ok(m)
    }

    // ---- reconcile ---------------------------------------------------------------

    /// Finish a running replay whose turn reached a terminal status. Returns
    /// the (possibly updated) manifest. Idempotent; safe to call
    /// concurrently (the manifest update is compare-and-set on the status).
    pub async fn reconcile(&self, id: &ReplayId) -> ServiceResult<ReplayManifest> {
        let ctx = &self.ctx;
        let m = ctx.ports.replays.get(id).await?;
        if m.status != ReplayStatus::Running {
            return Ok(m);
        }
        let cmd = replay_cmd(ctx, "replay.reconcile");
        let Some(target) = m.target_execution_id else {
            return Ok(m);
        };
        let exec = match ctx.ports.executions.get(&target).await {
            Ok(e) => e.value,
            Err(e) if e.kind() == crate::ports::PortErrorKind::NotFound => {
                // `start` claims the manifest before it commits the execution:
                // a reconcile in between sees no execution yet. Only a claim
                // older than the grace period without its execution is a
                // failed start.
                let claimed = m.started_at.unwrap_or(m.created_at);
                if ctx.now() - claimed < chrono::Duration::seconds(START_GRACE_SECS) {
                    return Ok(m);
                }
                return self
                    .fail(
                        &cmd,
                        id,
                        ErrorInfo::new(
                            "replay.execution_missing",
                            "the replay execution does not exist",
                        ),
                    )
                    .await;
            }
            Err(e) => return Err(e.into()),
        };
        let Some(turn_id) = exec.trigger_turn_id else {
            return Ok(m);
        };
        let turn = ctx.ports.turns.get(&turn_id).await?.value;
        if !turn.status.is_terminal() {
            return Ok(m);
        }
        if turn.status == TurnStatus::Cancelled {
            return self
                .fail(
                    &cmd,
                    id,
                    ErrorInfo::new(REPLAY_CANCELLED, "the replay turn was cancelled"),
                )
                .await;
        }
        let source = load_execution(ctx, &m.source_execution_id).await?;
        let replay = load_execution(ctx, &target).await?;
        let comparison = compare_records(&source, &replay, &m.configuration.settings());
        self.complete_with(&cmd, m, &comparison).await
    }

    async fn complete_with(
        &self,
        cmd: &CommandCtx,
        mut m: ReplayManifest,
        comparison: &Comparison,
    ) -> ServiceResult<ReplayManifest> {
        let ctx = &self.ctx;
        let Some(sid) = m.replay_session_id else {
            return Ok(m);
        };
        let mut events = Vec::new();
        for d in &comparison.divergences {
            m.record_divergence()?;
            if events.len() < MAX_DIVERGENCE_EVENTS {
                events.push(self.diverged_event(cmd, sid, &m, d)?);
            }
        }
        m.complete(ctx.now())?;
        let mut done = ctx.event(
            cmd,
            sid,
            EventPayload::ReplayCompleted(ReplayCompletedPayload {
                replay_id: m.id,
                divergence_count: m.divergence_count,
            }),
        )?;
        if let Some(e) = m.target_execution_id {
            done = done.with_execution(e);
        }
        events.push(done);
        match ctx
            .ports
            .replays
            .update(m.clone(), ReplayStatus::Running)
            .await
        {
            Ok(()) => {}
            // Someone else (a concurrent reconcile or a cancel) finished it.
            Err(e) if e.kind() == crate::ports::PortErrorKind::Conflict => {
                return Ok(ctx.ports.replays.get(&m.id).await?);
            }
            Err(e) => return Err(e.into()),
        }
        ctx.ports
            .events
            .append(&sid, events, AppendOptions::default())
            .await?;
        Ok(m)
    }

    /// Reconcile up to `limit` running replays (daemon background pass;
    /// also finds replays left running by a restart). Returns how many
    /// finished.
    pub async fn reconcile_running(&self, limit: u32) -> ServiceResult<usize> {
        let running = self
            .ctx
            .ports
            .replays
            .list_by_status(ReplayStatus::Running, limit)
            .await?;
        let mut finished = 0;
        for m in running {
            match self.reconcile(&m.id).await {
                Ok(after) if after.status.is_terminal() => finished += 1,
                Ok(_) => {}
                Err(e) => tracing::warn!(replay_id = %m.id, error = %e, "replay reconcile failed"),
            }
        }
        Ok(finished)
    }

    // ---- compare and timeline ------------------------------------------------------

    /// Compare the replay's execution (or `config.compare_with_execution_id`
    /// for comparative replays) with a baseline (default: the source).
    pub async fn compare(
        &self,
        principal: &Principal,
        id: &ReplayId,
        baseline: Option<ExecutionId>,
        settings: Option<ComparisonSettings>,
    ) -> ServiceResult<ReplayComparisonReport> {
        self.authorized(principal, id, Operation::Get).await?;
        let m = self.reconcile(id).await?;
        let ctx = &self.ctx;
        let baseline_id = baseline.unwrap_or(m.source_execution_id);
        if baseline.is_some() {
            let b = ctx.ports.executions.get(&baseline_id).await?.value;
            ctx.authorize_session(principal, &b.session_id, Operation::Get)
                .await?;
        }
        let settings = settings.unwrap_or_else(|| m.configuration.settings());
        let compared = m
            .target_execution_id
            .or(m.configuration.compare_with_execution_id);
        let comparison = match compared {
            Some(c) => {
                let a = load_execution(ctx, &baseline_id).await?;
                let b = load_execution(ctx, &c).await?;
                Some(compare_records(&a, &b, &settings))
            }
            None => None,
        };
        Ok(ReplayComparisonReport {
            replay_id: m.id,
            settings,
            comparison,
            baseline_execution_id: baseline_id,
            generated_at: ctx.now(),
        })
    }

    /// The original and replayed timelines aligned row by row: entries are
    /// matched by their position among entries of the same event type, so
    /// the n-th `provider.response.completed` of the original sits next to
    /// the n-th of the replay. Divergences are attached to the row of the
    /// replayed (or original) entry that refers to their provider
    /// invocation, tool invocation or item.
    #[allow(clippy::too_many_arguments)]
    pub async fn timeline(
        &self,
        principal: &Principal,
        id: &ReplayId,
        side: TimelineSide,
        query: &TimelineQuery,
        only_divergent: bool,
        offset: usize,
        limit: usize,
    ) -> ServiceResult<ReplayTimelinePage> {
        self.authorized(principal, id, Operation::Get).await?;
        let m = self.reconcile(id).await?;
        let ctx = &self.ctx;
        let original = self
            .execution_entries(&m.source_session_id, m.source_execution_id, query)
            .await?;
        let compared = m
            .target_execution_id
            .or(m.configuration.compare_with_execution_id);
        let replayed = match compared {
            Some(e) => {
                let ex = ctx.ports.executions.get(&e).await?.value;
                self.execution_entries(&ex.session_id, e, query).await?
            }
            None => Vec::new(),
        };
        let divergences = match compared {
            Some(c) => {
                let a = load_execution(ctx, &m.source_execution_id).await?;
                let b = load_execution(ctx, &c).await?;
                compare_records(&a, &b, &m.configuration.settings()).divergences
            }
            None => Vec::new(),
        };
        let total = u32::try_from(divergences.len()).unwrap_or(u32::MAX);
        let mut rows = align(original, replayed, side);
        attach_divergences(&mut rows, divergences);
        if only_divergent {
            rows.retain(|r| r.divergence.is_some());
        }
        for (i, r) in rows.iter_mut().enumerate() {
            r.index = u32::try_from(i).unwrap_or(u32::MAX);
        }
        let end = offset.saturating_add(limit).min(rows.len());
        let next_cursor = (end < rows.len()).then(|| end.to_string());
        let rows = rows.into_iter().skip(offset).take(limit).collect();
        Ok(ReplayTimelinePage {
            rows,
            total_divergences: total,
            next_cursor,
        })
    }

    async fn execution_entries(
        &self,
        session: &SessionId,
        execution: ExecutionId,
        query: &TimelineQuery,
    ) -> ServiceResult<Vec<TimelineEntry>> {
        let mut q = query.clone();
        q.execution_ids = vec![execution];
        q.descending = false;
        q.cursor = None;
        q.limit = crate::ports::MAX_PAGE_LIMIT;
        let mut out = Vec::new();
        loop {
            let page = timeline(&self.ctx, session, &q).await?;
            out.extend(page.entries);
            match page.next_cursor {
                Some(c) if out.len() < super::records::MAX_RECORDS => q.cursor = Some(c),
                _ => break,
            }
        }
        Ok(out)
    }

    /// Load the record of an execution (for the debugger and tests).
    pub async fn execution_record(
        &self,
        principal: &Principal,
        execution: &ExecutionId,
    ) -> ServiceResult<ExecutionRecord> {
        let ex = self.ctx.ports.executions.get(execution).await?.value;
        self.ctx
            .authorize_session(principal, &ex.session_id, Operation::Get)
            .await?;
        load_execution(&self.ctx, execution).await
    }
}

fn align(
    original: Vec<TimelineEntry>,
    replayed: Vec<TimelineEntry>,
    side: TimelineSide,
) -> Vec<ReplayTimelineRow> {
    let row = |o: Option<TimelineEntry>, r: Option<TimelineEntry>| {
        let timing_delta_ms = match (
            o.as_ref().and_then(|e| e.duration_ms),
            r.as_ref().and_then(|e| e.duration_ms),
        ) {
            (Some(a), Some(b)) => {
                Some(i64::try_from(b).unwrap_or(i64::MAX) - i64::try_from(a).unwrap_or(i64::MAX))
            }
            _ => None,
        };
        ReplayTimelineRow {
            index: 0,
            original: o,
            replayed: r,
            divergence: None,
            timing_delta_ms,
        }
    };
    match side {
        TimelineSide::Original => {
            return original.into_iter().map(|e| row(Some(e), None)).collect();
        }
        TimelineSide::Replayed => {
            return replayed.into_iter().map(|e| row(None, Some(e))).collect();
        }
        TimelineSide::Both => {}
    }
    // Key each entry by (event type, occurrence index of that type).
    let key = |entries: &[TimelineEntry]| -> Vec<(String, usize)> {
        let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        entries
            .iter()
            .map(|e| {
                let n = counts.entry(e.event_type.as_str()).or_default();
                *n += 1;
                (e.event_type.clone(), *n)
            })
            .collect()
    };
    let ko = key(&original);
    let kr = key(&replayed);
    let mut used = vec![false; replayed.len()];
    let mut rows = Vec::new();
    let mut ri = 0usize;
    for (i, o) in original.into_iter().enumerate() {
        let target = kr.iter().position(|k| *k == ko[i]);
        match target {
            Some(j) if !used[j] => {
                // Emit replayed entries that come before the match unmatched.
                while ri < j {
                    if !used[ri] {
                        used[ri] = true;
                        rows.push(row(None, Some(replayed[ri].clone())));
                    }
                    ri += 1;
                }
                used[j] = true;
                ri = ri.max(j + 1);
                rows.push(row(Some(o), Some(replayed[j].clone())));
            }
            _ => rows.push(row(Some(o), None)),
        }
    }
    for (j, r) in replayed.into_iter().enumerate() {
        if !used[j] {
            rows.push(row(None, Some(r)));
        }
    }
    rows
}

fn refers_to(e: &TimelineEntry, side: Option<&craft_domain::entities::DivergenceSide>) -> bool {
    use super::timeline::EntityLink as L;
    let Some(s) = side else { return false };
    let links = e.subject.iter().chain(e.links.iter());
    links.into_iter().any(|l| match l {
        L::ProviderInvocation(p) => s.provider_invocation_id == Some(*p),
        L::ToolExecution(t) => s.tool_execution_id == Some(*t),
        L::Item(i) => s.item_id == Some(*i),
        _ => false,
    })
}

fn attach_divergences(rows: &mut [ReplayTimelineRow], divergences: Vec<Divergence>) {
    for d in divergences {
        let pos = rows
            .iter()
            .position(|r| {
                r.divergence.is_none()
                    && (r
                        .replayed
                        .as_ref()
                        .is_some_and(|e| refers_to(e, d.replayed.as_ref()))
                        || r.original
                            .as_ref()
                            .is_some_and(|e| refers_to(e, d.original.as_ref())))
            })
            .or_else(|| rows.iter().rposition(|r| r.divergence.is_none()));
        if let Some(p) = pos {
            rows[p].divergence = Some(d);
        }
    }
}

#[async_trait::async_trait]
impl ReplayRecords for ReplayService {
    async fn plan_for_execution(&self, execution: &ExecutionId) -> PortResult<Option<ReplayPlan>> {
        let ctx = &self.ctx;
        let exec = ctx.ports.executions.get(execution).await?.value;
        let Some(replay_id) = exec.replay_id else {
            return Ok(None);
        };
        let manifest = ctx.ports.replays.get(&replay_id).await?;
        if manifest.target_execution_id != Some(*execution) {
            return Ok(None);
        }
        let source = load_execution(ctx, &manifest.source_execution_id)
            .await
            .map_err(|e| crate::ports::PortError::Other(e.to_string()))?;
        let mut prefix = Vec::new();
        if let Some(first) = source.items.first() {
            let mut before = first.ordinal;
            // Page backwards from the replayed turn to the start.
            loop {
                let page = ctx
                    .ports
                    .transcript
                    .page(
                        &manifest.source_session_id,
                        TranscriptAnchor::Before(before),
                        crate::ports::MAX_PAGE_LIMIT,
                        &TranscriptFilter::default(),
                    )
                    .await?;
                let Some(first_ordinal) = page.first_ordinal() else {
                    break;
                };
                let more = page.has_more_before;
                let mut items = page.items;
                items.extend(prefix);
                prefix = items;
                if !more || prefix.len() >= super::records::MAX_RECORDS {
                    break;
                }
                before = first_ordinal;
            }
        }
        Ok(Some(ReplayPlan {
            manifest,
            source_execution: source.execution,
            prefix,
            source_items: source.items,
            source_invocations: source.invocations,
            source_tools: source.tools,
        }))
    }

    async fn tool_execution(
        &self,
        id: &ToolExecutionId,
    ) -> PortResult<Option<craft_domain::entities::ToolExecution>> {
        match self.ctx.ports.tool_executions.get(id).await {
            Ok(t) => Ok(Some(t)),
            Err(e) if e.kind() == crate::ports::PortErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// Default interval of the replay reconciler.
pub const RECONCILE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);
/// Running replays reconciled per pass.
pub const RECONCILE_BATCH: u32 = 64;

impl ReplayService {
    /// Start the periodic reconciler (finishes replays whose turn ended,
    /// including replays left running by a restart), owned by the returned
    /// handle. Nothing is spawned unless this is called.
    #[must_use]
    pub fn start_reconciler(&self, interval: std::time::Duration) -> ReconcilerHandle {
        let cancel = tokio_util::sync::CancellationToken::new();
        let mut tasks = tokio::task::JoinSet::new();
        let svc = self.clone();
        let token = cancel.clone();
        tasks.spawn(async move {
            loop {
                tokio::select! {
                    () = token.cancelled() => break,
                    () = tokio::time::sleep(interval) => {
                        if let Err(e) = svc.reconcile_running(RECONCILE_BATCH).await {
                            tracing::warn!(
                                component = "application",
                                operation = "replay.reconcile",
                                error = %e,
                                "replay reconciliation failed"
                            );
                        }
                    }
                }
            }
        });
        ReconcilerHandle { cancel, tasks }
    }
}

/// Owner of the replay reconciler task. Dropping it cancels and aborts the
/// task.
#[derive(Debug)]
pub struct ReconcilerHandle {
    cancel: tokio_util::sync::CancellationToken,
    tasks: tokio::task::JoinSet<()>,
}

impl ReconcilerHandle {
    /// Whether the task is still running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        !self.tasks.is_empty()
    }

    /// Signal shutdown and wait up to `deadline`; `false` when the task had
    /// to be aborted.
    pub async fn shutdown(mut self, deadline: std::time::Duration) -> bool {
        self.cancel.cancel();
        let drained = tokio::time::timeout(deadline, async {
            while self.tasks.join_next().await.is_some() {}
        })
        .await
        .is_ok();
        if !drained {
            self.tasks.abort_all();
            while self.tasks.join_next().await.is_some() {}
        }
        drained
    }
}

impl Drop for ReconcilerHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.tasks.abort_all();
    }
}
