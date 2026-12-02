# ADR 0018: File checkpoints and rewind — a git-free snapshot store owned by the control plane

- Status: Accepted
- Date: 2026-12-02
- Related: PRD 01 §8.6, §34; PRD 04 §10 (checkpoints); ADR 0002, 0003, 0006, 0007, 0011, 0012;
  `docs/architecture/checkpoints-and-rewind.md`, `docs/tui/claude-code-parity.md` (WP4)

## Context

Claude Code lets a user rewind to any earlier prompt and choose to restore the code, the
conversation or both (`/rewind`, Esc Esc; hands-on trial T-EDIT-01). OpenCode does the same with a
staged undo/redo over a shadow git repository; DeepSeek-TUI separates backtrack (conversation)
from restore (files, side-git snapshot). Craft had durable *runtime* checkpoints
(`checkpoint.list/get`) but nothing that could put a file back.

Requirements that shaped the design:

1. Craft is a multi-client daemon: the snapshot store must live in the control plane, survive a
   daemon restart, and be reachable through the protocol, never only from the TUI.
2. Workspaces are not always git repositories, and Craft must never write into the user's `.git`
   (a shadow git repository either needs a separate `GIT_DIR` and index per workspace, or
   pollutes the user's object store and reflog).
3. Storage must be bounded: OpenCode's snapshot store has no retention.
4. Shell commands change files Craft cannot see. Claude Code warns about this; so must Craft.
5. Restoring is a write into the user's workspace and therefore a security boundary (symlinks,
   `..`, files changed by someone else since).

## Decision

### Store

* **Pre-images, not commits.** Before a file-mutating tool body runs, the tool runtime calls a
  single hook (`FileMutationHook::before_mutation`) with the paths the tool reports through
  `Tool::file_effect`. The recorder reads each path's pre-image (existence, mode, size, bytes)
  and stores the bytes as a **content-addressed blob** (SHA-256) under
  `<data>/snapshots/blobs/<aa>/<sha256>` and a `file_snapshots` row (session, turn, tool
  execution, path, mode, existed-before flag, size, blob hash). After the body the hook records
  the **post-image hash** of each path (`after_mutation`). Rows and blobs are written by the
  control plane; the execution plane only announces.
* **Independent of git.** Nothing reads or writes `.git`; non-git workspaces work the same. Paths
  under a directory named `.git` are recorded as not restorable by default policy.
* **First pre-image wins** per (tool execution, path): a resumed tool call does not overwrite the
  original pre-image.
* **Fail-open.** Recording never fails or blocks the tool call. A pre-image that cannot be read or
  stored makes that change not restorable, with a reason.
* **Migration 0004** adds `file_snapshots`, `file_snapshot_caveats` and `file_rewinds`. It is purely
  additive and independent of migrations 0002 and 0003 (other work streams); the version gap is
  deliberate and sqlx applies missing versions in order.

### Bounds and policy (`[checkpoints]`)

| Key | Default | Effect |
|---|---|---|
| `enabled` | `true` | Install the hook. |
| `max_file_bytes` | 4 MiB | Larger pre-images are recorded as *not restorable* with the reason. |
| `keep_turns` | 100 | Snapshots of at most this many turns per session. |
| `max_session_bytes` | 256 MiB | Pre-image bytes per session (the newest turn is always kept). |
| `skip_binary` | `false` | Record binary pre-images as not restorable instead of storing them. |
| `ignored_dirs` | `[".git"]` | Paths below a directory with one of these names are not restorable. |

Retention runs after every recorded mutation: the oldest turns are pruned first, their rows are
marked `pruned`, blobs no longer referenced by a live row are deleted, and a durable
`snapshot.pruned` event records the turns, counts, bytes and reason.

### Shell caveat

Shell tools (`shell_run`, `shell_bg_start`) report `FileEffect::Unrestorable`. The recorder
stores a caveat for the turn; `session.checkpoints.list`, `files.changed`, the rewind result and
`files.restored` carry `shell_caveat`, and the TUI repeats Claude Code's warning. Craft does not
try to diff the workspace around shell commands: it cannot attribute such changes, and a
directory scan per command is unbounded.

### Rewind

`session.rewind { session_id, to_turn_id, mode: code|conversation|both, boundary: after|before,
force, interrupt, dry_run }`.

* **Boundary.** `after` keeps the target turn and undoes every later one (the default); `before`
  undoes the target turn too, which is Claude Code's "restore to the point before you sent this
  message" (the TUI uses it, and the result returns the prompt so a client can refill its
  composer).
* **Code.** For every path changed by an undone turn, the pre-image of its *earliest* undone change
  is written back (or the file removed when it did not exist), processing paths newest change
  first. This is the result of applying every undone pre-image in reverse order, without the
  intermediate writes.
* **Conflicts.** Before touching a path its current hash is compared with the states Craft
  recorded for it: the post-image of its latest change, or any pre- or post-image recorded in the
  session (which covers a state an earlier rewind restored). A state Craft never recorded is a
  conflict: the whole rewind is refused (`applied: false`, conflicts listed) unless
  `force: true`. The cost of this rule: an outside edit that happens to reproduce an earlier
  Craft version of the file is not reported, which is harmless because that content is
  recoverable from the snapshots anyway. A path that
  already equals its target is `unchanged` (so a repeated rewind is idempotent). A path that is
  now a symlink or a directory is **blocked** and never written, even when forced.
* **Conversation.** A non-destructive fork (`session.fork` with a turn fork point, or
  `fork_before` with `exclusive` lineage for boundary `before`). The source keeps its whole
  history, consistent with Craft's durable-history principle (ADR 0002, 0003); truncating the
  source was rejected because events and items are immutable and other clients may be attached.
  The daemon's conversation source resolves fork lineage so the forked session's model context
  contains the source's items up to the fork point.
* **Fenced and durable.** A per-session lock serialises rewinds; a running turn refuses the
  rewind (`session_conflict`) unless `interrupt: true`, which interrupts it and waits (bounded,
  10 s) for the turn to stop. A `file_rewinds` row is written `in_progress` before any file is
  touched and finished as `completed` or `failed` with a summary; `session.rewound` and
  `files.restored` are appended to the source session's event log.

### Workspace boundary

`LocalWorkspaceFiles` accepts only workspace-relative paths of normal components (no absolute
path, `..`, `.`, empty segment, backslash or NUL), canonicalises the root once, refuses any
symlink among the parent components (checked with `lstat`), opens the final component with
`O_NOFOLLOW`, writes through an `O_EXCL` temporary file renamed over the target, and re-checks
that the created parent resolves inside the root.

## Consequences

* Rewind works in any workspace, survives a daemon restart, and is a protocol feature every
  client shares.
* Storage grows with the bytes Craft's file tools touch, bounded per file and per session.
* Changes made by shell commands, MCP tools and other processes are not restorable; they are
  flagged (shell) or simply not tracked (MCP tools without a `file_effect`).
* Restoring over a file changed by someone else needs an explicit `force`.
* Forks inherit context through lineage resolution in the daemon; a transcript reader that
  shows the inherited prefix in the forked session is a client/server follow-up.
* Not yet: "summarize from/up to here" (needs ranged compaction), restoring through a remote
  executor (needs a `WorkspaceFiles` implementation that speaks to the worker).
