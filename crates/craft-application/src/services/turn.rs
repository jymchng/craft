//! [`TurnService`]: turn submission and the control-plane half of turn
//! execution.
//!
//! ## Starting a turn
//!
//! `start` is **idempotent** (AC-019). With an idempotency key the request is
//! guarded twice: the [`IdempotencyStore`](crate::ports::IdempotencyStore)
//! (`begin` / `complete`, scoped per principal + session) and the turn
//! repository's own `(session, key)` uniqueness, so a duplicate command
//! returns the original turn and writes nothing. One batch commits the turn,
//! its user-message item, the session record and the events
//! (`turn.created`, `item.created`, `turn.queued`, optionally
//! `session.status.changed`); the session revision guard serializes
//! concurrent starters. The turn is then handed to the [`TurnScheduler`]
//! (`enqueue`). The scheduler / runtime later *acquires* the turn
//! ([`TurnService::begin_execution`] -> `TurnRepo::acquire_turn_lease`), which
//! is what guarantees at most one executing turn per session.
//!
//! ## Queueing
//!
//! A turn started while another is executing (or queued) is rejected with
//! `session_conflict` unless **both** the request (`queue_if_busy`) and the
//! configured [`QueuePolicy`](super::QueuePolicy) allow queueing, up to
//! `max_queued` waiting turns.
//!
//! ## Finishing
//!
//! [`TurnService::finish`] records the runtime-reported outcome (completed /
//! failed / interrupted / cancelled), updates the session status through the
//! state machine and emits the matching events in one batch.

use std::sync::Arc;

use craft_domain::authz::Operation;
use craft_domain::entities::{
    FencingToken, FileReference, Item, ItemPayload, MessageAuthor, SkillActivation, Turn,
    UserMessage,
};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{
    ErrorPayload, ItemCreatedPayload, ReasonPayload, TurnCompletedPayload, TurnCreatedPayload,
};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{ItemId, SessionId, TurnId};
use craft_domain::sequence::Ordinal;
use craft_domain::state::{SessionStatus, TurnStatus};
use serde::{Deserialize, Serialize};

use super::context::{QueuePolicy, ServiceContext};
use super::control::{self, StopOutcome, all_turns, commit_session_turns, warn};
use super::error::{ServiceError, ServiceResult};
use super::external::{ControlAck, SteerInput};
use super::file_references::{self, FileReferenceRequest};
use super::principal::Principal;
use super::transitions::move_session;
use super::workspace_view::{NoWorkspaceInspector, WorkspaceInspector};
mod followup;

use crate::ports::{
    AppendOptions, IdempotencyScope, IdempotencyState, Page, PageRequest, Precondition,
    TurnOutcome, Versioned, WriteBatch,
};

/// Largest accepted user input.
pub const MAX_INPUT_BYTES: usize = 256 * 1024;

/// Longest idempotency key accepted by `turn.start` (the stored key is
/// prefixed with the caller's user id).
pub const MAX_START_KEY_LEN: usize = 200;

/// Parameters of `turn.start`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartTurn {
    /// Target session.
    pub session_id: SessionId,
    /// The user's input.
    pub text: String,
    /// Duplicate-command protection (strongly recommended).
    pub idempotency_key: Option<IdempotencyKey>,
    /// Allow queueing behind an active turn (subject to configuration).
    pub queue_if_busy: bool,
    /// Skills the user explicitly activates for this turn (recorded on the
    /// turn; the runner adds their instructions to the context).
    pub skills: Vec<SkillActivation>,
    /// Workspace files / directories to expand into the model context
    /// (see [`file_references`](super::file_references)).
    pub file_references: Vec<FileReferenceRequest>,
}

/// Whether `start` created the turn or replayed an earlier identical command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartDisposition {
    /// A new turn was created by this call.
    Created,
    /// The idempotency key was seen before; the original turn is returned and
    /// nothing was written.
    Duplicate,
}

/// Result of `turn.start`.
#[derive(Debug, Clone, PartialEq)]
pub struct StartedTurn {
    /// The turn (current stored state).
    pub turn: Versioned<Turn>,
    /// Created or duplicate.
    pub disposition: StartDisposition,
    /// The turn waits behind an executing or queued turn.
    pub queued_behind_active: bool,
    /// The scheduler accepted the hand-off (false when it was down: the turn
    /// stays durably `Queued` and recovery / diagnostics will surface it).
    pub scheduled: bool,
}

/// Result of `turn.steer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteerOutcome {
    /// The recorded input item.
    pub item_id: ItemId,
    /// The runtime acknowledged delivery. `false` means the input is durable
    /// and the runtime will see it when it (re)loads the transcript.
    pub delivered: bool,
    /// The turn ended before it could consume the input, so a follow-up turn
    /// was started for it (see [`TurnService::follow_up_steers`]).
    pub follow_up_turn_id: Option<TurnId>,
}

#[derive(Serialize, Deserialize)]
struct StoredStart {
    turn_id: TurnId,
}

/// Turn use cases.
#[derive(Clone)]
pub struct TurnService {
    ctx: Arc<ServiceContext>,
    inspector: Arc<dyn WorkspaceInspector>,
}

impl std::fmt::Debug for TurnService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnService").finish_non_exhaustive()
    }
}

enum Guard {
    None,
    Owned {
        scope: IdempotencyScope,
        key: IdempotencyKey,
    },
    Replay(TurnId),
}

impl TurnService {
    /// New service over `ctx`. File references are refused (`unsupported`)
    /// until [`with_inspector`](Self::with_inspector) attaches a workspace
    /// inspector.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Self {
        Self {
            ctx,
            inspector: Arc::new(NoWorkspaceInspector),
        }
    }

    /// Read file references through `inspector`.
    #[must_use]
    pub fn with_inspector(mut self, inspector: Arc<dyn WorkspaceInspector>) -> Self {
        self.inspector = inspector;
        self
    }

    /// Start a turn. See the module docs for the exact guarantees.
    pub async fn start(&self, principal: &Principal, req: StartTurn) -> ServiceResult<StartedTurn> {
        let cmd = self.ctx.command(principal, "turn.start");
        let session_id = req.session_id;
        self.ctx
            .traced(&cmd, Some(session_id), async {
                self.ctx
                    .authorize_session(principal, &session_id, Operation::SubmitInput)
                    .await?;
                validate_input(&req.text)?;
                SkillActivation::validate_list(&req.skills)
                    .map_err(|e| ServiceError::validation("skills", e.to_string()))?;
                let requests = file_references::validate(&req.file_references)?;
                let stored_key = match &req.idempotency_key {
                    Some(k) => Some(scoped_key(principal, k)?),
                    None => None,
                };
                let guard = self
                    .begin_guard(principal, &req, stored_key.as_ref())
                    .await?;
                if let Guard::Replay(turn_id) = guard {
                    let turn = self.ctx.ports.turns.get(&turn_id).await?;
                    return Ok(StartedTurn {
                        turn,
                        disposition: StartDisposition::Duplicate,
                        queued_behind_active: false,
                        scheduled: true,
                    });
                }
                let result = match self.expand_references(&session_id, &requests).await {
                    Ok(references) => {
                        self.ctx
                            .retry_races(|| {
                                self.try_create(&cmd, &req, &references, stored_key.clone())
                            })
                            .await
                    }
                    Err(e) => Err(e),
                };
                match (&guard, &result) {
                    (Guard::Owned { scope, key }, Ok(started)) => {
                        let body = serde_json::to_value(StoredStart {
                            turn_id: started.turn.value.id,
                        })
                        .map_err(ServiceError::internal)?;
                        if let Err(e) = self
                            .ctx
                            .ports
                            .idempotency
                            .complete(scope, key, body, self.ctx.now())
                            .await
                        {
                            warn(&cmd, "idempotency completion failed", &e);
                        }
                    }
                    (Guard::Owned { scope, key }, Err(_)) => {
                        if let Err(e) = self.ctx.ports.idempotency.abandon(scope, key).await {
                            warn(&cmd, "idempotency abandon failed", &e);
                        }
                    }
                    _ => {}
                }
                let mut started = result?;
                if started.disposition == StartDisposition::Created {
                    match self
                        .ctx
                        .collab
                        .scheduler
                        .enqueue(&session_id, &started.turn.value.id)
                        .await
                    {
                        Ok(()) => started.scheduled = true,
                        Err(e) => {
                            started.scheduled = false;
                            warn(&cmd, "scheduler hand-off failed; turn stays queued", &e);
                        }
                    }
                }
                Ok(started)
            })
            .await
    }

    /// Capture the referenced files once, before the turn is committed.
    async fn expand_references(
        &self,
        session_id: &SessionId,
        requests: &[FileReferenceRequest],
    ) -> ServiceResult<Vec<FileReference>> {
        if requests.is_empty() {
            return Ok(Vec::new());
        }
        let session = self.ctx.ports.sessions.get(session_id).await?;
        let workspace = self
            .ctx
            .ports
            .workspaces
            .get(&session.value.workspace_id)
            .await?;
        file_references::expand(self.inspector.as_ref(), &workspace, requests).await
    }

    async fn begin_guard(
        &self,
        principal: &Principal,
        req: &StartTurn,
        stored_key: Option<&IdempotencyKey>,
    ) -> ServiceResult<Guard> {
        let (Some(client_key), Some(stored_key)) = (&req.idempotency_key, stored_key) else {
            return Ok(Guard::None);
        };
        let scope = IdempotencyScope::new(
            principal.user_id.to_string(),
            format!("turn.start:{}", req.session_id),
        );
        let session = req.session_id.to_string();
        let queue = [u8::from(req.queue_if_busy)];
        let mut parts: Vec<&[u8]> = vec![session.as_bytes(), req.text.as_bytes(), &queue];
        // Only turns that activate skills hash them, so fingerprints of
        // earlier requests are unchanged.
        for s in &req.skills {
            parts.push(s.name.as_str().as_bytes());
            parts.push(s.arguments.as_deref().unwrap_or("").as_bytes());
        }
        // Likewise only turns with file references hash them.
        let references: Vec<String> = req
            .file_references
            .iter()
            .map(|r| {
                let (a, b) = r
                    .range
                    .map_or((0, 0), |r| (r.start_line, r.end_line.unwrap_or(0)));
                format!("ref:{}#{a}-{b}", r.path)
            })
            .collect();
        parts.extend(references.iter().map(String::as_bytes));
        let fingerprint = fingerprint(&parts);
        for attempt in 0..256u32 {
            match self
                .ctx
                .ports
                .idempotency
                .begin(
                    &scope,
                    client_key,
                    &fingerprint,
                    self.ctx.now(),
                    self.ctx.limits.idempotency_ttl,
                )
                .await?
            {
                IdempotencyState::Started => {
                    return Ok(Guard::Owned {
                        scope,
                        key: client_key.clone(),
                    });
                }
                IdempotencyState::Replay(v) => {
                    let stored: StoredStart =
                        serde_json::from_value(v).map_err(ServiceError::internal)?;
                    return Ok(Guard::Replay(stored.turn_id));
                }
                IdempotencyState::FingerprintMismatch => {
                    return Err(ServiceError::idempotency_conflict(client_key.as_str()));
                }
                IdempotencyState::InFlight => {
                    // Another request holds the key: it may already have
                    // created the turn (its `complete` is still pending).
                    if let Some(t) = self
                        .ctx
                        .ports
                        .turns
                        .find_by_idempotency_key(&req.session_id, stored_key)
                        .await?
                    {
                        return Ok(Guard::Replay(t.value.id));
                    }
                    if attempt < 16 {
                        tokio::task::yield_now().await;
                    } else {
                        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                    }
                }
            }
        }
        Err(
            ServiceError::conflict("a request with this idempotency key is still in flight")
                .with_retry_after(std::time::Duration::from_millis(100)),
        )
    }

    async fn try_create(
        &self,
        cmd: &super::CommandCtx,
        req: &StartTurn,
        references: &[FileReference],
        stored_key: Option<IdempotencyKey>,
    ) -> ServiceResult<StartedTurn> {
        let ctx = &self.ctx;
        let session = ctx.ports.sessions.get(&req.session_id).await?;
        if session.value.status == SessionStatus::Cancelled {
            return Err(ServiceError::conflict("session is cancelled"));
        }
        if session.value.is_archived() {
            return Err(ServiceError::conflict(
                "session is archived; unarchive it first",
            ));
        }
        if let Some(k) = &stored_key
            && let Some(existing) = ctx
                .ports
                .turns
                .find_by_idempotency_key(&req.session_id, k)
                .await?
        {
            return Ok(StartedTurn {
                turn: existing,
                disposition: StartDisposition::Duplicate,
                queued_behind_active: false,
                scheduled: true,
            });
        }
        let turns = all_turns(ctx, &req.session_id).await?;
        let active = turns.iter().find(|t| t.value.status.is_executing());
        let queued = turns
            .iter()
            .filter(|t| t.value.status == TurnStatus::Queued)
            .count();
        let busy = active.is_some() || queued > 0;
        if busy {
            let allowed = match ctx.limits.queue_policy {
                QueuePolicy::Reject => false,
                QueuePolicy::Queue { max_queued } => {
                    req.queue_if_busy && queued < usize::try_from(max_queued).unwrap_or(usize::MAX)
                }
            };
            if !allowed {
                let mut e =
                    ServiceError::conflict("another turn is active or queued for this session");
                if let Some(a) = active {
                    e = e.with_detail("active_turn_id", a.value.id.to_string());
                }
                return Err(e);
            }
        }
        let ordinal = turns
            .last()
            .map_or(Ordinal::FIRST, |t| t.value.ordinal.next());
        let now = ctx.now();
        let mut turn = Turn::new(req.session_id, ordinal, None, stored_key, now);
        turn.activated_skills = req.skills.clone();
        let item_ordinal = ctx.ports.items.next_ordinal(&req.session_id).await?;
        let mut item = Item::new(
            req.session_id,
            turn.id,
            item_ordinal,
            ItemPayload::UserMessage(UserMessage {
                text: req.text.clone(),
                author: None,
                file_references: references.to_vec(),
            }),
            now,
        );
        item.complete(None, now)?;
        turn.input_item_id = Some(item.id);
        turn.queue(now)?;

        let mut s = session.value;
        s.updated_at = now;
        let mut events = vec![
            ctx.event(
                cmd,
                s.id,
                EventPayload::TurnCreated(TurnCreatedPayload {
                    ordinal,
                    input_item_id: Some(item.id),
                }),
            )?
            .with_turn(turn.id),
            ctx.event(
                cmd,
                s.id,
                EventPayload::ItemCreated(ItemCreatedPayload {
                    item_id: item.id,
                    ordinal: item.ordinal,
                    kind: item.kind(),
                    payload: item.payload.clone(),
                }),
            )?
            .with_turn(turn.id),
            ctx.event(cmd, s.id, EventPayload::TurnQueued(Default::default()))?
                .with_turn(turn.id),
        ];
        if super::session::SessionService::accepts_new_turn(s.status) {
            events.extend(move_session(ctx, cmd, &mut s, SessionStatus::Queued, None)?);
        }
        let sid = s.id;
        let batch = WriteBatch::new()
            .session(s, Precondition::Revision(session.revision))
            .turn(turn.clone(), Precondition::MustNotExist)
            .item(item)
            .append_events(sid, events, AppendOptions::default());
        ctx.ports.uow.commit(batch).await?;
        let stored = ctx.ports.turns.get(&turn.id).await?;
        Ok(StartedTurn {
            turn: stored,
            disposition: StartDisposition::Created,
            queued_behind_active: busy,
            scheduled: false,
        })
    }

    /// Add input to the **active** turn (steering). The input is recorded as a
    /// durable item first, then delivered to the runtime.
    ///
    /// Delivery is a hint: the agent loop merges the item at its next safe
    /// boundary (see `docs/architecture/agent-runtime.md`, "Steering"). If the
    /// turn ended before the loop could see the item, a follow-up turn is
    /// started ([`TurnService::follow_up_steers`]). The settlement reactor runs
    /// the same check when it sees the turn end; whichever side observes the
    /// other's write starts the follow-up, and its idempotency key makes a
    /// double observation harmless.
    pub async fn steer(
        &self,
        principal: &Principal,
        session_id: &SessionId,
        text: String,
    ) -> ServiceResult<SteerOutcome> {
        let author = MessageAuthor::User {
            user_id: principal.user_id,
        };
        self.steer_as(principal, session_id, text, author).await
    }

    /// [`steer`](Self::steer) recording `author` on the steering item (the
    /// delegating agent's `delegation_message` records
    /// [`MessageAuthor::Agent`]). Authorization is the principal's, as for
    /// `steer`.
    pub async fn steer_as(
        &self,
        principal: &Principal,
        session_id: &SessionId,
        text: String,
        author: MessageAuthor,
    ) -> ServiceResult<SteerOutcome> {
        let cmd = self.ctx.command(principal, "turn.steer");
        self.ctx
            .traced(&cmd, Some(*session_id), async {
                self.ctx
                    .authorize_session(principal, session_id, Operation::SubmitInput)
                    .await?;
                validate_input(&text)?;
                // Ordinal collisions with the runner's own items are races:
                // re-read and retry.
                let (turn_id, item_id) = self
                    .ctx
                    .retry_races(|| self.record_steer(&cmd, session_id, &text, author))
                    .await?;
                let delivered = match self
                    .ctx
                    .collab
                    .runtime_control
                    .deliver_input(session_id, &turn_id, &SteerInput { text })
                    .await
                {
                    Ok(ControlAck::Delivered) => true,
                    Ok(ControlAck::NoRuntime) => false,
                    Err(e) => {
                        warn(&cmd, "steer delivery failed; input is durable", &e);
                        false
                    }
                };
                // Two-sided check: the item is committed; if the turn ended
                // meanwhile, the loop may never have seen it.
                let mut follow_up_turn_id = None;
                let after = self.ctx.ports.turns.get(&turn_id).await?;
                if !after.value.status.is_executing() {
                    match self.follow_up_steers(&turn_id).await {
                        Ok(t) => follow_up_turn_id = t,
                        Err(e) => warn(
                            &cmd,
                            "steer follow-up failed; the turn-end reactor retries it",
                            &e,
                        ),
                    }
                }
                Ok(SteerOutcome {
                    item_id,
                    delivered,
                    follow_up_turn_id,
                })
            })
            .await
    }

    /// One attempt of recording steering input on the active turn.
    async fn record_steer(
        &self,
        cmd: &super::CommandCtx,
        session_id: &SessionId,
        text: &str,
        author: MessageAuthor,
    ) -> ServiceResult<(TurnId, ItemId)> {
        let Some(turn) = self.ctx.ports.turns.active_turn(session_id).await? else {
            return Err(ServiceError::conflict("no active turn to steer"));
        };
        let now = self.ctx.now();
        let ordinal = self.ctx.ports.items.next_ordinal(session_id).await?;
        let mut item = Item::new(
            *session_id,
            turn.value.id,
            ordinal,
            ItemPayload::UserMessage(UserMessage {
                text: text.to_owned(),
                author: Some(author),
                file_references: Vec::new(),
            }),
            now,
        );
        item.complete(None, now)?;
        let ev = self
            .ctx
            .event(
                cmd,
                *session_id,
                EventPayload::ItemCreated(ItemCreatedPayload {
                    item_id: item.id,
                    ordinal: item.ordinal,
                    kind: item.kind(),
                    payload: item.payload.clone(),
                }),
            )?
            .with_turn(turn.value.id);
        let item_id = item.id;
        self.ctx
            .ports
            .uow
            .commit(WriteBatch::new().item(item).append_events(
                *session_id,
                vec![ev],
                AppendOptions::default(),
            ))
            .await?;
        Ok((turn.value.id, item_id))
    }

    /// Interrupt the turn: stop it, keep it resumable. Idempotent.
    pub async fn interrupt(
        &self,
        principal: &Principal,
        turn_id: &TurnId,
        reason: Option<&str>,
    ) -> ServiceResult<StopOutcome> {
        let turn = self.ctx.ports.turns.get(turn_id).await?;
        if !turn.value.status.is_executing() {
            // Authorize (and hide existence) before reporting "nothing to do".
            self.ctx
                .authorize_session(principal, &turn.value.session_id, Operation::Interrupt)
                .await?;
            return Ok(StopOutcome::NothingToDo);
        }
        control::interrupt_session(&self.ctx, principal, &turn.value.session_id, reason).await
    }

    /// Cancel one turn (queued or active) without cancelling the session.
    pub async fn cancel(
        &self,
        principal: &Principal,
        turn_id: &TurnId,
        reason: Option<&str>,
    ) -> ServiceResult<StopOutcome> {
        control::cancel_turn(&self.ctx, principal, turn_id, reason).await
    }

    /// Fetch a turn.
    pub async fn get(
        &self,
        principal: &Principal,
        turn_id: &TurnId,
    ) -> ServiceResult<Versioned<Turn>> {
        let turn = self.ctx.ports.turns.get(turn_id).await?;
        self.ctx
            .authorize_session(principal, &turn.value.session_id, Operation::Get)
            .await
            .map_err(|e| {
                if e.kind() == super::ErrorKind::NotFound {
                    ServiceError::not_found("turn", turn_id)
                } else {
                    e
                }
            })?;
        Ok(turn)
    }

    /// Turns of a session in ordinal order.
    pub async fn list(
        &self,
        principal: &Principal,
        session_id: &SessionId,
        page: &PageRequest,
    ) -> ServiceResult<Page<Versioned<Turn>>> {
        self.ctx
            .authorize_session(principal, session_id, Operation::List)
            .await?;
        Ok(self
            .ctx
            .ports
            .turns
            .list_by_session(session_id, page)
            .await?)
    }

    /// **Runtime-facing** (operator): the runtime owning `token` takes the
    /// session's single execution slot for `turn_id`.
    ///
    /// `TurnRepo::acquire_turn_lease` is atomic and fenced (stale worker,
    /// expired lease or a second executing turn => `session_conflict`).
    /// The session status and `turn.started` event follow in a second atomic
    /// call; a crash in between leaves a `Running` turn on a not-yet-`Running`
    /// session, which diagnostics report and recovery repairs (the port cannot
    /// carry events on `acquire_turn_lease`).
    pub async fn begin_execution(
        &self,
        principal: &Principal,
        token: &FencingToken,
        turn_id: &TurnId,
    ) -> ServiceResult<Versioned<Turn>> {
        principal.require_operator("turn.begin_execution")?;
        let cmd = self.ctx.command(principal, "turn.begin_execution");
        self.ctx
            .traced(&cmd, Some(token.session_id), async {
                let turn = self
                    .ctx
                    .ports
                    .turns
                    .acquire_turn_lease(turn_id, token, self.ctx.now())
                    .await?;
                self.ctx
                    .retry_races(|| async move {
                        let session = self.ctx.ports.sessions.get(&token.session_id).await?;
                        let mut s = session.value;
                        let mut events = vec![
                            self.ctx
                                .event(&cmd, s.id, EventPayload::TurnStarted(Default::default()))?
                                .with_turn(*turn_id)
                                .with_runtime(token.runtime_id, token.generation),
                        ];
                        events.extend(move_session(
                            &self.ctx,
                            &cmd,
                            &mut s,
                            SessionStatus::Running,
                            None,
                        )?);
                        s.assign_runtime(Some(token.runtime_id), self.ctx.now());
                        self.ctx
                            .ports
                            .sessions
                            .update(s, session.revision, events)
                            .await?;
                        Ok(())
                    })
                    .await?;
                Ok(turn)
            })
            .await
    }

    /// **Runtime-facing** (operator): record how a turn ended. Idempotent: a
    /// turn that already ended is returned unchanged.
    pub async fn finish(
        &self,
        principal: &Principal,
        turn_id: &TurnId,
        outcome: TurnOutcome,
    ) -> ServiceResult<Versioned<Turn>> {
        principal.require_operator("turn.finish")?;
        let cmd = self.ctx.command(principal, "turn.finish");
        let session_id = self.ctx.ports.turns.get(turn_id).await?.value.session_id;
        self.ctx
            .traced(&cmd, Some(session_id), async {
                self.ctx
                    .retry_races(|| {
                        let outcome = outcome.clone();
                        async move {
                            let turn = self.ctx.ports.turns.get(turn_id).await?;
                            if turn.value.status.is_terminal() {
                                return Ok(turn);
                            }
                            let session = self.ctx.ports.sessions.get(&session_id).await?;
                            let now = self.ctx.now();
                            let mut t = turn.value;
                            let mut s = session.value;
                            let (payload, to) = match outcome {
                                TurnOutcome::Completed {
                                    usage,
                                    cost_micro_usd,
                                } => {
                                    t.complete(usage, cost_micro_usd, now)?;
                                    (
                                        EventPayload::TurnCompleted(TurnCompletedPayload {
                                            token_usage: usage,
                                            cost_micro_usd,
                                        }),
                                        SessionStatus::Completed,
                                    )
                                }
                                TurnOutcome::Failed(error) => {
                                    t.fail(error.clone(), now)?;
                                    (
                                        EventPayload::TurnFailed(ErrorPayload { error }),
                                        SessionStatus::Failed,
                                    )
                                }
                                TurnOutcome::Interrupted => {
                                    t.interrupt(now)?;
                                    (
                                        EventPayload::TurnInterrupted(ReasonPayload::default()),
                                        SessionStatus::Interrupted,
                                    )
                                }
                                TurnOutcome::Cancelled => {
                                    t.cancel(now)?;
                                    (
                                        EventPayload::TurnCancelled(ReasonPayload::default()),
                                        SessionStatus::Interrupted,
                                    )
                                }
                            };
                            s.end_turn(*turn_id, now);
                            let mut events =
                                vec![self.ctx.event(&cmd, s.id, payload)?.with_turn(*turn_id)];
                            if s.status.is_active() {
                                events.extend(move_session(&self.ctx, &cmd, &mut s, to, None)?);
                                // More work is waiting: go straight back to Queued.
                                let more =
                                    all_turns(&self.ctx, &session_id).await?.iter().any(|o| {
                                        o.value.id != *turn_id
                                            && o.value.status == TurnStatus::Queued
                                    });
                                if more
                                    && matches!(
                                        s.status,
                                        SessionStatus::Completed | SessionStatus::Failed
                                    )
                                {
                                    events.extend(move_session(
                                        &self.ctx,
                                        &cmd,
                                        &mut s,
                                        SessionStatus::Queued,
                                        Some("next turn queued"),
                                    )?);
                                }
                            }
                            commit_session_turns(
                                &self.ctx,
                                s,
                                session.revision,
                                vec![(t, turn.revision)],
                                events,
                            )
                            .await?;
                            Ok(self.ctx.ports.turns.get(turn_id).await?)
                        }
                    })
                    .await
            })
            .await
    }
}

fn validate_input(text: &str) -> ServiceResult<()> {
    if text.trim().is_empty() {
        return Err(ServiceError::validation("text", "must not be blank"));
    }
    if text.len() > MAX_INPUT_BYTES {
        return Err(ServiceError::validation(
            "text",
            format!("must be at most {MAX_INPUT_BYTES} bytes"),
        ));
    }
    Ok(())
}

/// The key stored on the turn: client key namespaced by the caller so two
/// users can never collide on one session.
fn scoped_key(principal: &Principal, key: &IdempotencyKey) -> ServiceResult<IdempotencyKey> {
    if key.as_str().len() > MAX_START_KEY_LEN {
        return Err(ServiceError::validation(
            "idempotency_key",
            format!("must be at most {MAX_START_KEY_LEN} bytes for turn.start"),
        ));
    }
    Ok(IdempotencyKey::new(format!(
        "{}:{}",
        principal.user_id.as_uuid().simple(),
        key.as_str()
    ))?)
}

/// Stable 128-bit fingerprint (two FNV-1a passes) of the request parts; used
/// only to detect key reuse with different parameters.
pub(crate) fn fingerprint(parts: &[&[u8]]) -> String {
    let mut a: u64 = 0xcbf2_9ce4_8422_2325;
    let mut b: u64 = 0x8422_2325_cbf2_9ce4;
    for part in parts {
        for &byte in *part {
            a = (a ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            b = (b ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        a = (a ^ 0xff).wrapping_mul(0x0100_0000_01b3);
        b = (b ^ 0xfe).wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{a:016x}{b:016x}")
}
