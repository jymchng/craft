# Checkpoints and rewind

Status: implemented (ADR 0018). Claude Code parity rows: `docs/tui/claude-code-parity.md` WP4.

Craft can put the workspace files and the conversation of a session back to the state just after
(or just before) any user turn. Files are restored from **pre-images** the daemon records before
every file-mutating tool call; the conversation is rewound by a **non-destructive fork**. The
whole feature lives in the control plane and is reached through the protocol, so every client
(TUI, SDK, CLI, IDE) gets the same semantics.

## Components

```text
 execution plane                         control plane (daemon)
 ───────────────                         ─────────────────────────────────────────────
 ToolRuntime (craft-tools)               FileSnapshotRecorder (craft-application)
   run_granted                              before_mutation: pre-image ──▶ SnapshotBlobStore
     tool.file_effect(args) ──hook──▶                                   (<data>/snapshots/blobs)
     before_mutation(paths | shell)                        metadata ──▶ FileSnapshotRepo
     tool body (fs_write, fs_edit, ...)                                 (SQLite, migration 0004)
     after_mutation(paths)  ──hook──▶       after_mutation: post-image hash, retention
                                                            └─▶ snapshot.pruned event

 clients ──JSON-RPC──▶ craft-server ──▶ RewindService (craft-application)
   session.rewind                          plan (conflicts) ─▶ WorkspaceFiles (symlink-safe)
   session.checkpoints.list                fork (SessionService) ─▶ lineage-aware ConversationSource
   files.changed                           events: session.rewound, files.restored
```

| Piece | Crate | Notes |
|---|---|---|
| `FileEffect`, `FileMutation`, `FileMutationHook` | `craft-application::ports` | The only seam between the tool runtime and the store. |
| `FileSnapshotRepo`, `SnapshotBlobStore`, `WorkspaceFiles` | `craft-application::ports` | Ports; in-memory doubles under the `memory` feature. |
| `FileSnapshotRecorder`, `RewindService`, `SnapshotPolicy` | `craft-application::services::rewind` | Recording, retention, listing, planning, restoring. |
| `Tool::file_effect` | `craft-tools` | `fs_write`/`fs_edit` report their path; `shell_run`/`shell_bg_start` report `Unrestorable`. Default: no effect. |
| SQLite repository | `craft-storage` (`file_snapshots.rs`, migration 0004) | `file_snapshots`, `file_snapshot_caveats`, `file_rewinds`. |
| `LocalWorkspaceFiles`, `FsSnapshotBlobs` | `craft-daemon::adapters::snapshot_files` | Local file access and blob storage. |
| Composition | `craft-daemon::compose::checkpoints` | Builds the service from `[checkpoints]`, hands the recorder to the tool runtime and the service to the server. |
| Fork lineage | `craft-daemon::adapters::conversation` | A fork's model context includes the source's items up to the fork point. |
| Protocol | `craft-protocol::methods::rewind` | `session.rewind`, `session.checkpoints.list`, `files.changed`. |
| TUI | `craft-tui::screens::rewind` | `/rewind` (aliases `/checkpoint`, `/undo`) and Esc Esc on an empty, idle composer. |

## What is recorded

For every path a file tool is about to change, one `file_snapshots` row:

| Column | Meaning |
|---|---|
| `session_id`, `turn_id`, `tool_execution_id`, `tool_name` | Who changed it. |
| `workspace_root`, `path` | Absolute root, workspace-relative `/`-separated path. |
| `existed_before`, `mode`, `size` | The pre-image's metadata. |
| `blob_sha256` | The pre-image bytes in the blob store (absent when the file did not exist or is not restorable). |
| `not_restorable` | Why the pre-image cannot be restored: over the size cap, binary (policy), not a regular file, through a symlink, outside the workspace, under an ignored directory, unreadable. |
| `post_kind`, `post_sha256` | The state the tool left the path in (for conflict detection). |
| `pruned` | Retention dropped the blob. |

`(tool_execution_id, path)` is unique: a resumed tool call keeps the first pre-image. A shell tool
records a row in `file_snapshot_caveats` instead. Each rewind is a `file_rewinds` row
(`in_progress` → `completed` / `failed`, with a JSON summary).

Recording is **fail-open**: it never fails or delays a tool call beyond the read of the
pre-image; anything that cannot be recorded is simply not restorable.

## Retention

After each recorded mutation the session's live snapshots are grouped by turn (in recording
order). While there are more than `keep_turns` turns, or more than `max_session_bytes` pre-image
bytes (the newest turn is always kept), the oldest turn is pruned: rows are marked `pruned`,
blobs no longer referenced by any live row are deleted, and one durable `snapshot.pruned` event
names the turns, the row count, the bytes released and the limit that triggered it.

## Rewind

`session.rewind { session_id, to_turn_id, mode, boundary = after, force = false, interrupt =
false, dry_run = false }`

1. **Authorize.** `code` and `both` need editor access (they write files); `conversation` needs
   fork access. A per-session lock serialises rewinds.
2. **Idle check.** A running turn (including one waiting for an approval) refuses the rewind
   with `session_conflict`, unless `interrupt: true`: the turn is interrupted and the rewind waits
   up to 10 s for it to stop. Dry runs skip this check.
3. **Plan (code).** Undone turns are those after the target (`after`) or from the target on
   (`before`). For each path they changed: the target state is the pre-image of the earliest
   undone change; the current state is *known* when it equals the post-image of the latest
   change or any pre- or post-image Craft recorded for the path in this session (so a second
   rewind after a first one is not a conflict). The current state decides:

   | Current state | Plan |
   |---|---|
   | equals the target | `unchanged` (a repeated rewind is a no-op) |
   | a known state | `planned` (`rewritten`, `deleted` or `recreated`) |
   | anything else, or no post-image recorded | `conflict` |
   | a symlink or directory | `blocked` (never written, even when forced) |
   | pre-image not restorable | `not_restorable` with the reason |

4. **Refuse or force.** A dry run, or a plan with conflicts and no `force`, returns the plan with
   `applied: false` and changes nothing.
5. **Apply.** A `file_rewinds` row is written `in_progress`. Paths are restored newest change
   first: blobs are verified against their hash, written atomically with their old mode, or the
   file is removed. A failure on one path is reported for that path; the rest continue.
6. **Conversation.** A fork of the session: `session.fork` at the target turn (`after`) or
   `fork_before` (`before`, `metadata.forked_from.exclusive = true`). The source keeps its history.
7. **Record.** `session.rewound` and, for code, `files.restored` are appended to the source
   session; the `file_rewinds` row is finished. The result carries the per-path statuses, the
   fork id, the conflict count, the shell caveat and, for `before`, the target prompt.

A crash during step 5 leaves the `file_rewinds` row `in_progress`; running the same rewind again
finishes the job (already restored paths are `unchanged`).

### Why a fork and not truncation

Events and items are immutable and other clients may be attached to the session; truncating
would rewrite durable history (ADR 0002, 0003). A fork is a new root session whose
`metadata.forked_from` names the source and the fork point. The daemon's conversation source
resolves that lineage: the fork's model context is the source's items up to the fork point
(inclusive for `after`, exclusive for `before`, recursively for forks of forks, renumbered so
ordinals stay strictly increasing) followed by the fork's own items.

## Security

* Paths: only workspace-relative paths of normal components are accepted; absolute paths,
  `..`, `.`, empty segments, backslashes and NUL are rejected (`Constraint`).
* Symlinks: every parent component is checked with `lstat`; a symlink anywhere refuses the
  write. The final component is opened with `O_NOFOLLOW`; writes go to an `O_EXCL` temporary file
  renamed over the target, so a link planted at the target is replaced, never followed. After
  creating missing parents the parent is re-resolved and must lie inside the canonical root.
* `.git` is never snapshotted or restored (default `ignored_dirs`); the store never uses git.
* A restore only writes paths recorded for the session, under the root recorded with them, which
  must equal the session's workspace directory.
* Blobs are owner-only files, verified against their hash on read; a tampered blob fails the
  restore of that path (`failed`), never writes wrong bytes.
* Changes made outside Craft are never overwritten silently (conflicts need `force`).
* Paths and counts appear in events; file content never does.

## Limits

* Shell commands, MCP tools and other processes are not snapshotted; shell turns are flagged.
* Only local workspaces: a remote executor needs its own `WorkspaceFiles` implementation.
* A small race remains between the idle check and the restore (a turn started by another client
  in between); the server serialises rewinds but does not block `turn.start` during one.
* "Summarize from here / up to here" (Claude Code) needs ranged compaction and is not offered.
* The TUI shows a rewound fork's inherited prefix only through the model context; showing it in
  the fork's transcript view is a follow-up.

## Configuration

```toml
[checkpoints]
enabled = true                # install the hook
max_file_bytes = 4194304      # larger pre-images are not restorable
keep_turns = 100              # turns with snapshots kept per session
max_session_bytes = 268435456 # pre-image bytes kept per session
skip_binary = false           # store binary pre-images
ignored_dirs = [".git"]       # never snapshotted
```
