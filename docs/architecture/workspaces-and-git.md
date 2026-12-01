# Workspaces and git

> Implemented by the `craft-git` crate. Related: `execution-architecture.md` section 5,
> `component-boundaries.md`, ADR 0004 and 0007; PRD 15.3, 15.4, 29 (AC-020), 34.7;
> CLAUDE 12 (security).

`craft-git` owns everything that touches git: repository inspection, worktree lifecycle,
the workspace manager (clone, init, branch, worktree, cleanup, snapshot, restore) and the
hardening that makes those operations safe on **untrusted repositories**. It depends only on
`craft-domain` (it produces `craft_domain::entities::Workspace` values). It deliberately does
not depend on `craft-execution`; the seam below lets the runtime route git through the
`Executor` later without changing this crate's logic.

## 1. Layers

```mermaid
flowchart TB
    WM["WorkspaceManager (clone, init, worktree workspaces, cleanup, snapshot, restore)"]
    WT["WorktreeManager (create, list, inspect, remove, prune, locks)"]
    REPO["GitRepo (discover, status, diff, log, branches, add, commit, snapshots)"]
    CLIENT["GitClient (hardened argv, config scan, lock retry, cancellation)"]
    RUNNER["GitCommandRunner (trait, argv-only)"]
    LOCAL["LocalGitRunner (tokio::process, sanitised env)"]
    EXEC["Executor-backed runner (future, in craft-runtime/craft-execution)"]
    WM --> WT --> REPO --> CLIENT --> RUNNER
    WM --> REPO
    RUNNER --> LOCAL
    RUNNER -.-> EXEC
```

* **`GitCommandRunner`** is the only place a process is started. A `GitInvocation` carries
  `cwd`, `args` (argv; never a shell string), environment overrides, `timeout`, optional
  `stdin`, `max_output` and a `CancellationToken`. A non-zero exit is returned as data, not an
  error, because several git commands answer through their exit status.
* **`LocalGitRunner`** spawns the host `git` with an **allow-listed** environment (section 4),
  its own process group (killed on timeout/cancel on unix), bounded and fully drained output.
* **`GitClient`** wraps a runner and prepends the hardening options to every command. Anything
  that implements `GitCommandRunner` gets identical hardening because it lives in the argv.
  The environment rules in `sanitized_env` are part of the runner contract and must be honoured
  by other runners too.
* **`GitRepo`**, **`WorktreeManager`**, **`WorkspaceManager`** are the typed operations.

Cancellation: `GitClient::with_cancel(token)` and `GitRepo::with_cancel(token)` bind a token;
cancelling it kills in-flight git processes and yields `GitError::Cancelled`. A timeout yields
`GitError::Timeout`. A killed git process can leave a stale `*.lock` file (git cannot clean up after SIGKILL); the
next command then fails with a lock error that names the file, and the caller decides whether
to remove it. craft-git never deletes lock files on its own.

## 2. Workspace kinds and layout

| `WorkspaceKind` | Produced by | Notes |
|---|---|---|
| `LocalDirectory` | `from_directory`, `init_directory`, `clone_repository` | If inside a repository, `repository_root` and `git_branch` are recorded. A plain (main) checkout is a `LocalDirectory`. |
| `GitWorktree` | `create_worktree_workspace`, `restore(NewWorktree)`, `from_directory` on a linked worktree | `repository_root`, `git_branch`, `git_worktree_id` set; `Workspace::validate` holds. |
| `ContainerMount`, `RemoteFs`, `Cloud` | not produced here | `cleanup` refuses them (`NotManaged`). |

Managed paths (all canonicalised, all validated to stay under their root):

```text
<clone_root>/<repo-stem>-<10 hex>/                 managed clones
<worktrees_root>/<project>/<worktree-id>/          managed worktrees
<repo>/.git/refs/craft/snapshots/<snapshot-id>     snapshot refs (shared by all worktrees)
```

`project` and `worktree-id` are single path segments matching `[A-Za-z0-9._-]{1,64}`, not
starting with `.` or `-`. The project directory must be a real directory, not a symlink, whose
canonical parent is the root (a symlinked project directory is `PathEscape`). Worktree ids are
generated (`wt-<12 hex>`) unless the caller supplies one; an existing target is
`WorktreeExists`. Removal accepts only canonical paths strictly inside the root that are
registered worktrees and not the main worktree.

Each worktree has its own `HEAD`, index and working files and shares the object database.
Therefore uncommitted changes in one worktree are invisible to the others (AC-020). The
architecture rule "one session per worktree writer" is enforced by git itself: a branch can be
checked out in one worktree only (`BranchCheckedOut`).

## 3. Operations

| Area | Operations |
|---|---|
| Detection | `GitRepo::discover` (walks up), `open` (must be the root), `init`; handles normal, bare, linked worktree, submodule (`RepoKind`) |
| Status | `status` parses `git status --porcelain=v2 -z --branch`: branch/upstream/ahead/behind, staged, unstaged, untracked, renamed (with original path and score), conflicted, ignored, submodule state. Paths are exact bytes on unix (newlines, quotes, invalid UTF-8 survive). |
| Diff | `diff` returns per-file `--numstat` statistics and unified text capped at `max_bytes` (staged, unstaged, against a revision, between revisions, per path). External diff and textconv are never run. |
| Changed files | `changed_files(Head | Commit(base))`: tracked changes against the baseline plus untracked, non-ignored files |
| History | `log`, `commit_info`, `show`, `rev_parse`, `head`, `current_branch`, `branches` |
| Mutation | `add`, `add_all`, `create_branch`, `commit` |
| Worktrees | `WorktreeManager::{create, list, inspect, remove, prune}` |
| Workspaces | `WorkspaceManager::{from_directory, init_directory, clone_repository, create_branch, create_worktree_workspace, cleanup, snapshot, restore}` |

`commit` takes a `CommitRequest { message, scope, author, no_verify }`. `scope` is `Staged`
(default), `All` (`git add -A`, then commit) or `Paths` (stage those paths and commit only
them, leaving other staged changes staged). It returns `NothingToCommit` when nothing would be
committed, never signs, and passes `--no-verify` only when the request sets it. The message
goes through stdin (`-F -`), not argv. The committer comes from `GitOptions::identity` (or git
configuration); `author` overrides the author only.

All pathspecs are literal (`--literal-pathspecs`) and follow `--`. Absolute paths must be inside
the repository; `..` is `PathEscape`. Non-UTF-8 path arguments are rejected (`InvalidPath`).

## 4. Threat model: untrusted repositories

A repository we did not create (a clone, a directory the user points us at, a model-written
`.git/config`) can make **ordinary read-only git commands execute programs**. craft-git treats
repository-local configuration, hooks, attributes and URLs as attacker controlled.

| Vector | Triggered by | Mitigation |
|---|---|---|
| `core.fsmonitor` | `status`, `diff`, `add`, ... | `-c core.fsmonitor=false` on every command |
| Hooks (`.git/hooks`, repo `core.hooksPath`) | `commit`, `checkout`, `worktree add`, ref updates (`reference-transaction`), `gc --auto` | `-c core.hooksPath=/dev/null` (null device) unless `HookPolicy::Repository`; `gc.auto=0`, `maintenance.auto=false` |
| Clean/smudge/process filters (`filter.<n>.*` + `.gitattributes`) | `status`, `add`, `diff`, checkout | Per command, the effective config is listed (`git config --list --name-only`, which executes nothing) and every `filter.<n>.clean/smudge/process` is overridden to empty and `required=false` |
| textconv, external diff (`diff.<n>.textconv/command`, `diff.external`, `GIT_EXTERNAL_DIFF`) | `diff`, `show`, `log -p` | `--no-ext-diff --no-textconv` on every patch-producing command, plus the dynamic override |
| Merge drivers, `remote.<n>.uploadpack/receivepack/vcs/proxy`, `trailer.*.command` | merges, fetches | Dynamic overrides (never invoked by craft-git, neutralised anyway) |
| `core.sshCommand`, `GIT_SSH_COMMAND` | ssh transports | Fixed `ssh -o BatchMode=yes` via config and environment |
| `core.pager`, `core.editor`, `sequence.editor`, `core.askPass` | any | Overridden; `--no-pager`; `GIT_PAGER=cat`, `GIT_EDITOR=true` |
| Credential helpers (`credential.*.helper`) | network operations | `credential.helper=` resets the list; optional explicit `GitOptions::credential_helper`; `GIT_TERMINAL_PROMPT=0` |
| GPG (`commit.gpgsign`, `gpg.program`, `log.showSignature`) | `commit`, `log` | `commit.gpgSign=false`, `--no-gpg-sign`, `log.showSignature=false`, `--no-show-signature` |
| Transports `ext::`, `fd::`, other helpers | `clone`, `fetch` | `UrlPolicy` rejects `<helper>::` syntax before git starts; `-c protocol.ext.allow=never`; `GIT_ALLOW_PROTOCOL=https:ssh:file` |
| Submodules | `clone`, `checkout` | `--no-recurse-submodules`, `submodule.recurse=false`, `fetch.recurseSubmodules=false`; `-c` overrides propagate to child git processes via `GIT_CONFIG_PARAMETERS` |
| Inherited environment (`GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, `GIT_CONFIG_*`, `GIT_EXEC_PATH`, `GIT_SSH_COMMAND`, `LD_PRELOAD`, secrets) | all | Environment is **allow-listed** (`PATH`, `HOME`, `USER`, temp dirs, proxies, `SSH_AUTH_SOCK`, CA bundle paths); invocation overrides limited to identity and `GIT_INDEX_FILE`; fixed hardening variables applied last and not overridable |
| Replace refs rewriting history | all | `GIT_NO_REPLACE_OBJECTS=1` |
| Optional locks racing with other git processes | `status` | `GIT_OPTIONAL_LOCKS=0` |
| Dubious ownership (`safe.directory`) | any | Never auto-trusted; surfaces as `UnsafeRepository`; explicit `GitOptions::safe_directories` adds `safe.directory` on the command line |
| Flag injection | argv | Branch names and revisions are validated (no leading `-`, no whitespace/control, ref-format rules); paths follow `--` and are literal; commit messages go via stdin |
| Credentials in URLs/logs | clone, errors | `UrlPolicy` rejects `user:pass@` and token-as-username for http(s); stderr and URLs are redacted and truncated before they enter `GitError` |
| Path traversal / symlinks | worktree and clone paths | Segment validation, canonicalisation, containment checks, symlinked project directories rejected |
| Executable config with an unrepresentable name (e.g. `[filter "a=b"]`) | any | The operation is refused (`Unsupported`) rather than run with the entry active |
| Hostile snapshot refs/messages | restore | Metadata parsed from `refs/craft/snapshots/*` is validated (hex object ids, valid branch) |

`RepoTrust::Trusted` skips only the per-command config scan; the static hardening always
applies. Tests (`tests/hostile_repo.rs`) plant a fsmonitor program, filters, textconv and
external diff drivers, a gpg program, hooks (default path and `core.hooksPath`) and a pager,
prove with a control run that plain `git` executes them, and assert that none of them run
through craft-git.

**What this does not protect:** commands the agent runs in a workspace through the shell tool
use whatever git the user's PATH provides with no hardening, and the local executor is not a
sandbox. A repository that the agent clones and then *builds or tests* executes arbitrary
code regardless of anything in this crate. Use a container executor for isolation.

## 5. Destructive-operation policy

Nothing destructive happens implicitly. Operations that can discard data take a
`&DestructiveOk` token, minted by the runtime only after a permission approval; each use is
logged at `warn`.

| Operation | Guard |
|---|---|
| `reset --hard` (`GitRepo::reset_hard`) | `DestructiveOk` |
| Branch deletion (`delete_branch`, `git branch -D`) | `DestructiveOk` |
| Worktree removal when dirty or locked (`RemoveMode::Force`, `CleanupMode::Force`) | `DestructiveOk`; `RemoveMode::Safe` refuses with `DirtyWorktree` (untracked files count) |
| Deleting a managed clone (`CleanupMode::Force`) | `DestructiveOk`; path must be strictly inside the clone root |
| Snapshot deletion (`delete_snapshot`) | `DestructiveOk` |
| In-place snapshot restore (`RestoreTarget::InPlace`) | `DestructiveOk`; a safety snapshot of the overwritten state is taken first and returned |

Not exposed at all: force push, `clean -fd`, history rewriting, stash drop. Removing a worktree
never deletes its branch.

## 6. Snapshots and restore

A snapshot records `HEAD`, the index and the working tree (including untracked, non-ignored
files unless `include_untracked = false`) **without changing the working state**: no stash
entry, no index rewrite, no file change, no branch change.

1. The real index is copied to a private file inside the git directory
   (`craft-snapshot-<id>.index`) and `GIT_INDEX_FILE` points at the copy.
2. `write-tree` on the copy yields the **index tree** `I`; `git add -A` into the copy and
   `write-tree` yields the **worktree tree** `W`.
3. Two commits mirror `git stash`: an index commit over `I`, and the snapshot commit over `W`
   with parents `[HEAD, index-commit]`. Metadata (`head`, `branch`, `index-tree`, `dirty`) is
   stored as lines in the message.
4. `refs/craft/snapshots/<snapshot-id>` points at the snapshot commit, keeping the objects
   reachable (they survive `git gc --prune=now`; tested). The temporary index is removed.

`SnapshotRecord { id, ref_name, commit, tree, index_tree, head, branch, dirty, created_at }` is
what the control plane persists (the snapshot id is a `craft_domain::ids::SnapshotId`; the
durable record lives in the database, the git ref is the content store).

**Restore** (`WorkspaceManager::restore`):

* `RestoreTarget::NewWorktree` (default, safe): creates a new worktree and branch
  (`craft/restore/<snapshot-id>` unless named) at the snapshot's `HEAD`, then
  `read-tree -u --reset <snapshot>` and `read-tree <index-tree>`. The result has exactly the
  original staged / unstaged / untracked split, uncommitted. A half-restored worktree is rolled
  back on failure. If the snapshot was taken on an unborn branch the branch points at the
  snapshot commit itself.
* `RestoreTarget::InPlace(&DestructiveOk)`: takes a safety snapshot of the current state,
  moves `HEAD` to the snapshot's `HEAD` (`reset --soft`) and applies the snapshot. Tracked
  files absent from the snapshot are removed; untracked files that are not in the snapshot are
  left in place. The returned `safety_snapshot` makes the operation reversible.

Limitations: ignored files are not captured; large untracked trees are captured in full
(callers can set `include_untracked = false`); a conflicted index is snapshotted as if
resolved to the working-tree content (the index tree falls back to `W`).

## 7. Concurrency

* `WorktreeManager::create` serialises per target path **and** per repository (async mutexes
  keyed by path in one manager) so concurrent creation of the same id or branch has exactly one
  winner (`WorktreeExists` / `BranchExists`) and distinct worktrees are created without lock
  errors.
* Across processes (or managers), git's own `*.lock` contention (`index.lock`,
  `packed-refs.lock`, ...) is retried by `GitClient` with a bounded backoff; a command that
  failed because a lock existed did not run, so the retry is safe.
* Handles hold no resources; cloning a `GitRepo`/`GitClient` is cheap.

## 8. Errors

`GitError` is typed: `NotARepo`, `UnsafeRepository`, `DirtyWorktree`, `BranchExists`,
`BranchCheckedOut`, `InvalidRef`, `RevisionNotFound`, `CommandFailed { command, code, stderr }`
(subcommand name only; stderr redacted and truncated to 4 KiB), `Timeout`, `Cancelled`,
`PathEscape`, `InvalidPath`, `UnsafeUrl`, `UnsafeEnv`, `NothingToCommit`, `InvalidCommit`,
`WorktreeExists`, `UnknownWorktree`, `NotManaged`, `SnapshotNotFound`, `Parse`, `Io`,
`GitUnavailable`, `Unsupported`.

## 9. Testing

Unit: porcelain v2 parser (golden cases and proptest over arbitrary bytes), plumbing parsers,
URL policy matrix, branch-name validator, environment sanitiser, redaction, hardening tables.
Integration (real `git`, tempdirs only, global git config ignored, identity supplied by the
test; tests print `SKIPPED` and return when git is missing): repository lifecycle and odd file
names, worktree lifecycle, dirty-removal refusal, concurrent creation, AC-020 isolation, clone
from a local bare repository, snapshot/restore round trip, the hostile-repository suite,
`check-ref-format` ground truth, timeout/cancellation (including process-group kill), bounded
output, and a fake runner proving the seam receives hardened argv.

## 10. Known limitations and follow-ups

* No Executor-backed runner yet: the runtime must provide one to run git in containers or on
  remote workers. Until then `craft-git` only runs git on the daemon's host.
* Process-group kill on timeout is best effort (unix, via `kill`); Windows job objects are not
  implemented.
* No remote operations (fetch/push/pull) are exposed; a push API needs credential-helper
  design and an approval category first.
* Hooks, when enabled, are arbitrary code and should be gated as shell execution by the broker.
* `safe.directory` for repositories owned by other users is a policy decision left to the
  caller (`GitOptions::safe_directories`).
