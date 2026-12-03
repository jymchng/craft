//! Checkpoints and rewind (ADR 0021): the snapshot recorder, retention,
//! checkpoint listing, `files.changed` and `session.rewind` over the
//! in-memory doubles.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod services_support;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft_application::memory::{
    MemoryEntry, MemoryFileSnapshotRepo, MemorySnapshotBlobs, MemoryWorkspaceFiles,
};
use craft_application::ports::{
    FileEffect, FileMutation, FileMutationHook, FileSnapshotRepo, RewindStatus, SessionRepo,
    TurnRepo,
};
use craft_application::services::rewind::{
    FileRestoreStatus, FileSnapshotRecorder, RewindRequest, RewindService, SnapshotDeps,
    SnapshotPolicy,
};
use craft_application::services::{ErrorKind, FileChangeKind, StartTurn};
use craft_domain::entities::Session;
use craft_domain::events::EventType;
use craft_domain::events::payloads::{FileRestoreAction, RewindBoundary, RewindMode};
use craft_domain::ids::{ToolExecutionId, TurnId};
use services_support::Kit;

const ROOT: &str = "/work/demo";

struct World {
    k: Kit,
    repo: Arc<MemoryFileSnapshotRepo>,
    blobs: Arc<MemorySnapshotBlobs>,
    files: Arc<MemoryWorkspaceFiles>,
    rewind: RewindService,
    recorder: FileSnapshotRecorder,
    session: Session,
}

impl World {
    async fn new() -> Self {
        Self::with_policy(SnapshotPolicy::default()).await
    }

    async fn with_policy(policy: SnapshotPolicy) -> Self {
        let k = Kit::new().await;
        let repo = Arc::new(MemoryFileSnapshotRepo::new());
        let blobs = Arc::new(MemorySnapshotBlobs::new());
        let files = Arc::new(MemoryWorkspaceFiles::new());
        let deps = SnapshotDeps {
            repo: repo.clone(),
            blobs: blobs.clone(),
            files: files.clone(),
            policy,
        };
        let rewind = RewindService::new(Arc::clone(&k.h.ctx), deps);
        let recorder = rewind.recorder();
        let session = k.session("rewind").await;
        Self {
            k,
            repo,
            blobs,
            files,
            rewind,
            recorder,
            session,
        }
    }

    fn root(&self) -> &Path {
        Path::new(ROOT)
    }

    async fn turn(&self, text: &str) -> TurnId {
        self.k
            .turns
            .start(
                &self.k.h.owner,
                StartTurn {
                    session_id: self.session.id,
                    text: text.to_owned(),
                    idempotency_key: None,
                    queue_if_busy: true,
                    skills: Vec::new(),
                    file_references: Vec::new(),
                },
            )
            .await
            .unwrap()
            .turn
            .value
            .id
    }

    fn mutation(&self, turn: TurnId, effect: FileEffect) -> FileMutation {
        FileMutation {
            session_id: self.session.id,
            turn_id: turn,
            tool_execution_id: ToolExecutionId::new(),
            tool_name: "fs_write".to_owned(),
            workspace_root: PathBuf::from(ROOT),
            effect,
        }
    }

    /// What the tool runtime does around a file-writing tool.
    async fn tool_writes(&self, turn: TurnId, rel: &str, content: Option<&[u8]>) {
        let m = self.mutation(turn, FileEffect::Paths(vec![PathBuf::from(ROOT).join(rel)]));
        self.recorder.before_mutation(&m).await;
        match content {
            Some(c) => self.files.put(self.root(), rel, c, 0o644),
            None => self.files.delete(self.root(), rel),
        }
        self.recorder.after_mutation(&m).await;
    }

    async fn shell(&self, turn: TurnId) {
        let m = FileMutation {
            tool_name: "shell_run".to_owned(),
            ..self.mutation(
                turn,
                FileEffect::Unrestorable {
                    reason: "shell".to_owned(),
                },
            )
        };
        self.recorder.before_mutation(&m).await;
        self.recorder.after_mutation(&m).await;
    }

    fn bytes(&self, rel: &str) -> Option<Vec<u8>> {
        match self.files.get(self.root(), rel) {
            Some(MemoryEntry::File { bytes, .. }) => Some(bytes),
            _ => None,
        }
    }

    fn req(&self, to: TurnId, mode: RewindMode) -> RewindRequest {
        RewindRequest {
            session_id: self.session.id,
            to_turn_id: to,
            boundary: RewindBoundary::After,
            mode,
            force: false,
            interrupt: false,
            dry_run: false,
        }
    }

    fn event_types(&self) -> Vec<EventType> {
        self.k.event_types(&self.session.id)
    }
}

#[tokio::test]
async fn write_edit_delete_create_are_snapshotted_and_restored_exactly() {
    let w = World::new().await;
    w.files.put(w.root(), "keep.txt", b"original\n", 0o600);
    w.files.put(w.root(), "gone.txt", b"doomed\n", 0o755);
    let t1 = w.turn("one").await;
    w.tool_writes(t1, "keep.txt", Some(b"turn one\n")).await;
    let t2 = w.turn("two").await;
    w.tool_writes(t2, "keep.txt", Some(b"turn two\n")).await;
    w.tool_writes(t2, "new/file.txt", Some(b"created\n")).await;
    w.tool_writes(t2, "gone.txt", None).await;

    let out = w
        .rewind
        .rewind(&w.k.h.owner, w.req(t1, RewindMode::Code))
        .await
        .unwrap();
    assert!(out.applied);
    assert_eq!(out.conflicts, 0);
    assert_eq!(w.bytes("keep.txt").unwrap(), b"turn one\n");
    assert_eq!(w.bytes("new/file.txt"), None, "a created file is deleted");
    assert_eq!(
        w.files.get(w.root(), "gone.txt"),
        Some(MemoryEntry::File {
            bytes: b"doomed\n".to_vec(),
            mode: 0o755
        }),
        "a deleted file is recreated with its mode"
    );
    let actions: Vec<_> = out
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.action))
        .collect();
    assert!(actions.contains(&("new/file.txt", Some(FileRestoreAction::Deleted))));
    assert!(actions.contains(&("gone.txt", Some(FileRestoreAction::Recreated))));
    assert!(actions.contains(&("keep.txt", Some(FileRestoreAction::Rewritten))));
    let types = w.event_types();
    assert!(types.contains(&EventType::SessionRewound));
    assert!(types.contains(&EventType::FilesRestored));
    let rewinds = w.rewind.rewinds(&w.k.h.owner, &w.session.id).await.unwrap();
    assert_eq!(rewinds.len(), 1);
    assert_eq!(rewinds[0].status, RewindStatus::Completed);

    // Rewinding before the first turn restores the original bytes.
    let mut r = w.req(t1, RewindMode::Code);
    r.boundary = RewindBoundary::Before;
    let out = w.rewind.rewind(&w.k.h.owner, r).await.unwrap();
    assert!(out.applied);
    assert_eq!(w.bytes("keep.txt").unwrap(), b"original\n");
    assert_eq!(out.prompt.as_deref(), Some("one"));
}

#[tokio::test]
async fn a_file_over_the_cap_is_not_restorable() {
    let w = World::with_policy(SnapshotPolicy {
        max_file_bytes: 8,
        ..SnapshotPolicy::default()
    })
    .await;
    w.files.put(w.root(), "big.bin", b"0123456789abcdef", 0o644);
    let t1 = w.turn("one").await;
    let t2 = w.turn("two").await;
    w.tool_writes(t2, "big.bin", Some(b"small")).await;
    let rows = w.repo.list_snapshots(&w.session.id).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert!(
        rows[0]
            .not_restorable_reason()
            .unwrap()
            .contains("8-byte snapshot cap")
    );
    assert_eq!(rows[0].snapshot.size, 16);
    assert!(w.blobs.is_empty());
    let out = w
        .rewind
        .rewind(&w.k.h.owner, w.req(t1, RewindMode::Code))
        .await
        .unwrap();
    assert_eq!(out.files[0].status, FileRestoreStatus::NotRestorable);
    assert_eq!(w.bytes("big.bin").unwrap(), b"small");
    let cps = w
        .rewind
        .checkpoints(&w.k.h.owner, &w.session.id)
        .await
        .unwrap();
    assert_eq!(cps[1].not_restorable, 1);
}

#[tokio::test]
async fn retention_prunes_the_oldest_turns_with_a_durable_record() {
    let w = World::with_policy(SnapshotPolicy {
        keep_turns: 2,
        ..SnapshotPolicy::default()
    })
    .await;
    let mut turns = Vec::new();
    for i in 0..4u8 {
        let t = w.turn(&format!("t{i}")).await;
        w.tool_writes(t, "f.txt", Some(&[b'a' + i])).await;
        turns.push(t);
    }
    let rows = w.repo.list_snapshots(&w.session.id).await.unwrap();
    let pruned: Vec<_> = rows.iter().filter(|r| r.pruned).collect();
    assert_eq!(pruned.len(), 2, "the two oldest turns are pruned");
    assert!(
        pruned
            .iter()
            .all(|r| r.snapshot.turn_id == turns[0] || r.snapshot.turn_id == turns[1])
    );
    assert!(
        w.event_types()
            .iter()
            .filter(|t| **t == EventType::SnapshotPruned)
            .count()
            >= 1
    );
    // A rewind past the pruned turns reports them as not restorable.
    let out = w
        .rewind
        .rewind(&w.k.h.owner, w.req(turns[0], RewindMode::Code))
        .await
        .unwrap();
    assert_eq!(out.files[0].status, FileRestoreStatus::NotRestorable);

    // Byte budget: the newest turn is always kept.
    let w = World::with_policy(SnapshotPolicy {
        max_session_bytes: 10,
        ..SnapshotPolicy::default()
    })
    .await;
    w.files.put(w.root(), "a", b"12345678", 0o644);
    let t1 = w.turn("one").await;
    w.tool_writes(t1, "a", Some(b"abcdefgh")).await;
    let t2 = w.turn("two").await;
    w.tool_writes(t2, "a", Some(b"ABCDEFGH")).await;
    let rows = w.repo.list_snapshots(&w.session.id).await.unwrap();
    assert!(rows[0].pruned);
    assert!(!rows[1].pruned);
    assert_eq!(w.blobs.len(), 1, "the pruned blob was deleted");
}

#[tokio::test]
async fn external_modification_is_a_conflict_unless_forced() {
    let w = World::new().await;
    w.files.put(w.root(), "a.txt", b"v0", 0o644);
    let t1 = w.turn("one").await;
    let t2 = w.turn("two").await;
    w.tool_writes(t2, "a.txt", Some(b"v1")).await;
    // Someone edits the file outside Craft.
    w.files.put(w.root(), "a.txt", b"edited by hand", 0o644);

    let out = w
        .rewind
        .rewind(&w.k.h.owner, w.req(t1, RewindMode::Code))
        .await
        .unwrap();
    assert!(!out.applied);
    assert_eq!(out.conflicts, 1);
    assert_eq!(out.files[0].status, FileRestoreStatus::Conflict);
    assert_eq!(w.bytes("a.txt").unwrap(), b"edited by hand");
    assert!(!w.event_types().contains(&EventType::SessionRewound));

    let mut forced = w.req(t1, RewindMode::Code);
    forced.force = true;
    let out = w.rewind.rewind(&w.k.h.owner, forced).await.unwrap();
    assert!(out.applied);
    assert_eq!(w.bytes("a.txt").unwrap(), b"v0");
}

#[tokio::test]
async fn a_symlink_at_the_path_is_never_written_even_when_forced() {
    let w = World::new().await;
    w.files.put(w.root(), "a.txt", b"v0", 0o644);
    let t1 = w.turn("one").await;
    let t2 = w.turn("two").await;
    w.tool_writes(t2, "a.txt", Some(b"v1")).await;
    w.files.put_entry(
        w.root(),
        "a.txt",
        MemoryEntry::Symlink {
            target: "/etc/passwd".to_owned(),
        },
    );
    let mut r = w.req(t1, RewindMode::Code);
    r.force = true;
    let out = w.rewind.rewind(&w.k.h.owner, r).await.unwrap();
    assert_eq!(out.files[0].status, FileRestoreStatus::Blocked);
    assert!(matches!(
        w.files.get(w.root(), "a.txt"),
        Some(MemoryEntry::Symlink { .. })
    ));
}

#[tokio::test]
async fn conversation_only_rewind_forks_and_leaves_files_alone() {
    let w = World::new().await;
    let t1 = w.turn("one").await;
    w.tool_writes(t1, "a.txt", Some(b"v1")).await;
    let t2 = w.turn("two").await;
    w.tool_writes(t2, "a.txt", Some(b"v2")).await;

    let out = w
        .rewind
        .rewind(&w.k.h.owner, w.req(t1, RewindMode::Conversation))
        .await
        .unwrap();
    assert!(out.applied);
    assert!(out.files.is_empty());
    assert_eq!(w.bytes("a.txt").unwrap(), b"v2");
    let fork = out.forked_session_id.unwrap();
    let forked = SessionRepo::get(&w.k.h.store, &fork).await.unwrap().value;
    let lineage = &forked.metadata["forked_from"];
    assert_eq!(lineage["session_id"], w.session.id.to_string());
    assert_eq!(lineage["fork_point"]["type"], "turn");
    assert!(lineage.get("exclusive").is_none());
    // The source keeps its history.
    let src = w.k.session_ref(w.session.id).await;
    assert_eq!(src.id, w.session.id);
    assert!(w.event_types().contains(&EventType::SessionRewound));
    assert!(!w.event_types().contains(&EventType::FilesRestored));

    // Boundary `before`: the fork excludes the target turn.
    let mut r = w.req(t2, RewindMode::Both);
    r.boundary = RewindBoundary::Before;
    let out = w.rewind.rewind(&w.k.h.owner, r).await.unwrap();
    assert_eq!(w.bytes("a.txt").unwrap(), b"v1");
    let forked = SessionRepo::get(&w.k.h.store, &out.forked_session_id.unwrap())
        .await
        .unwrap()
        .value;
    assert_eq!(forked.metadata["forked_from"]["exclusive"], true);
    assert_eq!(out.prompt.as_deref(), Some("two"));
}

#[tokio::test]
async fn both_modes_restore_files_and_fork() {
    let w = World::new().await;
    let t1 = w.turn("one").await;
    let t2 = w.turn("two").await;
    w.tool_writes(t2, "x.txt", Some(b"new")).await;
    let out = w
        .rewind
        .rewind(&w.k.h.owner, w.req(t1, RewindMode::Both))
        .await
        .unwrap();
    assert!(out.applied);
    assert!(out.forked_session_id.is_some());
    assert_eq!(w.bytes("x.txt"), None);
}

#[tokio::test]
async fn rewind_while_a_turn_runs_is_refused() {
    let w = World::new().await;
    let t1 = w.turn("one").await;
    let (_rt, token) = w.k.runtime_for(&w.session).await;
    let now = craft_domain::clock::Clock::now(w.k.h.clock.as_ref());
    TurnRepo::acquire_turn_lease(&w.k.h.store, &t1, &token, now)
        .await
        .unwrap();
    let err = w
        .rewind
        .rewind(&w.k.h.owner, w.req(t1, RewindMode::Code))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::SessionConflict);
    // A dry run is allowed.
    let mut dry = w.req(t1, RewindMode::Code);
    dry.dry_run = true;
    let out = w.rewind.rewind(&w.k.h.owner, dry).await.unwrap();
    assert!(!out.applied);
}

#[tokio::test]
async fn shell_turns_are_flagged() {
    let w = World::new().await;
    let t1 = w.turn("one").await;
    let t2 = w.turn("two").await;
    w.shell(t2).await;
    let cps = w
        .rewind
        .checkpoints(&w.k.h.owner, &w.session.id)
        .await
        .unwrap();
    assert_eq!(cps.len(), 2);
    assert!(!cps[0].shell_caveat);
    assert!(cps[1].shell_caveat);
    assert_eq!(cps[1].prompt.as_deref(), Some("two"));
    let mut dry = w.req(t1, RewindMode::Code);
    dry.dry_run = true;
    let out = w.rewind.rewind(&w.k.h.owner, dry).await.unwrap();
    assert!(out.shell_caveat);
}

#[tokio::test]
async fn files_changed_reports_net_changes() {
    let w = World::new().await;
    w.files.put(w.root(), "m.txt", b"0", 0o644);
    w.files.put(w.root(), "d.txt", b"0", 0o644);
    let t1 = w.turn("one").await;
    w.tool_writes(t1, "m.txt", Some(b"1")).await;
    w.tool_writes(t1, "c.txt", Some(b"1")).await;
    let t2 = w.turn("two").await;
    w.tool_writes(t2, "d.txt", None).await;
    let (all, shell) = w
        .rewind
        .files_changed(&w.k.h.owner, &w.session.id, None)
        .await
        .unwrap();
    assert!(!shell);
    let kinds: Vec<_> = all.iter().map(|f| (f.path.as_str(), f.change)).collect();
    assert_eq!(
        kinds,
        vec![
            ("c.txt", FileChangeKind::Created),
            ("d.txt", FileChangeKind::Deleted),
            ("m.txt", FileChangeKind::Modified),
        ]
    );
    let (one, _) = w
        .rewind
        .files_changed(&w.k.h.owner, &w.session.id, Some(&t2))
        .await
        .unwrap();
    assert_eq!(one.len(), 1);
    let cps = w
        .rewind
        .checkpoints(&w.k.h.owner, &w.session.id)
        .await
        .unwrap();
    assert_eq!(cps[0].files_changed, 2);
    assert_eq!(cps[0].files_created, 1);
    assert_eq!(cps[1].files_deleted, 1);
}

#[tokio::test]
async fn outsiders_cannot_list_or_rewind() {
    let w = World::new().await;
    let t1 = w.turn("one").await;
    let stranger = w.k.h.stranger();
    assert_eq!(
        w.rewind
            .checkpoints(&stranger, &w.session.id)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    assert_eq!(
        w.rewind
            .rewind(&stranger, w.req(t1, RewindMode::Code))
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    let observer =
        w.k.h
            .member(&w.session, craft_domain::authz::AccessLevel::Observer);
    assert_eq!(
        w.rewind
            .rewind(&observer, w.req(t1, RewindMode::Code))
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Authorization
    );
}

#[tokio::test]
async fn paths_outside_the_workspace_or_under_git_are_not_restorable() {
    let w = World::new().await;
    let t1 = w.turn("one").await;
    let m = w.mutation(
        t1,
        FileEffect::Paths(vec![
            PathBuf::from("/etc/passwd"),
            PathBuf::from(ROOT).join(".git/config"),
        ]),
    );
    w.recorder.before_mutation(&m).await;
    let rows = w.repo.list_snapshots(&w.session.id).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].not_restorable_reason(),
        Some("outside the workspace root")
    );
    assert_eq!(
        rows[1].not_restorable_reason(),
        Some("ignored by the snapshot policy")
    );
}
