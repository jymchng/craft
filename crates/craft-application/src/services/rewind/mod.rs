//! Checkpoints and rewind (ADR 0018, `docs/architecture/checkpoints-and-rewind.md`).
//!
//! * [`FileSnapshotRecorder`] is the [`FileMutationHook`](crate::ports::FileMutationHook)
//!   the tool runtime calls around every file-mutating tool body: it records
//!   pre-images (content-addressed blobs plus a metadata row), post-image
//!   hashes, shell caveats, and applies retention.
//! * [`RewindService`] answers `session.checkpoints.list` and `files.changed`
//!   and performs `session.rewind`.
//!
//! # Rewind semantics
//!
//! A rewind is relative to a target turn `T` and a [`RewindBoundary`]:
//! `After` keeps `T` and undoes every later turn; `Before` undoes `T` too.
//!
//! * **Code**: for every path changed by an undone turn, the pre-image of its
//!   *earliest* undone change is written back (or the file removed when it did
//!   not exist). Paths are processed newest-change first. Before touching a
//!   path its current state is compared with the states Craft recorded for
//!   it (the post-image of its latest change, or any pre- or post-image of
//!   the session, which covers the state a previous rewind restored): an
//!   unknown state is a **conflict** (the file changed outside Craft).
//!   Conflicts refuse the whole rewind unless `force` is set.
//!   A path that is now a symlink or a directory is never written.
//! * **Conversation**: a non-destructive fork of the session ending at the
//!   boundary ([`SessionService::fork`] / [`SessionService::fork_before`]).
//!   The source keeps its full history.
//!
//! A rewind is refused while a turn of the session is active, unless the
//! caller asks to interrupt it first. It is recorded as a rewind operation
//! (`in_progress` before any file is touched, then `completed` or `failed`)
//! and announced with `session.rewound` and, for code, `files.restored`.

mod policy;
mod recorder;

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use craft_domain::authz::Operation;
use craft_domain::entities::{ItemPayload, Session, Turn};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{
    FileRestoreAction, FilesRestoredPayload, ForkPoint, RestoredFile, RewindBoundary, RewindMode,
    SessionRewoundPayload,
};
use craft_domain::ids::{SessionId, TurnId};
use craft_domain::state::TurnStatus;
use serde::{Deserialize, Serialize};

pub use policy::{SnapshotPolicy, is_safe_relative, looks_binary, relative_to_root};
pub use recorder::FileSnapshotRecorder;

use super::context::ServiceContext;
use super::control::interrupt_session;
use super::error::{ServiceError, ServiceResult};
use super::principal::Principal;
use super::session::{ForkRequest, SessionService};
use crate::ports::{
    AppendOptions, FileSnapshot, FileSnapshotRepo, FileState, PageRequest, RewindRecord,
    RewindStatus, ShellCaveat, SnapshotBlobStore, WorkspaceFiles,
};

/// How long `session.rewind` with `interrupt` waits for the active turn to
/// stop before giving up.
pub const INTERRUPT_WAIT: Duration = Duration::from_secs(10);

/// Longest prompt preview in a checkpoint listing, in characters.
pub const PROMPT_PREVIEW_CHARS: usize = 200;

/// The collaborators of the snapshot store.
#[derive(Clone)]
pub struct SnapshotDeps {
    /// Metadata rows.
    pub repo: Arc<dyn FileSnapshotRepo>,
    /// Pre-image bytes.
    pub blobs: Arc<dyn SnapshotBlobStore>,
    /// Workspace file access.
    pub files: Arc<dyn WorkspaceFiles>,
    /// Policy.
    pub policy: SnapshotPolicy,
}

impl fmt::Debug for SnapshotDeps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapshotDeps")
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

/// A `session.rewind` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindRequest {
    /// Session.
    pub session_id: SessionId,
    /// Target turn.
    pub to_turn_id: TurnId,
    /// Side of the target turn.
    pub boundary: RewindBoundary,
    /// What to rewind.
    pub mode: RewindMode,
    /// Overwrite files changed outside Craft.
    pub force: bool,
    /// Interrupt an active turn first instead of failing.
    pub interrupt: bool,
    /// Only compute the plan.
    pub dry_run: bool,
}

/// How a file changed over the reported turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileChangeKind {
    /// Did not exist before, exists after.
    Created,
    /// Existed before and after.
    Modified,
    /// Existed before, gone after.
    Deleted,
}

/// What a rewind does (or did) to one path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileRestoreStatus {
    /// Will be restored (dry run, or refused because of other conflicts).
    Planned,
    /// Restored.
    Restored,
    /// Already in its restored state; nothing to do.
    Unchanged,
    /// Changed outside Craft since the snapshot.
    Conflict,
    /// The pre-image cannot be restored (size cap, pruned, policy).
    NotRestorable,
    /// Never written: the path is a symlink, a directory or unsafe.
    Blocked,
    /// Restoring failed.
    Failed,
}

/// One path of a rewind plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRestore {
    /// Workspace-relative path.
    pub path: String,
    /// What restoring does.
    pub action: Option<FileRestoreAction>,
    /// Status.
    pub status: FileRestoreStatus,
    /// Why, for anything but `planned`, `restored` and `unchanged`.
    pub reason: Option<String>,
}

/// Result of [`RewindService::rewind`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindOutcome {
    /// The operation id (`None` for a dry run or a refusal).
    pub rewind_id: Option<String>,
    /// Whether anything was applied. `false` for a dry run and when
    /// conflicts refused the rewind.
    pub applied: bool,
    /// The fork carrying the rewound conversation.
    pub forked_session_id: Option<SessionId>,
    /// Per-path plan and result, newest change first.
    pub files: Vec<FileRestore>,
    /// Number of conflicting paths.
    pub conflicts: u32,
    /// An undone turn ran a shell command whose changes are not restored.
    pub shell_caveat: bool,
    /// Text of the target turn's prompt when the boundary is `before` (a
    /// client puts it back into its composer).
    pub prompt: Option<String>,
}

/// A user turn as offered by the rewind picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnCheckpoint {
    /// Turn.
    pub turn_id: TurnId,
    /// 1-based position.
    pub ordinal: u64,
    /// Status.
    pub status: TurnStatus,
    /// Prompt preview (at most [`PROMPT_PREVIEW_CHARS`] characters).
    pub prompt: Option<String>,
    /// When the turn was created.
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// Distinct paths changed by the turn.
    pub files_changed: u32,
    /// ...of which created.
    pub files_created: u32,
    /// ...of which deleted.
    pub files_deleted: u32,
    /// Paths whose pre-image cannot be restored.
    pub not_restorable: u32,
    /// The turn ran a shell command (changes may not be restorable).
    pub shell_caveat: bool,
}

/// One file in a `files.changed` report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    /// Workspace-relative path.
    pub path: String,
    /// Net change over the reported turns.
    pub change: FileChangeKind,
    /// Turns that changed it, in order.
    pub turn_ids: Vec<TurnId>,
    /// Why it cannot be restored, if it cannot.
    pub not_restorable: Option<String>,
}

/// Checkpoint listing, change reports and rewind.
#[derive(Clone)]
pub struct RewindService {
    ctx: Arc<ServiceContext>,
    deps: SnapshotDeps,
    sessions: SessionService,
    locks: Arc<Mutex<HashMap<SessionId, Arc<tokio::sync::Mutex<()>>>>>,
}

impl fmt::Debug for RewindService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RewindService")
            .field("deps", &self.deps)
            .finish_non_exhaustive()
    }
}

impl RewindService {
    /// A service over `ctx` and `deps`.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>, deps: SnapshotDeps) -> Self {
        Self {
            sessions: SessionService::new(Arc::clone(&ctx)),
            ctx,
            deps,
            locks: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// The recorder writing into the same store (hand it to the tool runtime).
    #[must_use]
    pub fn recorder(&self) -> FileSnapshotRecorder {
        FileSnapshotRecorder::new(Arc::clone(&self.ctx), self.deps.clone())
    }

    /// The snapshot policy in effect.
    #[must_use]
    pub fn policy(&self) -> &SnapshotPolicy {
        &self.deps.policy
    }

    fn session_lock(&self, session: SessionId) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(map.entry(session).or_default())
    }

    async fn all_turns(&self, session: &SessionId) -> ServiceResult<Vec<Turn>> {
        let mut out = Vec::new();
        let mut page = PageRequest::first(crate::ports::MAX_PAGE_LIMIT);
        loop {
            let p = self.ctx.ports.turns.list_by_session(session, &page).await?;
            out.extend(p.items.into_iter().map(|v| v.value));
            match p.next_cursor {
                Some(c) => page = PageRequest::after(c, crate::ports::MAX_PAGE_LIMIT),
                None => break,
            }
        }
        out.sort_by_key(|t| t.ordinal.get());
        Ok(out)
    }

    async fn prompt_of(&self, turn: &Turn) -> Option<String> {
        let id = turn.input_item_id?;
        let item = self.ctx.ports.items.get(&id).await.ok()?;
        match item.value.payload {
            ItemPayload::UserMessage(m) => Some(m.text),
            _ => None,
        }
    }

    /// User turns of the session with change summaries, oldest first.
    pub async fn checkpoints(
        &self,
        principal: &Principal,
        session_id: &SessionId,
    ) -> ServiceResult<Vec<TurnCheckpoint>> {
        self.ctx
            .authorize_session(principal, session_id, Operation::Get)
            .await?;
        let turns = self.all_turns(session_id).await?;
        let rows = self.deps.repo.list_snapshots(session_id).await?;
        let caveats = self.deps.repo.list_caveats(session_id).await?;
        let mut out = Vec::with_capacity(turns.len());
        for t in &turns {
            let changes = summarize(rows.iter().filter(|r| r.snapshot.turn_id == t.id));
            let prompt = self
                .prompt_of(t)
                .await
                .map(|p| preview(&p, PROMPT_PREVIEW_CHARS));
            out.push(TurnCheckpoint {
                turn_id: t.id,
                ordinal: t.ordinal.get(),
                status: t.status,
                prompt,
                created_at: t.created_at,
                files_changed: count(changes.len()),
                files_created: count(
                    changes
                        .iter()
                        .filter(|c| c.change == FileChangeKind::Created)
                        .count(),
                ),
                files_deleted: count(
                    changes
                        .iter()
                        .filter(|c| c.change == FileChangeKind::Deleted)
                        .count(),
                ),
                not_restorable: count(
                    changes
                        .iter()
                        .filter(|c| c.not_restorable.is_some())
                        .count(),
                ),
                shell_caveat: caveats.iter().any(|c| c.turn_id == t.id),
            });
        }
        Ok(out)
    }

    /// Files changed by the session (or by one turn), net per path.
    pub async fn files_changed(
        &self,
        principal: &Principal,
        session_id: &SessionId,
        turn: Option<&TurnId>,
    ) -> ServiceResult<(Vec<ChangedFile>, bool)> {
        self.ctx
            .authorize_session(principal, session_id, Operation::Get)
            .await?;
        if let Some(t) = turn {
            let turn = self.ctx.ports.turns.get(t).await?;
            if turn.value.session_id != *session_id {
                return Err(ServiceError::not_found("turn", t));
            }
        }
        let rows = self.deps.repo.list_snapshots(session_id).await?;
        let caveats = self.deps.repo.list_caveats(session_id).await?;
        let files = summarize(
            rows.iter()
                .filter(|r| turn.is_none_or(|t| r.snapshot.turn_id == *t)),
        );
        let shell = caveats.iter().any(|c| turn.is_none_or(|t| c.turn_id == *t));
        Ok((files, shell))
    }

    /// Rewind operations recorded for the session, oldest first.
    pub async fn rewinds(
        &self,
        principal: &Principal,
        session_id: &SessionId,
    ) -> ServiceResult<Vec<RewindRecord>> {
        self.ctx
            .authorize_session(principal, session_id, Operation::Get)
            .await?;
        Ok(self.deps.repo.list_rewinds(session_id).await?)
    }

    /// Rewind the session. See the module docs.
    pub async fn rewind(
        &self,
        principal: &Principal,
        req: RewindRequest,
    ) -> ServiceResult<RewindOutcome> {
        let cmd = self.ctx.command(principal, "session.rewind");
        let session_id = req.session_id;
        self.ctx
            .traced(&cmd, Some(session_id), async {
                let op = if req.mode.restores_code() {
                    Operation::SubmitInput
                } else {
                    Operation::Fork
                };
                let (session, _) = self
                    .ctx
                    .authorize_session(principal, &session_id, op)
                    .await?;
                let session = session.value;
                let lock = self.session_lock(session_id);
                let _guard = lock.lock().await;

                let turns = self.all_turns(&session_id).await?;
                let Some(target) = turns.iter().find(|t| t.id == req.to_turn_id).cloned() else {
                    return Err(ServiceError::not_found("turn", req.to_turn_id));
                };
                if !req.dry_run {
                    self.ensure_idle(principal, &session_id, req.interrupt)
                        .await?;
                }
                let cutoff = match req.boundary {
                    RewindBoundary::After => target.ordinal.get(),
                    RewindBoundary::Before => target.ordinal.get().saturating_sub(1),
                };
                let ordinal: HashMap<TurnId, u64> =
                    turns.iter().map(|t| (t.id, t.ordinal.get())).collect();
                let undone = |t: &TurnId| ordinal.get(t).is_some_and(|o| *o > cutoff);
                let caveats = self.deps.repo.list_caveats(&session_id).await?;
                let shell_caveat = caveats.iter().any(|c: &ShellCaveat| undone(&c.turn_id));
                let prompt = match req.boundary {
                    RewindBoundary::Before => self.prompt_of(&target).await,
                    RewindBoundary::After => None,
                };

                let mut plan = Vec::new();
                if req.mode.restores_code() {
                    let rows = self.deps.repo.list_snapshots(&session_id).await?;
                    let affected: Vec<&FileSnapshot> = rows
                        .iter()
                        .filter(|r| undone(&r.snapshot.turn_id))
                        .collect();
                    let root = self.workspace_root(&session).await?;
                    plan = self.plan(&root, &affected, &rows).await;
                }
                let conflicts = count(
                    plan.iter()
                        .filter(|p| p.entry.status == FileRestoreStatus::Conflict)
                        .count(),
                );
                let mut outcome = RewindOutcome {
                    rewind_id: None,
                    applied: false,
                    forked_session_id: None,
                    files: plan.iter().map(|p| p.entry.clone()).collect(),
                    conflicts,
                    shell_caveat,
                    prompt,
                };
                if req.dry_run || (conflicts > 0 && !req.force) {
                    return Ok(outcome);
                }

                let rewind_id = format!("rwd_{}", self.ctx.ids.causation_id().as_uuid());
                self.deps
                    .repo
                    .begin_rewind(RewindRecord {
                        rewind_id: rewind_id.clone(),
                        session_id,
                        to_turn_id: target.id,
                        boundary: req.boundary,
                        mode: req.mode,
                        forced: req.force,
                        status: RewindStatus::InProgress,
                        started_at: self.ctx.now(),
                        finished_at: None,
                        summary: None,
                    })
                    .await?;
                outcome.rewind_id = Some(rewind_id.clone());

                let mut failed = false;
                if req.mode.restores_code() {
                    outcome.files = self.apply(&plan, req.force).await;
                    failed = outcome
                        .files
                        .iter()
                        .any(|f| f.status == FileRestoreStatus::Failed);
                }
                let mut fork_error = None;
                if req.mode.rewinds_conversation() {
                    match self
                        .fork_conversation(principal, &session, &target, req.boundary)
                        .await
                    {
                        Ok(id) => outcome.forked_session_id = Some(id),
                        Err(e) => fork_error = Some(e),
                    }
                }
                outcome.applied = true;

                let restored: Vec<RestoredFile> = outcome
                    .files
                    .iter()
                    .filter(|f| f.status == FileRestoreStatus::Restored)
                    .filter_map(|f| {
                        f.action.map(|action| RestoredFile {
                            path: f.path.clone(),
                            action,
                        })
                    })
                    .collect();
                let mut events = vec![self.ctx.event(
                    &cmd,
                    session_id,
                    EventPayload::SessionRewound(SessionRewoundPayload {
                        rewind_id: rewind_id.clone(),
                        to_turn_id: target.id,
                        boundary: req.boundary,
                        mode: req.mode,
                        forked_session_id: outcome.forked_session_id,
                        files_restored: count(restored.len()),
                        conflicts,
                        forced: req.force && conflicts > 0,
                    }),
                )?];
                if req.mode.restores_code() {
                    let total = restored.len();
                    let listed: Vec<RestoredFile> = restored
                        .into_iter()
                        .take(FilesRestoredPayload::MAX_LISTED)
                        .collect();
                    events.push(
                        self.ctx.event(
                            &cmd,
                            session_id,
                            EventPayload::FilesRestored(FilesRestoredPayload {
                                rewind_id: rewind_id.clone(),
                                to_turn_id: target.id,
                                omitted: count(total - listed.len()),
                                files: listed,
                                not_restorable: count(
                                    outcome
                                        .files
                                        .iter()
                                        .filter(|f| {
                                            matches!(
                                                f.status,
                                                FileRestoreStatus::NotRestorable
                                                    | FileRestoreStatus::Blocked
                                            )
                                        })
                                        .count(),
                                ),
                                forced_conflicts: if req.force { conflicts } else { 0 },
                                shell_caveat,
                            }),
                        )?,
                    );
                }
                self.ctx
                    .ports
                    .events
                    .append(&session_id, events, AppendOptions::default())
                    .await?;

                let status = if failed || fork_error.is_some() {
                    RewindStatus::Failed
                } else {
                    RewindStatus::Completed
                };
                let summary = serde_json::json!({
                    "files": outcome.files,
                    "forked_session_id": outcome.forked_session_id.map(|s| s.to_string()),
                    "conflicts": conflicts,
                    "shell_caveat": shell_caveat,
                    "error": fork_error.as_ref().map(|e| e.message().to_owned()),
                });
                self.deps
                    .repo
                    .finish_rewind(&rewind_id, status, summary, self.ctx.now())
                    .await?;
                if let Some(e) = fork_error {
                    return Err(e);
                }
                Ok(outcome)
            })
            .await
    }

    async fn ensure_idle(
        &self,
        principal: &Principal,
        session_id: &SessionId,
        interrupt: bool,
    ) -> ServiceResult<()> {
        if self
            .ctx
            .ports
            .turns
            .active_turn(session_id)
            .await?
            .is_none()
        {
            return Ok(());
        }
        if !interrupt {
            return Err(ServiceError::conflict(
                "a turn is running in this session; interrupt it first or pass `interrupt: true`",
            ));
        }
        interrupt_session(&self.ctx, principal, session_id, Some("rewind")).await?;
        let deadline = tokio::time::Instant::now() + INTERRUPT_WAIT;
        loop {
            if self
                .ctx
                .ports
                .turns
                .active_turn(session_id)
                .await?
                .is_none()
            {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(ServiceError::conflict(
                    "the running turn did not stop in time; try the rewind again",
                ));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn workspace_root(&self, session: &Session) -> ServiceResult<String> {
        let ws = self.ctx.ports.workspaces.get(&session.workspace_id).await?;
        Ok(ws.working_directory)
    }

    async fn plan(
        &self,
        root: &str,
        affected: &[&FileSnapshot],
        all: &[FileSnapshot],
    ) -> Vec<Planned> {
        // Per path: the earliest undone change holds the target pre-image; the
        // latest holds the post-image Craft expects to find now.
        let mut by_path: BTreeMap<&str, (&FileSnapshot, &FileSnapshot)> = BTreeMap::new();
        for r in affected {
            by_path
                .entry(r.snapshot.path.as_str())
                .and_modify(|(first, last)| {
                    if r.seq < first.seq {
                        *first = r;
                    }
                    if r.seq > last.seq {
                        *last = r;
                    }
                })
                .or_insert((r, r));
        }
        let mut entries: Vec<(i64, Planned)> = Vec::with_capacity(by_path.len());
        for (path, (first, last)) in by_path {
            // Every state Craft recorded for the path: its pre-images and
            // post-images, including those a previous rewind restored.
            let known: Vec<FileState> = all
                .iter()
                .filter(|r| r.snapshot.path == path)
                .flat_map(|r| [r.pre_state(), r.post.clone()])
                .flatten()
                .collect();
            let planned = self.plan_one(root, path, first, last, &known).await;
            entries.push((last.seq, planned));
        }
        // Newest change first (reverse order of recording).
        entries.sort_by_key(|e| std::cmp::Reverse(e.0));
        entries.into_iter().map(|(_, p)| p).collect()
    }

    async fn plan_one(
        &self,
        root: &str,
        path: &str,
        first: &FileSnapshot,
        last: &FileSnapshot,
        known: &[FileState],
    ) -> Planned {
        let entry = |action, status, reason: Option<String>| FileRestore {
            path: path.to_owned(),
            action,
            status,
            reason,
        };
        let mut planned = Planned {
            entry: entry(None, FileRestoreStatus::Planned, None),
            target: None,
            mode: first.snapshot.mode,
            root: root.to_owned(),
        };
        if let Some(reason) = first.not_restorable_reason() {
            planned.entry = entry(
                None,
                FileRestoreStatus::NotRestorable,
                Some(reason.to_owned()),
            );
            return planned;
        }
        if !is_safe_relative(path) || first.snapshot.workspace_root != root {
            planned.entry = entry(
                None,
                FileRestoreStatus::Blocked,
                Some("the path is not inside the session's workspace".to_owned()),
            );
            return planned;
        }
        let Some(target) = first.pre_state() else {
            planned.entry = entry(
                None,
                FileRestoreStatus::NotRestorable,
                Some("no pre-image was recorded".to_owned()),
            );
            return planned;
        };
        let current = match self.deps.files.current_state(Path::new(root), path).await {
            Ok(s) => s,
            Err(e) => {
                planned.entry = entry(None, FileRestoreStatus::Blocked, Some(e.to_string()));
                return planned;
            }
        };
        let action = match (&target, &current) {
            (FileState::Missing, _) => FileRestoreAction::Deleted,
            (_, FileState::Missing) => FileRestoreAction::Recreated,
            _ => FileRestoreAction::Rewritten,
        };
        planned.target = Some(target.clone());
        if let FileState::Other { what } = &current {
            planned.entry = entry(
                Some(action),
                FileRestoreStatus::Blocked,
                Some(format!("the path is now a {what}; it is never written")),
            );
            return planned;
        }
        if current == target {
            planned.entry = entry(None, FileRestoreStatus::Unchanged, None);
            return planned;
        }
        let expected_ok =
            last.post.as_ref().is_some_and(|post| *post == current) || known.contains(&current);
        if expected_ok {
            planned.entry = entry(Some(action), FileRestoreStatus::Planned, None);
        } else {
            let reason = if last.post.is_none() {
                "Craft did not record the state its change left the file in"
            } else {
                "changed outside Craft since the snapshot"
            };
            planned.entry = entry(
                Some(action),
                FileRestoreStatus::Conflict,
                Some(reason.to_owned()),
            );
        }
        planned
    }

    async fn apply(&self, plan: &[Planned], force: bool) -> Vec<FileRestore> {
        let mut out = Vec::with_capacity(plan.len());
        for p in plan {
            let mut entry = p.entry.clone();
            let go = match entry.status {
                FileRestoreStatus::Planned => true,
                FileRestoreStatus::Conflict => force,
                _ => false,
            };
            if go && let Some(target) = &p.target {
                let root = Path::new(&p.root);
                match self.restore_one(root, &entry.path, target, p.mode).await {
                    Ok(()) => {
                        entry.status = FileRestoreStatus::Restored;
                    }
                    Err(e) => {
                        entry.status = FileRestoreStatus::Failed;
                        entry.reason = Some(e.message().to_owned());
                    }
                }
            }
            out.push(entry);
        }
        out
    }

    async fn restore_one(
        &self,
        root: &Path,
        path: &str,
        target: &FileState,
        mode: Option<u32>,
    ) -> ServiceResult<()> {
        match target {
            FileState::Missing => Ok(self.deps.files.remove_file(root, path).await?),
            FileState::File { sha256 } => {
                let bytes = self.deps.blobs.get(sha256).await?;
                Ok(self.deps.files.write_file(root, path, &bytes, mode).await?)
            }
            FileState::Other { .. } => Err(ServiceError::internal("not a restorable state")),
        }
    }

    async fn fork_conversation(
        &self,
        principal: &Principal,
        session: &Session,
        target: &Turn,
        boundary: RewindBoundary,
    ) -> ServiceResult<SessionId> {
        let title = Some(rewound_title(
            &session.title,
            target.ordinal.get(),
            boundary,
        ));
        let req = ForkRequest {
            point: ForkPoint::Turn(target.id),
            title,
            ..ForkRequest::default()
        };
        let forked = match boundary {
            RewindBoundary::After => self.sessions.fork(principal, &session.id, req).await?,
            RewindBoundary::Before => {
                self.sessions
                    .fork_before(principal, &session.id, req)
                    .await?
            }
        };
        Ok(forked.value.id)
    }
}

/// A planned restore plus what it needs to apply.
#[derive(Debug, Clone)]
struct Planned {
    entry: FileRestore,
    target: Option<FileState>,
    mode: Option<u32>,
    root: String,
}

fn rewound_title(source: &str, ordinal: u64, boundary: RewindBoundary) -> String {
    let at = match boundary {
        RewindBoundary::After => format!("after turn {ordinal}"),
        RewindBoundary::Before => format!("before turn {ordinal}"),
    };
    let suffix = format!(" (rewound {at})");
    let max = 256usize.saturating_sub(suffix.chars().count());
    let base: String = source.chars().take(max).collect();
    format!("{base}{suffix}")
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn preview(text: &str, max: usize) -> String {
    let one_line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = one_line.trim();
    if trimmed.chars().count() <= max {
        trimmed.to_owned()
    } else {
        let mut s: String = trimmed.chars().take(max.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

/// Net change per path over `rows` (recording order), sorted by path.
fn summarize<'a>(rows: impl Iterator<Item = &'a FileSnapshot>) -> Vec<ChangedFile> {
    let mut by_path: BTreeMap<String, Vec<&FileSnapshot>> = BTreeMap::new();
    for r in rows {
        by_path.entry(r.snapshot.path.clone()).or_default().push(r);
    }
    by_path
        .into_iter()
        .filter_map(|(path, rs)| {
            let first = rs.first()?;
            let last = rs.last()?;
            let existed = first.snapshot.existed_before;
            let exists_after = !matches!(last.post, Some(FileState::Missing));
            let change = match (existed, exists_after) {
                (false, true) => FileChangeKind::Created,
                (true, false) => FileChangeKind::Deleted,
                (false, false) => return None,
                (true, true) => FileChangeKind::Modified,
            };
            let mut turn_ids: Vec<TurnId> = Vec::new();
            for r in &rs {
                if !turn_ids.contains(&r.snapshot.turn_id) {
                    turn_ids.push(r.snapshot.turn_id);
                }
            }
            Some(ChangedFile {
                path,
                change,
                turn_ids,
                not_restorable: first.not_restorable_reason().map(str::to_owned),
            })
        })
        .collect()
}
