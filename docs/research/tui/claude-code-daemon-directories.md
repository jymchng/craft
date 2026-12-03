# Daemon runtime directories: Claude Code parity and craft's design

Status: implemented (integration wave 2.5, 2026-12-03). Parity rows: `docs/tui/claude-code-parity.md` §2.10
("Runtime directory …").

## 0. Sources

The Claude Code facts are **not** repeated here. They come from the study agreed as the reference
for both projects (`docs/research/sxh-exchange.md`):

- **RD**: sxh `docs/cc-parity/research/runtime-dirs.md` (Claude Code 2.1.335, stream RUNDIR-1):
  §2.1–2.4 where the sockets go and how a directory is vetted, §2.4 the refusal messages, §2.6
  stale sockets, §2.8 the protected daemon folder, §4 the **porting specification** (steps 1–13).
- **REQ**: sxh `docs/tui/research/requirements.md`, rows ARCH-12, ARCH-13, ARCH-14 and PERM-20.
- **CAP**: craft's own live captures, branch `worktree-agent-ab4f6cf43c25e4c54`,
  `docs/research/tui/captures/daemon-dirs/` (scenarios A, C, D, `s1-*`). Claude Code tries
  `$XDG_RUNTIME_DIR/cc-socks`, then `/tmp/cc-socks-<uid>`; it refuses a directory another user
  owns, keeps running with messaging off, and prints a banner that names the remedies.

Citations below use `RD §n`, `RD §4.n` (porting step n), `REQ <id>`, `CAP <scenario>`.

## 1. The problem on this machine

- craft runs as uid 1000 with `XDG_RUNTIME_DIR=/run/user/0` (root's, `0700`), inherited through
  `su`. craft used `$XDG_RUNTIME_DIR/craft` without checking who owns it: `/run/user/0/craft`
  cannot even be inspected (`EACCES`), so nothing could start. This is CAP A, the case Claude Code
  warns about.
- Under this account's umask `0002`, files written without an explicit mode are `0664`. The CLI
  rightly refuses a group-writable pid file. The real daemon passes `0600` to `open`, which is safe
  for a new file but not for a leftover one (a mode is not changed by reopening). The tests' fake
  daemon wrote with the umask's mode, so 6 `craft-cli --lib` and 7 `--test daemon` tests failed
  under `0002` and passed under `022`.
- Ownership of the runtime directory was checked late (after the lock was taken) and only for the
  leaf; ancestors and the `XDG_RUNTIME_DIR` base were not looked at.

## 2. Design

### 2.1 Who owns what

The **daemon owns the runtime directory**: it chooses it, creates it, vets it, and holds the lock
in it. **Clients only resolve the same path** to connect, without changing the file system. The
CLI is a client, with one exception that the daemon contract already gives it: before it starts a
daemon (`craft daemon start|restart`, autostart of `craft -p`) it establishes the directory itself
(so it can print the warnings to the user who typed the command and put the log next to it) and
passes the result to the daemon as `CRAFT_RUNTIME_DIR`. The daemon then vets that explicit
directory again; a directory the CLI chose and created always passes.

| Component | Code | Changes the file system |
|---|---|---|
| Resolver (candidates, pure) | `craft_config::CraftPaths::resolve_for` | no |
| Vetting and selection | `craft_config::runtime_dir::{vet, select}` | only in `Establish` mode |
| Clients (CLI, TUI, SDK users of `CraftPaths::detect`) | `CraftPaths::probe_runtime_dir` | no |
| Daemon | `craft_daemon::lifecycle::runtime_dir::establish` in `DaemonBuilder::build` | yes |
| CLI before starting a daemon | `commands::daemon::establish_runtime_dir` | yes |

### 2.2 Candidates (RD §4.1, REQ ARCH-12)

Tried in order; the first acceptable one is used.

| # | Candidate | Source name | Refused → |
|---|---|---|---|
| 1 | `PathOverrides::runtime_dir` (embedders, `CraftPaths::rooted`) | `override` | **error**, nothing else tried |
| 2 | `CRAFT_RUNTIME_DIR` | `CRAFT_RUNTIME_DIR` | **error**, nothing else tried |
| 3 | `$XDG_RUNTIME_DIR/craft` (absolute values only) | `XDG_RUNTIME_DIR` | warning, next |
| 4 | `$TMPDIR/craft-<uid>`, else `/tmp/craft-<uid>` (macOS: `$TMPDIR/craft`, already per user) | `temp-dir` | warning, next |
| 5 | `<state>/run` | `state-dir` | error when it is the last |

Windows has one candidate, `%LOCALAPPDATA%\craft\run` (`platform`); ownership is not checked
there (no unix sockets, see §5).

Every candidate is tried, not one fixed fallback: CAP C shows that Claude Code's fixed
`/tmp/cc-socks-<uid>` makes its own advice ("use `CLAUDE_CODE_TMPDIR`") ineffective while
`XDG_RUNTIME_DIR` is broken (RD §2.9).

**No `--runtime-dir` flag.** Claude Code's explicit flag is the socket path
(`--messaging-socket-path`, RD §2.7); craft already has `--socket` / `CRAFT_SOCKET` /
`[server] unix_socket` for that. A second flag for the directory would have to be added to
`craft`, `craft-daemon` and the service definitions and kept in step with `CRAFT_RUNTIME_DIR`,
which the CLI already passes to the daemon and the systemd unit already sets. The porting
specification asks for "an own override variable" (RD §4.1), which `CRAFT_RUNTIME_DIR` is.

**Live daemon wins.** When the chosen candidate holds no running daemon but a later acceptable
candidate does (its `craftd.lock` is held), the later one is used and a note says so. This keeps
clients and a second daemon on a daemon started before a higher-priority directory became usable,
and finds a daemon of an earlier craft version that ran in `<state>/run` (REQ ARCH-14). The probe
takes a shared lock and never creates the lock file or follows a symlink.

### 2.3 Vetting (RD §4.2–4.6, REQ ARCH-13)

A directory is acceptable when, on unix:

1. **Shape**: absolute, no `..`, and `<dir>/workers.sock` (the longest socket name) fits in
   `sun_path` (107 bytes on Linux, 103 elsewhere).
2. **`XDG_RUNTIME_DIR` itself** belongs to the user (the XDG base-directory rule). This is what
   turns CAP A's opaque `EACCES` into "owned by another user (owner 0:0, mode 0700)".
3. **Ancestors**, root first, with `lstat`: each is a directory owned by the user or root, not
   world-writable unless sticky, group-writable only when sticky or a user-private group (owner
   is the user, gid = the user's gid = uid). A symlink among them must be owned by the user or
   root, and its target chain is checked by the same rules.
4. **Leaf** with `lstat`: never a symlink, a directory, owned by the user. Mode `0700`: in
   `Establish` mode a wider mode is tightened for an automatic candidate (through a descriptor
   opened `O_DIRECTORY|O_NOFOLLOW`, after checking it is the inode just examined) and **refused**
   for an explicit one (RD §2.7: the user named it, so craft does not change it).
5. **Create** (`Establish` only): every missing level with `mkdir(…, 0700)`; after each, `lstat`
   it and require a real directory of ours (`raced` otherwise); a level craft made is set to
   `0700` whatever the umask.
6. **Probe** predicts `Establish` without changes: a missing directory is acceptable when its
   deepest existing ancestor is writable and searchable (`access(W_OK|X_OK)`).

Any error (`EACCES`, `EROFS`, …) refuses the candidate and the search goes on, as Claude Code does
for `EACCES` (CAP A). Unlike Claude Code, races and other failures fall back too: the refused
directory is never used, so trying the next one is safe.

### 2.4 Messages (RD §2.4, §4.7)

Every refusal is one line built from the failed component: the quoted path (characters outside
`[A-Za-z0-9._/ ~+=:@,#%-\]` shown as `?`, so a hostile name cannot forge terminal output), what is
wrong, `(owner <uid>:<gid>, mode <4 octal digits>)`, a specific fix when there is one (`chmod 700
…`, `chmod o-w …`, `rm (not rm -r)` for a symlink, `unset XDG_RUNTIME_DIR` for an inherited one),
then the remedy. On this machine `craft daemon start` prints:

```
warning: runtime directory '/run/user/0/craft' (from XDG_RUNTIME_DIR) refused: '/run/user/0' is
owned by another user (owner 0:0, mode 0700) — unset XDG_RUNTIME_DIR if it was inherited from
another user (su, sudo), or use a private directory you own (CRAFT_RUNTIME_DIR / XDG_RUNTIME_DIR);
using '/tmp/craft-1000' (the per-user temporary directory) instead
```

When nothing is usable the error lists every refusal and ends with the general advice:
"Point CRAFT_RUNTIME_DIR or XDG_RUNTIME_DIR at a private (0700) directory you own, for example:
mkdir -m 700 ~/.craft-run && export CRAFT_RUNTIME_DIR=~/.craft-run". An explicit directory that
is refused says "It was set explicitly, so no other location is tried."

Where the user sees it (RD §2.9: also where status is looked for, not only at start-up):

| Where | What |
|---|---|
| `craft daemon start`, `restart`, autostart (`craft -p`) | `warning:` lines on stderr; the error and the advice when nothing is usable |
| `craft-daemon` log (and its stderr on failure) | a `WARN` per refusal (`log_line`: source, kind, reason), then the directory in use |
| `craft daemon status` | `runtime dir` row with its source; refusals in `notes` (JSON: `runtime_dir`, `runtime_dir_source`, `notes[]`) |
| `craft doctor` | `paths.runtime_dir` is `warn` with the refusals, `fail` when nothing is usable |
| any command that cannot connect | the hint names the runtime-directory problem before "start the daemon" |

### 2.5 Degrade or abort

Claude Code can turn one feature off (RD §2.4). craft's daemon socket is the only way in, so it
cannot degrade silently:

| Situation | Daemon | CLI |
|---|---|---|
| An automatic candidate is refused | warning, next candidate | warning, next candidate |
| Explicit (`CRAFT_RUNTIME_DIR` / override) refused | **exit 4** with the refusal and remedy | **exit 1**, same text and the advice as hint |
| Every candidate refused | **exit 4** listing every refusal | **exit 1**, same |
| Client finds no usable directory | — | commands that only connect fail as "daemon not running" with the problem in the hint; `status`/`doctor` explain it |

### 2.6 Files and modes, whatever the umask

| File | Mode | How |
|---|---|---|
| runtime directory and every level craft creates | `0700` | `mkdir 0700`, then `fchmod` when the umask changed it |
| `craftd.lock` (daemon) | `0600` | opened `O_NOFOLLOW`; after locking, `fchmod 0600` if needed; must be a regular file |
| `craftd.pid` | `0600` | new temporary file (`O_EXCL`, a leftover one is unlinked first), `fchmod 0600`, `fsync`, `rename` |
| `craft.sock`, `workers.sock` | `0600` | `chmod` after `bind`, inside the `0700` directory |
| `craftd.ctl.lock` (CLI) | `0600` | opened `O_NOFOLLOW`; `fchmod 0600` after locking |

The CLI keeps refusing a pid file others can write and a runtime directory that is not `0700`.

### 2.7 Stale files after a crash (RD §2.6, §4.8–4.9)

| Left behind | Who recovers it | How |
|---|---|---|
| lock file | nobody needs to | the kernel released the lock; the next daemon locks the same inode (never deleted) |
| socket nobody answers on | the next daemon (holding the lock), or `craft daemon start/stop` | `connect` refused → `unlink` (never follows a link) |
| socket something answers on | nobody | refusal: "another process is listening on it" |
| symlink, file or directory at the socket path | nobody | refusal: "it exists and is not a socket"; the target is untouched |
| pid file | the next daemon, or the CLI after proving the lock free | replaced by `rename`; the CLI removes it only while holding the free lock |
| temporary pid file of a crashed process | the next daemon with that pid | unlinked, then created exclusively |

Nothing is removed while the daemon lock is held, and no path is followed through a symlink.

### 2.8 Protected state and the status file

The porting specification's protected state (RD §4.11, REQ PERM-20: the model's file tools may
not write the daemon's folders) and Claude Code's `daemon.status.json` are **not** part of this
change; see §5.

## 3. Acceptance criteria

| # | Criterion | Tests |
|---|---|---|
| A1 | Candidates are listed in the order of §2.2 from the environment alone, with an injected uid; relative values ignored | `craft-config` `paths::tests::{linux_runtime_candidates_in_order, an_explicit_runtime_dir_stands_alone, macos_uses_library}` |
| A2 | An explicit directory that is refused is an error; no other candidate is tried or created; the directory is not changed | `paths::tests::selection::an_invalid_explicit_directory_is_an_error_without_fallback`, `runtime_dir::tests::an_explicit_refusal_stops_the_search`, `craft-daemon` `e2e_runtime_dir::an_unusable_explicit_runtime_dir_stops_the_start_and_names_the_remedy`, `craft-cli` `tests/daemon.rs::missing_daemon_executable_and_unsafe_runtime_dir_are_explained` |
| A3 | A foreign `XDG_RUNTIME_DIR` falls back with a warning that names the path, owner, mode and remedy | `runtime_dir::tests::{xdg_base_owned_by_another_user_names_the_base, a_foreign_xdg_runtime_dir_falls_back_with_a_warning_naming_the_remedy}`, `e2e_runtime_dir::a_foreign_xdg_runtime_dir_falls_back_to_the_per_user_temp_dir_with_a_warning`, `tests/daemon.rs::a_foreign_xdg_runtime_dir_falls_back_with_a_warning_and_clients_agree` |
| A4 | Wrong owner, wrong mode, symlink (leaf, dangling, ancestor), file in the way, missing parent, writable ancestors are each refused or handled as §2.3 says | `runtime_dir::tests::{a_directory_pre_created_by_another_user_is_refused_and_never_changed, a_wide_mode_is_tightened_for_automatic_and_refused_for_explicit, a_symlink_is_never_followed, a_file_in_the_way_is_refused, probe_changes_nothing_and_predicts_establish, ancestors_writable_by_others_need_the_sticky_bit, group_writable_ancestors_are_fine_only_for_a_user_private_group, ancestor_symlinks_of_the_user_are_followed_and_their_target_is_checked, path_shape_and_length_are_checked_first}` |
| A5 | The daemon and its clients resolve the same directory, before and after the daemon created it, also when a daemon runs in a lower-priority candidate | `paths::tests::selection::{daemon_and_client_resolve_the_same_directory, clients_follow_a_daemon_that_runs_in_a_lower_priority_directory}`, `runtime_dir::tests::a_running_daemon_in_a_later_candidate_is_preferred`, `tests/daemon.rs::a_foreign_xdg_runtime_dir_falls_back_with_a_warning_and_clients_agree` |
| A6 | Directories are `0700` and lock, pid and socket files `0600` under umask `0002`, `022`, `0` and `077` | `craft-config` `tests/runtime_dir_umask.rs`; `craft-daemon` `lifecycle::lock::tests::lock_file_is_private_and_owned_by_us`, `lifecycle::pidfile::tests::*`, `e2e_runtime_dir` (mode asserts); `craft-cli` `daemon::lock::tests::control_lock_is_private_whatever_the_umask_and_never_a_symlink`; the `craft-cli` suites run under both `umask 0002` and `umask 022` |
| A7 | A crashed daemon's socket, pid and lock files are recovered and restricted | `e2e_runtime_dir::a_crashed_daemons_files_are_recovered_and_a_live_ones_are_kept`, `lifecycle::pidfile::tests::a_stale_pid_file_is_replaced_never_written_through`, `tests/daemon.rs::stale_files_of_a_dead_daemon_are_explained_and_cleaned_on_start` |
| A8 | Nothing a live daemon holds is removed; a symlink at the socket or lock path is refused, never followed | `e2e_runtime_dir::a_crashed_daemons_files_are_recovered_and_a_live_ones_are_kept`, `lifecycle::lock::tests::a_symlinked_lock_path_is_refused`, `tests/daemon.rs::a_held_daemon_lock_protects_the_files_from_cleanup`, `runtime_dir::tests::the_lock_probe_never_creates_and_never_follows_links` |
| A9 | `craft daemon status` and `craft doctor` show the directory, its source and the refusals | `tests/daemon.rs::a_foreign_xdg_runtime_dir_falls_back_with_a_warning_and_clients_agree`; `doctor` tests |
| A10 | Path characters that could forge terminal output are not echoed | `runtime_dir::tests::hostile_path_characters_are_not_echoed` |

Tests never touch the real `/run/user` or another user's files: the "foreign" directory in the
end-to-end tests is the system temporary directory, which is only `stat`ed, and the unit tests
inject the identity instead.

## 4. Security review (CLAUDE.md §12)

| Threat | Mitigation |
|---|---|
| **`/tmp` symlink attack**: another user plants `/tmp/craft-<uid>` as a symlink to a directory of theirs, or to one of the victim's | The leaf is examined with `lstat` and a symlink is refused (never followed, never created through); a dangling link is refused too. The lock probe and the lock/control-lock opens use `O_NOFOLLOW`; `unlink` of stale files never follows links. |
| **Pre-created `<tmp>/craft-<uid>`** by another user (a real directory, any mode) | Refused as `foreign_owner`; its mode and owner are never changed (`chmod`/`chown` are only ever applied to a directory whose `lstat` and `fstat` show our uid). The next candidate (`<state>/run`) is used. A DoS on the temp candidate therefore costs nothing but a warning. |
| **Create-then-verify TOCTOU**: a level appears between `mkdir` and use | Every level is `lstat`ed after `mkdir`, whether or not `mkdir` reported `EEXIST`, and must be a directory owned by us. In a sticky `/tmp` no other user can rename or delete our directory afterwards, and below it every level is `0700`. The tightening `fchmod` goes through a descriptor opened `O_NOFOLLOW|O_DIRECTORY` whose device and inode must match the examined directory. |
| **Ancestor control**: a writable ancestor lets another user swap the path | Ancestors must be owned by the user or root and not writable by others unless sticky; symlinked ancestors must be the user's or root's and their targets pass the same rules. |
| **Inherited `XDG_RUNTIME_DIR` of another user** (`su`, `sudo -E`) | The base must belong to the user; the message says to unset it. |
| **Stale-file removal hitting a live daemon** | Socket: unlinked only after `connect` is refused, while holding the daemon lock. Pid file: removed by the CLI only while it holds the free daemon lock. The lock file is never removed. |
| **Group-readable runtime files under a permissive umask** | Explicit `0700`/`0600` on every file and level craft creates or reuses (§2.6), tested under four umasks. |
| **Terminal injection through path names** | Paths in messages are filtered to a safe character set. |
| **Secrets in logs** | Refusal and warning lines carry paths, uids, gids and modes only; no file content, environment value other than the path, or token is logged. The daemon's control token, if any, stays in the existing `0600` token file, never in the runtime directory. |
| **uid namespaces** (`uid_collapse`, RD §2.3, §4.13) | Not detected (open in both projects): in a user namespace without a uid mapping, ownership checks compare overflow uids. Listed as remaining. |
| **Resource exhaustion** | Bounded work: one `lstat` per ancestor, at most one canonicalisation per candidate, five candidates. |

## 5. Remaining work

- **Protected state (REQ PERM-20, RD §4.11)**: the model's file tools should refuse the runtime
  directory, the pid/lock files, the database and the token file in every permission mode,
  resolving links. Belongs to `craft-permissions`/`craft-tools`; not started.
- **Daemon status file** (`daemon.status.json`, RD §2.8): `craft daemon status` already derives
  everything from the pid file, the lock and `system.health`; a status file would duplicate them.
  Revisit if a non-protocol consumer needs it.
- **One directory per data directory** (REQ ARCH-12 `<id>` = 8 hex of `sha256(data dir)`, RD
  §2.2): two craft homes of one user sharing `<tmp>/craft-<uid>` get "already running" for the
  second. Not needed for the default single home.
- **uid-namespace detection** (`uid_collapse`, RD §4.13).
- **TUI**: the TUI does not start daemons; it shows the CLI's connection error with the hint of
  §2.4, but no banner or `/status` row of its own.
- **Windows**: no ownership or mode checks (no unix sockets there yet).
