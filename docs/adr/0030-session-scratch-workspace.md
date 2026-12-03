# ADR 0030: Session scratch workspace

* Status: accepted
* Date: 2026-12-03
* Context: Claude Code parity (session scratchpad); PRD 01 §16 (permissions),
  §21 (security); ADR 0004 (execution supervision), ADR 0007 (crate
  boundaries), ADR 0018 (worker processes), ADR 0021 (checkpoints).
* Numbering: 0016-0024 are taken on `main` and the open branches; 0030 was
  chosen to stay clear of work in flight.

## Context

An agent needs somewhere to put helper scripts, temporary files and
intermediate results. Without a designated place it writes them into the
user's project (noise in `git status`, risk of committing them) or into a
shared `/tmp` (collisions between sessions, world-readable leftovers).

Claude Code gives each session a scratchpad directory: the system prompt names
its absolute path and tells the model to use it instead of `/tmp` or the
project; it is usable without permission prompts; it is isolated per session;
it may be cleared.

Craft had no such concept. Every path a tool touches is bounded by the
session's workspace (`craft-tools`), by the directories the local executor
serves (`WorkspaceExecutor`, recorded workspaces only) and by the permission
engine, which asks about anything outside the workspace root.

## Decision

### 1. Ownership and location

The **control plane owns** the scratch workspace: it decides where it lives,
creates it, reports it to clients and removes it. The execution plane only
uses it.

Each session has one directory:

```text
<state_dir>/scratch/<session-id>/        e.g. ~/.local/state/craft/scratch/ses_0192…/
```

* `<state_dir>/scratch` is `CraftPaths::scratch_root()`. The state directory
  is the right XDG class: the content must survive a restart but is
  disposable. The runtime directory is not used (it is a size-limited tmpfs
  that is cleared at logout) and neither is `/tmp` (shared, cleaned by the
  system at arbitrary times).
* The directory name is the session id and nothing else. A session id is a
  random identifier, not a credential; no user, project or host name appears
  in the path.
* The root and every session directory are created with mode `0700` (the
  mode is re-asserted when an existing directory is reused).
* **Creation is lazy and idempotent: at turn admission.** The same decorator
  that admits the recorded workspace to the executor before a turn runs
  (`AdmittingRunner`) creates the session's scratch directory and admits it to
  the executor. This is one choke point for every kind of session (root,
  child, fork, clone, background wake-up, replay) on the host that executes
  the turn, and it repairs a directory that was removed while the session was
  idle. A session that never runs a turn never gets a directory.
* **Durability.** The directory is plain files under the state directory, so
  it survives a daemon restart and a worker crash. No database row describes
  it: the path is a pure function of the scratch root and the session id, so
  there is nothing to migrate and nothing that can disagree with the file
  system. (No migration is added.)

### 2. Workers

* The in-process worker and `craft-worker` processes run on the daemon's host.
  The daemon hands its scratch root to a worker process in `WorkerSettings`
  (`scratch_root`, an additive field); the worker computes the same path, so
  the daemon keeps owning the lifecycle (delete, sweep).
* A worker on another host (not shipped yet) must keep the directory on **its
  own** host, under its own state directory, because that is where the tools
  run. The model learns the path from the context contributor, which runs with
  the turn on the worker, so it is always the path that is valid for the
  tools. Until such a worker reports its scratch root to the control plane,
  `Session.scratch_dir` would name the daemon host's path; this is recorded as
  a limitation of that future deployment.
* The container and remote **executors** are unaffected: scratch is a
  local-executor feature. A session whose workspace runs on another executor
  gets no scratch section in its prompt and no pre-approval.

### 3. Model awareness

A context contributor (`ScratchWorkspace`, `craft-runtime`) adds a short,
operator-authored section to the system prompt of every turn: the absolute
path and the rules (use it for temporary files, intermediate results and
helper scripts instead of `/tmp` or the project; it is private to the session;
it may be cleared, so anything the user should keep belongs in the project).
The section is rendered as craft-authored context, not as user-authored
untrusted context.

### 4. Permissions: policy source `scratch`

The pre-approval is decided by the **policy engine**, not by a tool, so it is
explained and audited like every other decision (`ReasonKind::Scratch`; the
durable `permission.evaluated` event records the reason kind, `Scratch`).

The tool layer supplies facts, the engine decides:

* `craft-tools` resolves the target **canonically** (symlinks expanded
  component by component, as the executor's path guard does) and, when the
  result lies inside the session's own scratch directory, attaches a
  `ScratchScope` to the `PermissionRequest`: `Path { dir }` for a file tool,
  `Command { dir, cwd }` for a shell command whose working directory is
  inside. The scope takes part in the permit fingerprint. The canonical
  resolution is the *proof* that the target is inside; the directories the
  scope then carries are spelled the way the request's target is spelled
  (the configured root, not its canonical form), because the engine compares
  them lexically with that target. A state directory reached through a
  symlink therefore works, and a target that only *looks* inside never gets
  a scope in the first place.
* The engine applies the scope **after policy resolution and before the
  permission mode**. It only turns an `Ask` into an `Allow`, and only when the
  `Ask` came from the default policy (or from the outside-the-workspace rule):

  | Request | Pre-approved when |
  |---|---|
  | `FilesystemRead`, `FilesystemWrite` | the scope is `Path` |
  | `ShellExecution` | the scope is `Command`, shell pre-approval is on, the line has no tokenizer hazard, and every word of every sub-command that names a path stays lexically inside the scratch directory (relative words resolve against the working directory); words with a URL scheme or `~` do not qualify |

* Consequences, each covered by a test:
  * a **`Deny` rule always wins** (the scope never touches a `Deny`);
  * an **explicit `Ask` rule is honoured** (operator guard rail, as with
    `accept_edits`);
  * the **permission mode is applied afterwards**: `plan` still denies writes
    and commands in scratch; reads stay allowed;
  * **another session's scratch directory is not covered**: the scope is
    built only for the calling session's directory, so such a path is an
    ordinary path outside the workspace (`Ask`);
  * a symlink inside scratch that points outside resolves outside and gets no
    scope; `..` traversal is resolved before the check.

Shell pre-approval is a convenience boundary, **not a sandbox**. A script the
model wrote into scratch and then runs executes with the executor's rights and
can reach outside the directory; the lexical argument check only keeps
ordinary commands (`rm`, `cp`, `cat`) from naming outside paths unprompted.
`[scratch] auto_approve = "files"` keeps the prompt for every command;
`"off"` removes the pre-approval entirely. Hosts that need isolation use the
container executor.

**Decided (owner, 2026-12-03):** the default stays
`auto_approve = "files_and_shell"`. Commands run from the scratch directory
are pre-approved and run with the daemon user's full rights; this is an
accepted trade-off, not an open question.

### 5. Session equivalence

Every session gets the same treatment. A child session (subagent) has **its
own** directory, keyed by its own session id, with the same pre-approval; it
is never narrowed relative to its parent and it does not inherit or share the
parent's directory. A parent can hand a file to a child by naming its absolute
path; the child's access to it then follows the ordinary rules. Forks and
clones start with an empty directory (nothing is copied).

### 6. Lifecycle

* **Delete**: `session.delete` removes the directory right after the
  tombstone is committed (best effort; a failure is logged and left to the
  sweep).
* **Archive**: archiving is reversible, so it does not remove anything at
  once. The sweep treats an archived session's directory as an orphan once it
  is older than the retention period. A later unarchive finds an empty
  directory at the next turn.
* **Sweep**: a supervised daemon task runs at start and every
  `sweep_interval_seconds`. It lists the direct children of the scratch root
  and removes a child only when all of these hold: its name parses as a
  session id; it is a real directory (not a symlink); the session does not
  exist or is archived; nothing in it was modified within
  `orphan_retention_hours` (default 168). It never follows symlinks and never
  touches anything outside the scratch root. Entries with other names are
  left alone and logged once.
* **Size**: there is no hard quota (a quota cannot be enforced against shell
  commands without a sandbox). The sweep measures each directory and logs a
  warning above `warn_bytes` (default 1 GiB). File tools keep their own
  per-file limits.

### 7. Configuration

```toml
[scratch]
enabled = true
auto_approve = "files_and_shell"   # "files_and_shell" | "files" | "off"
orphan_retention_hours = 168       # 1..=8760
sweep_interval_seconds = 3600      # 60..=86400
warn_bytes = 1073741824            # 0 disables the warning
```

The section is daemon-level only: project and workspace configuration files
cannot set it (it is not in the repository-layer allow-list).

### 8. Exposure

`Session.scratch_dir` (optional string) is added to the session DTO returned
by `session.get`, `session.create` and the other session-returning methods.
It is absent when scratch is disabled or the server predates it. The field is
additive; no method or event is added.

### 9. Outside a project

Craft has no session without a workspace, and a workspace is any directory:
`craft -p` registers the current directory as a `local_directory` workspace
when none covers it, whether or not it is a git repository. Such a session
gets its scratch directory like any other, because scratch depends only on the
session id. The TUI does not register the current directory by itself yet.

## Crate ownership

| Concern | Crate |
|---|---|
| `scratch_root()`, `[scratch]` config | `craft-config` |
| `ScratchScope`, `ReasonKind::Scratch`, the decision | `craft-permissions` |
| `ScratchDirs` (path layout, canonical containment), building the scope | `craft-tools` |
| `ScratchWorkspace` context contributor | `craft-runtime` |
| `ScratchSpace` port (path, removal), `session.delete` hook | `craft-application` |
| directory creation, executor admission, sweep, composition | `craft-daemon` |
| `Session.scratch_dir` | `craft-protocol`, `craft-server` |

## Security review (CLAUDE.md §12)

| Risk | Treatment |
|---|---|
| Path traversal | targets are normalised and resolved canonically before the containment check; the executor's path guard checks again at open time |
| Symlink escape | canonical resolution expands every symlink, including dangling ones; a link out of scratch loses the scope and is refused by the executor unless it lands in the workspace |
| Other sessions' data | the scope is built only for the caller's own directory; directories are `0700` |
| Approval bypass | only `Ask` from the default policy is converted; `Deny`, explicit `Ask` rules and `plan` mode are untouched; prompt text cannot grant anything |
| Arbitrary code | a script run from scratch is not confined; documented, switchable with `auto_approve` |
| Secrets | none in the path; tool output redaction is unchanged; sensitive-path rules of the executor apply inside scratch too |
| Resource exhaustion | per-file tool limits, size warning, retention sweep; no hard quota |
| Destructive cleanup | removal is by session id under the scratch root only, never through symlinks |
| Untrusted repository config | `[scratch]` cannot be set by project or workspace files |

## Consequences

* The local executor serves one more root per session that has run a turn in
  this daemon incarnation; the root is dropped when the session is deleted.
* Checkpoints (ADR 0021) do not snapshot scratch files: they are outside the
  workspace, and rewind leaves scratch untouched.
* A scratch directory can outlive its usefulness by up to the retention
  period after its session is archived or lost.

## Alternatives considered

* **A directory inside the workspace** (`.craft/scratch`): pollutes the
  project and `git status`, which is what the feature is meant to avoid.
* **A configured `Allow` path rule per session**: needs a policy row per
  session, shows up as a user grant, and cannot express the shell conditions.
* **Create at `session.create`**: misses child sessions, forks and sessions
  created by an earlier version, and creates directories for sessions that
  never run.
* **A database column for the path**: redundant with the session id and one
  more thing to migrate.
