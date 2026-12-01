# tmux integration

Status: implemented as a self-contained module, `craft_tui::tmux` (PRD 07 §8, Phase 5). The
`/tmux` slash command is **not wired into the command registry yet**; §11 is the checklist for
that.

tmux is optional. It gives the person using Craft a place for interactive shells, logs and
long-running processes they want to watch. It is not Craft's runtime (§9), and Craft is fully
usable without it: when tmux is missing or too old, every entry point reports that and carries
on in standalone mode.

Background: `docs/tui/ux-research.md` §13 (observed tmux behaviour, verified commands) and
`docs/adr/0013-tui-ux-dependencies-and-tmux.md` D9 and D10 (the decisions this module implements).

Module map (`crates/craft-tui/src/tmux/`). The module depends on nothing else in the crate and on
no craft crate.

| Module | Responsibility |
|---|---|
| `exec` | `TmuxExec`, `TmuxInvocation`, `ProcessTmuxExec`: argument vectors only, timeout, cancellation, bounded output |
| `detect` | Executable lookup, `tmux -V` parsing, capabilities by version, `$TMUX` / `$TMUX_PANE` |
| `command` | Pure construction of every tmux argument vector |
| `format` | `-F` format strings and the delimiter-safe parser |
| `client` | `TmuxClient<E>`: inspect and create; changing existing objects is restricted to the module |
| `registry` | The local record of what Craft created |
| `ownership` | `TmuxGuard`, `OwnershipProof`, `Confirmation`, `Authority`: the only path to destructive commands |
| `workspace` | `ManagedWorkspace`: one Craft workspace, one managed tmux session |
| `config` | `ManagedConfig`: opt-in session options with plan and revert |
| `slash` | `/tmux`: `TmuxCommand`, `command_specs()`, `parse_command()` (pure) |
| `service` | `TmuxService`: the facade the TUI talks to |

## 1. Vocabulary

Three things are called "session". They are different types in the code and are never converted
into one another.

| Term | What it is | Where it lives | Type |
|---|---|---|---|
| Craft conversation session | A durable agent conversation | The daemon | protocol `SessionId` |
| Craft workspace | The project a TUI is working in | Chosen by the host | `tmux::WorkspaceId` (opaque text) |
| tmux session | A group of windows in a tmux server | A tmux server process | `tmux::SessionId` (`$3`) |

A conversation session and a tmux session have independent identifiers, persistence, lifecycle
and ownership. Closing a conversation never closes tmux objects; killing a tmux session never
affects a conversation.

## 2. Operating modes

`OperatingMode::determine(tmux_available, environment, managed_enabled)`:

| Mode | When | What Craft does |
|---|---|---|
| **Standalone** | tmux missing, unsupported, or Craft outside tmux with managed mode off | Nothing. `/tmux status` explains |
| **Existing tmux session** | Craft runs inside a tmux session the user created, managed mode off | Inspects on request. Creates a window or pane there only when the user asks, marks it as Craft's, and can close only that. The session is the user's and is never assumed to be Craft's |
| **Managed** | The user enabled the managed workspace (`TmuxServiceConfig::managed = Some(..)`) | Creates and manages one dedicated session per workspace, by default on a dedicated socket |

Managed mode is strictly opt-in: with `managed = None` Craft never creates a tmux session.

## 3. Workspace model

```text
Craft workspace (WorkspaceId)
  └─ managed tmux session   craft-<first 8 hash digits>
     on socket              craft-<16 hash digits>          (tmux -L)
       ├─ window "shell"    interactive shell, created with the session
       ├─ window "logs"     created on demand (/tmux new logs)
       ├─ window <name>     created on demand (/tmux new <name>)
       └─ window "run"/…    one per program started with /tmux run,
                            or panes split off a window
```

- The hash is FNV-1a (64 bit) of the workspace identifier, printed as 16 hexadecimal digits. It
  is a stable label, not a security boundary.
- The dedicated socket means the user's own tmux server is never addressed in managed mode. The
  host may override the socket (`TmuxServiceConfig::managed_socket`).
- tmux loads the user's `tmux.conf` when it starts the managed server, exactly as it would for
  any server, so key bindings are familiar when attaching. Craft neither reads nor writes that
  file. `managed_config_file` passes `-f <file>` instead (the tests use `/dev/null`).
- The primary Craft TUI is not placed inside the managed session. It stays where the user started
  it. Attaching is a deliberate user action: `/tmux attach` returns the command to run
  (`AttachCommand`); the module never takes over the terminal.
- The user may attach and open their own windows and panes in the managed session. Those stay
  theirs (§4).
- Quitting the TUI closes nothing. The managed session keeps running and the next TUI instance
  for the same workspace finds it again through the registry.

Lifecycle API (`ManagedWorkspace`): `find()`, `ensure()`, `open_window(kind)`,
`run(command, RunIn)`, `run_state(pane)`, `capture(pane, ..)`, `arrange(kind, layout)`,
`summary()`, `teardown_preview()`, `teardown(confirmation)`.

## 4. Ownership and safety

Craft shares tmux servers with the user. The rule is: **Craft changes or closes only what it can
prove it created, unless the user explicitly asked for that exact object; and it never closes
what it cannot prove it created, whoever asks.**

### 4.1 How ownership is established

An object is Craft's only if all of these hold, re-read from the live server immediately before
every destructive command:

1. **Registry.** Its identifier is recorded in the local registry under the identity of the
   server that is answering now: socket path, server process id, server start time. tmux restarts
   identifiers from zero in a new server, so `%3` recorded yesterday says nothing about `%3`
   today.
2. **Tag whose value is the object's own identifier.** `@craft-session-id = $n` on a session,
   `@craft-window-id = @n` on a window, `@craft-pane-id = %n` on a pane. tmux user options inherit
   from session to window to pane, so a boolean "owned" flag on a Craft session would make every
   pane the user opens inside it look owned. A value that must equal the object's own identifier
   cannot be inherited into a match.
3. **Owner token.** `@craft-owner` equals the random token stored in this registry.

`ownership::judge` is that decision as a pure function. `OwnershipProof` has no public
constructor and is not `Clone`; `TmuxGuard::prove` is its only source.

### 4.2 The registry

A JSON file at a path the host supplies (`TmuxServiceConfig::registry_path`); the module does not
choose directories.

```json
{
  "version": 1,
  "owner": "<32 hex digits>",
  "servers": [
    {
      "server": { "socket_path": "/tmp/tmux-1000/craft-…", "pid": 4242, "start_time": 1796132968 },
      "selector": "name:craft-…",
      "sessions": [ { "id": "$0", "name": "craft-1a2b3c4d", "workspace": "/work/project", "config": [] } ],
      "windows":  [ { "id": "@0", "session": "$0", "kind": "shell" } ],
      "panes":    [ { "id": "%0", "window": "@0" } ]
    }
  ]
}
```

- Written atomically (new file with mode `0600`, flushed, renamed over the old one); the
  directory is created with mode `0700`.
- A missing file is an empty registry. Loading never writes.
- An unreadable or malformed file is moved to `<name>.corrupt-<unix time>` (never deleted) and
  the registry starts empty: nothing that existed before is considered owned.
- A file with a newer `version` is left untouched and the registry refuses to load.
- Every failure mode therefore errs towards "not owned". Losing a record can only make Craft
  leave something alone.

### 4.3 The rules of PRD 07 §8.6

| Rule | Enforcement | Tests |
|---|---|---|
| 1. Never terminate a user-owned session automatically | No proof can be minted for it. `kill_session` also refuses a Craft session that contains anything foreign. `kill_pane` and `kill_window` refuse when the result would empty a session Craft does not own (tmux ends a session with its last pane) | `in_a_user_session_craft_closes_only_what_it_created`, `craft_never_ends_a_user_session_by_closing_its_last_pane`, real: `tmux_a_foreign_session_on_the_same_server_is_never_touched` |
| 2. Never terminate user-created panes automatically | `kill_pane` needs a proof for that pane. `kill_window` and `kill_session` refuse when they would take a foreign pane with them | `user_created_panes_and_windows_are_never_closed`, real: `tmux_a_user_pane_inside_the_managed_session_is_never_closed` |
| 3. Never silently overwrite the user's tmux configuration | No command builder can produce `-g` or a server option; managed options are opt-in, session-scoped, and set only where the session has no value of its own (§5) | `option_argv_is_scoped_and_never_global`, `apply_sets_only_unset_options_and_revert_restores`, real: `tmux_managed_configuration_is_scoped_planned_and_reverted` (global options compared before and after) |
| 4. Never silently change the active window or pane | Creation uses `-d` unless the caller passes `FocusPolicy::Switch`; `select_window`/`select_pane` take an `ExplicitRequest` | `creation_never_steals_focus_unless_asked`, `changes_to_existing_objects_need_authority`, real: `tmux_a_foreign_session_on_the_same_server_is_never_touched` compares the active window before and after |
| 5. Do not delete resources whose ownership cannot be established | Every doubt is "not owned": corrupt registry, missing tag, mismatched tag, other owner token, restarted server. There is no override, not even with a confirmation | `ownership_truth_table`, `a_corrupt_registry_means_nothing_is_owned`, `a_server_scope_option_cannot_grant_ownership`, `an_object_that_could_not_be_recorded_is_left_alone` |
| 6. Explicit confirmation for destructive operations | Every destructive method takes a `Confirmation` naming what was confirmed; a confirmation for another object or workspace is refused. Through the facade a destructive command first returns `NeedsConfirmation` and changes nothing | `destructive_operations_need_a_matching_confirmation_and_the_right_proof`, `closing_needs_ownership_first_and_confirmation_second` |
| 7. Track Craft-managed resource identifiers | Tags and registry records are written when the object is created, all tags in one tmux invocation | `created_objects_are_tagged_with_their_own_identifiers_and_registered`, real: `tmux_managed_workspace_lifecycle` |
| 8. Clean up only what Craft can prove it owns | `TmuxGuard::cleanup` and `ManagedWorkspace::teardown` close proven objects and return a `CleanupReport` listing what was left and why. `kill-server` is never run | `cleanup_closes_exactly_the_owned_resources_and_reports_the_rest`, `teardown_leaves_the_users_objects_and_says_why`, real: `tmux_managed_workspace_lifecycle`, `tmux_a_user_pane_inside_the_managed_session_is_never_closed` |
| 9. Recover when a managed session disappears | `reconcile` drops records of earlier server instances and of objects that vanished or no longer verify; `ensure` then creates a fresh session; `refresh` reports `ManagedSessionLost`. A session with the expected name that is not provably Craft's is never adopted | `reconcile_recovers_from_vanished_objects_and_servers`, `a_vanished_session_is_recovered_by_the_next_ensure`, `a_foreign_session_with_the_expected_name_is_not_adopted`, real: `tmux_a_server_restart_invalidates_stale_registry_entries` |

### 4.4 Changing existing objects

Renaming, resizing, applying a layout, typing into a pane and detaching clients need an
`Authority`:

- `Authority::Owned(&proof)`: the object is Craft's (re-verified at the time of the call), or
- `Authority::UserRequest(ExplicitRequest::by_user())`: the user named this object in a command
  they just typed (`/tmux send %7 …`).

Closing has no `UserRequest` route. A user who wants to close their own pane uses tmux.

`TmuxGuard::set_user_option` sets `@name` options under the same rule. It refuses every real
tmux option and every `@craft-…` name: the ownership marks are written when an object is created
and by nothing else, so they cannot be forged through the API.

If an object is created but cannot be tagged or recorded (the server died in between, the disk
is full), Craft cannot prove ownership later, so it does not close it now either. The operation
fails with a message that says the object was left in place.

## 5. Managed configuration

Off unless the user opts in (`/tmux config apply`, or a host setting that calls
`ManagedConfig::apply` with `ConfigOptIn::by_user()`).

Every option Craft may set, and the only ones (`config::MANAGED_OPTIONS`):

| Option | Scope | Value | Why |
|---|---|---|---|
| `history-limit` | managed session | `50000` | Enough scrollback in new managed windows for logs and captures (tmux's default is 2000 lines) |
| `renumber-windows` | managed session | `on` | Window numbers stay contiguous when a managed window closes |
| `status-left` | managed session | `[craft] ` | The managed session is recognisable when attached |

How they are applied:

- `set-option -t <managed session> -- <name> <value>`. Never `-g`, never a server option, never a
  file. `~/.tmux.conf` is not read or written by Craft.
- Only on a session that is provably Craft's, on a socket Craft chose. On the user's default
  server the configuration is refused even for a session Craft created there.
- Only where the session has **no value of its own**. An existing session-level value is kept and
  reported (`PlanAction::KeepExisting`).
- `plan()` inspects (`show-options -v` for the session value, `show-options -A -v` for the
  effective value) and reports without changing anything.
- Each option is recorded in the registry before it is set, so `revert()` works after the TUI
  restarts. `revert()` removes a value only if it is still the one Craft set
  (`set-option -u -t <session>`); a value the user changed since is left as it is.
- To disable: do not apply (nothing is set by default), or `/tmux config revert`.

Additionally, `run` sets `remain-on-exit on` on the single pane it creates (on the window, for
tmux older than 3.2) so that the program's exit status can be read. That is part of running a
program, applies only to that Craft-created pane, and is not part of the opt-in configuration.

## 6. Operations

One tmux process per operation (`tokio::process`, argument vector, never a shell string), with a
timeout, cancellation, bounded output and exit-status checking. `<F>` and `<R>` stand for the
per-client random separators (§7.2).

| Capability (PRD 07 §8.3) | tmux command | Format / notes |
|---|---|---|
| Availability, version | `tmux -V` | Parses `3.6`, `3.3a`, `3.4-rc2`, `next-3.5`, `master`, `openbsd-7.4`. Contacts no server |
| Inside tmux? | `$TMUX`, `$TMUX_PANE` | `socket,server pid,session number`; the socket path may contain commas |
| Current location | snapshot, looked up by `$TMUX_PANE` | `display-message -t` is not used: it does not fail for a missing target |
| Everything at once | `list-sessions -F … ; list-windows -a -F … ; list-panes -a -F …` | One invocation, so the three lists are from one moment |
| List sessions | `list-sessions -F` | `S<F>#{session_id}<F>#{session_attached}<F>#{session_windows}<F>#{session_created}<F>#{pid}<F>#{start_time}<F>#{@craft-session-id}<F>#{@craft-owner}<F>#{@craft-workspace}<F>#{socket_path}<F>#{session_name}<R>` |
| List windows | `list-windows -a` or `-t $n`, `-F` | `W<F>#{window_id}<F>#{session_id}<F>#{window_index}<F>#{window_active}<F>#{window_panes}<F>#{@craft-window-id}<F>#{@craft-owner}<F>#{window_layout}<F>#{window_name}<R>` |
| List panes | `list-panes -a`, `-s -t $n` or `-t @n`, `-F` | `P<F>#{pane_id}<F>#{window_id}<F>#{session_id}<F>#{pane_index}<F>#{pane_active}<F>#{pane_width}<F>#{pane_height}<F>#{pane_pid}<F>#{pane_dead}<F>#{pane_dead_status}<F>#{pane_dead_signal}<F>#{@craft-pane-id}<F>#{@craft-owner}<F>#{pane_current_command}<F>#{pane_current_path}<R>` |
| Create session | `new-session -d -s <name> [-n <window>] -x W -y H -c <dir> -P -F … [-- argv…]` | Always detached; prints `C<F>#{session_id}<F>#{window_id}<F>#{pane_id}<R>` |
| Create window | `new-window [-d] -t $n: [-n <name>] -c <dir> -P -F … [-- argv…]` | `-d` unless `FocusPolicy::Switch`; `$n:` means "next free index" |
| Split pane | `split-window [-d] -h\|-v -t %n [-l N \| -l N%] -c <dir> -P -F … [-- argv…]` | `-p N` instead of `-l N%` before tmux 3.1 |
| Attach | `attach-session -t $n`, or `switch-client -t $n` inside the same server | Returned as an argument vector; not executed |
| Detach | `list-clients -t $n -F '#{client_pid}'`, then `detach-client -s $n` | Skipped when nothing is attached |
| Switch window / pane | `select-window -t @n`, `select-pane -t %n` | Explicit user request only |
| Rename window | `rename-window -t @n -- <name>` | |
| Resize pane | `resize-pane -t %n -x W -y H`, or `-L\|-R\|-U\|-D N` | |
| Layout | `select-layout -t @n even-horizontal\|even-vertical\|main-horizontal\|main-vertical\|tiled` | Refused under a proof when the window holds foreign panes |
| Type text | `send-keys -t %n -l -- <text>` | `-l`: key names are plain characters. Line breaks are refused unless `LineBreaks::AsEnter` |
| Send keys | `send-keys -t %n -- <key>…` | Keys are a closed set (`Key`); tmux would type an unknown name as text |
| Run a program | `new-window`/`split-window … -- tail -f /dev/null`, `set-option -p -t %n -- remain-on-exit on`, `respawn-pane -k -t %n -c <dir> -- argv…` | The option is in place before the program starts; then `pane_dead`, `pane_dead_status`, `pane_dead_signal` |
| Capture | `capture-pane -p [-e] [-J] -t %n [-S -N \| -S -]` | Bounded; control characters replaced unless escapes were requested |
| Tag / read options | `set-option [-w\|-p] -t <id> -- <name> <value>`, `set-option -u …`, `show-options [-A] -v [-w\|-p] -t <id> -- <name>` | Several tags are set in one invocation |
| Close | `kill-pane -t %n`, `kill-window -t @n`, `kill-session -t $n` | Reachable only through `TmuxGuard` with a proof and a confirmation |
| Never used | `kill-server`, `set-option -g`, `set-option -s`, `source-file`, `send-keys` into a pane Craft just created | |

## 7. Safety of the command line and of the output

### 7.1 Arguments

- **No shell.** The executable is started with an argument vector. Nothing is joined into a
  string.
- **tmux's own separator.** tmux ends a command at a command-line argument that *ends* in `;`
  and parses the following arguments as a new command (`… echo; kill-server` would run
  `kill-server`). `TmuxInvocation::argv` rewrites a trailing `;` as `\;` in every argument, in
  one place; tmux turns that back into a literal `;`. Verified on tmux 3.6.
- **Identifiers, not names.** Targets are `$n`, `@n`, `%n` typed values. `/tmux` accepts only
  identifiers.
- **`--` before free text.** Names, typed text, option values and programs follow `--`.
- **Formats.** tmux expands window names, session names and `-c` directories as format strings;
  `#(…)` in a format runs a shell command. Names Craft sets may not contain `#`; in start
  directories `#` is doubled. Format strings are built from constants only.
- **Programs.** tmux runs two or more arguments directly and hands a *single* argument to the
  user's shell. A one-element program is therefore wrapped as
  `/bin/sh -c 'exec "$0" "$@"' <program>`: the script is a constant and the program name is an
  argument. Only `PaneCommand::ShellLine`, which carries shell text the user typed, is
  interpreted by a shell.
- **Start directories** must be absolute and must exist (tmux would silently use another one).

### 7.2 Output

Names, paths and command names in tmux output are chosen by users and by programs running in
panes. No fixed delimiter is safe, and a path can contain a newline. Each client therefore
generates a random nonce and uses `~F<nonce>~` between fields and `~R<nonce>~` at the end of each
record. A reply whose records do not have exactly the expected fields is rejected as a whole
(`TmuxError::Parse`); nothing is guessed. Diagnostics shown to the user are bounded and stripped
of control characters.

### 7.3 Environment

The tmux process gets an allow-list (`exec::DEFAULT_ENV_ALLOW_LIST`: `PATH`, `HOME`, `USER`,
`SHELL`, locale, `TERM`, `TMUX_TMPDIR`, `XDG_*` …), not the TUI's environment. A tmux server
keeps the environment it was started with and gives it to every pane, so credentials held by the
TUI must not get there. Hosts can allow more (`ProcessTmuxExec::allow_env("SSH_AUTH_SOCK")`).

`TMUX` and `TMUX_PANE` are forwarded only for the user's default socket and never for a named or
explicit socket, so a command for the managed server can never resolve "current" against the
user's server.

### 7.4 Errors

`TmuxError`: `NotInstalled`, `NoServer`, `SessionNotFound`, `WindowNotFound`, `PaneNotFound`,
`DuplicateSession`, `UnsupportedVersion { found, required }`, `Timeout`, `Cancelled`, `Parse`,
`Refused { reason }`, `InvalidArgument`, `CommandFailed { status, stderr }`, `Io`.

A process that started is not a command that succeeded: only exit status 0 is success. After
`Timeout` or `Cancelled` the child is killed, but the server may already have acted; callers
re-read state instead of assuming either outcome.

## 8. Setup

1. Install tmux 3.0 or newer. Nothing else is required; without tmux Craft works as before.
2. Host configuration, mapped into `TmuxServiceConfig`:
   - `registry_path`: an absolute path in the host's state directory.
   - `managed`: `Some(WorkspaceConfig::new(workspace_id, start_dir))` to enable the managed
     workspace; `None` (default) keeps Craft from ever creating a tmux session.
   - `binary`: a specific tmux executable; default `tmux` on `PATH`.
   - `timeout` (5 s), `max_concurrent` (4), `max_pending` (32).
3. `/tmux status` shows availability, version, mode, where Craft is, and the managed workspace.

## 9. Agent execution (decision record, PRD 07 §8.8)

**Decision.** tmux hosts interactive shells, logs and long-running processes *for the user* as an
optional workspace convenience. It is not the runtime. Agent tool execution, shell commands run
by an agent, process supervision, approvals and task lifecycle stay in the daemon's executors.

| Candidate use | Decision | Reason |
|---|---|---|
| Interactive development shells | Yes | The `shell` window. Purely for the person |
| Logs | Yes | The `logs` window and `/tmux run` panes |
| Long-running user processes | Yes | `/tmux run` keeps the exit status (`remain-on-exit`) |
| Agent terminal processes | No | An agent's process must be owned, supervised, cancellable, permission-checked and recorded by the daemon so that every client sees the same durable history. A tmux pane exists only on one machine, is not recorded, is not covered by approvals, and its lifetime is in the user's hands |
| Parallel agent workspaces | No | Same reasons. Isolation between agents is an execution-backend concern (worktrees, containers), not a terminal-multiplexer concern |

Consequences: nothing in the daemon, the protocol or the session model knows about tmux; a TUI
without tmux and a web client see exactly the same sessions; a tmux server dying loses a
convenience, never agent state. A later "show the agent's process output in a pane" feature
would be a *viewer* of daemon-owned output, not a place where the process runs.

**Control mode, CLI or hybrid.** Chosen: plain CLI, one invocation per operation (ADR 0013 D9).
Control mode (`tmux -C`) would give push notifications and pane output streams, at the cost of a
long-lived attached control client to supervise, a parser for `%begin/%end/%error` framing and
octal-escaped output, flow control, and care not to affect window sizes. Nothing here needs live
events: state is read when the user asks (`refresh`). The seam is deliberately narrow: `TmuxExec`
has one method and promises "`Ok` means the tmux command succeeded". A control-mode executor (or
a hybrid that adds an event stream beside it) can be added behind that trait and behind
`TmuxClient` without touching ownership, workspace or facade code. Extracting a `craft-tmux`
crate is not justified until another crate needs it (PRD 07 §8.4); the module already depends on
nothing else in `craft-tui`.

## 10. Limitations and troubleshooting

Limitations:

- **Version floor 3.0** (pane-scoped user options). Only tmux 3.6 was tested against a real
  server; 3.0 to 3.5 rely on the documented behaviour and on version-gated fallbacks (`-p N` for
  split percentages before 3.1; running a program in a *split* needs 3.2, a new window works from
  3.0; the terminating signal of a program is reported from 3.3).
- **Unix only.** tmux does not exist on Windows; there the module reports tmux as not installed.
- **Mouse and clipboard are not handled.** Craft sets no mouse or clipboard option and forwards
  nothing; inside an attached session they behave as the user's tmux configuration says.
- **No live updates.** Without control mode the tmux view is refreshed on demand and can be
  briefly stale.
- **Check-then-act.** Ownership is re-read immediately before a destructive command, but tmux
  offers no atomic "kill if tagged". The window is one process start; within one server instance
  identifiers are never reused, so the remaining risk is a server restart inside that window.
- **Registry concurrency.** Two TUI instances share the registry by re-reading before each
  change; there is no cross-process lock. Two changes in the same few milliseconds can lose one
  record, which only makes Craft leave that object alone.
- **Default-server records are cleaned lazily.** When no server answers on the user's default
  socket, records for it are kept until a server answers there again (Craft cannot know which
  socket "default" meant when the record was made). They are never trusted meanwhile.
- **Typing is not execution.** `/tmux send` types characters; whether anything runs depends on
  the program in the pane. Use `/tmux run` when the exit status matters.
- **Captures are bounded** (256 KiB by default) and cut at the end when larger.
- **Attaching from inside another tmux** nests tmux; `AttachCommand::nested` flags it and tmux
  itself refuses unless `TMUX` is unset. Opening another terminal is usually what is wanted.

Troubleshooting:

| Symptom | Cause and remedy |
|---|---|
| `/tmux status`: "tmux is not installed" | No `tmux` on `PATH` (relative `PATH` entries are ignored). Install it or set the binary path |
| "tmux 2.x is too old" | Upgrade to 3.0 or newer; Craft keeps working without the tmux features |
| "the managed tmux workspace is not enabled" | Managed mode is opt-in; enable it in the host configuration |
| "a tmux session named `craft-…` already exists … not adopted" | A session with the managed name exists on the managed socket but is not provably Craft's (for example the registry was deleted). Close or rename it with tmux yourself; Craft will not |
| "… is not a Craft-managed tmux object: Craft has no record of creating it in this server" | It is yours, or the server restarted, or the registry was lost. Craft will not close it |
| "closing %n would also close %m, which Craft did not create" | You opened a pane in a Craft window. Close Craft's panes individually, or yours with tmux |
| "closing %n would end session $m, which Craft does not own" | Craft's pane is the last one in your session. Close it with tmux if you mean to end the session |
| "the tmux server restarted since … was verified" | Run the command again; ownership is re-evaluated against the new server |
| `registry….corrupt-<time>` appeared | The registry was unreadable and was set aside. Craft now treats existing tmux objects as yours |
| Timeout | The tmux server did not answer within the limit. The command may or may not have taken effect; `/tmux status` shows the current state |

## 11. Integrator's wiring checklist

The module is complete and tested but deliberately not connected to the rest of the crate.

1. **Architecture test.** `tests/architecture.rs` still contains
   `assert!(!manifest_dir().join("src/tmux").exists(), "tmux belongs to a later phase")`. Remove
   that assertion and add `tmux` to `the_module_layout_matches_the_architecture`. Suggested rules
   to add: `src/tmux` uses neither `craft_client` nor `ratatui`/`crossterm`, and no other module
   uses `std::process` or names `crate::tmux::exec` (all tmux execution goes through the module).
2. **Construct the service** in `app/mod.rs`:
   `TmuxService::new(ProcessTmuxExec::new(), config, ProcessEnv)`. Map `TuiConfig` into
   `TmuxServiceConfig` (the TUI still reads no files itself). Keep the handle in `App`.
3. **Shutdown.** Call `tmux.shutdown(deadline).await` in `App::shutdown` next to the client
   runner. It cancels running tmux commands and closes no tmux session.
4. **Replace the reserved command.** In `commands/builtin.rs`, replace
   `CommandDefinition::reserved("tmux", …)` with a definition whose handler calls
   `tmux::parse_command(ctx.args)` and returns one action carrying the `TmuxCommand`
   (suggested: `TuiAction::Tmux(TmuxAction::Run(TmuxCommand))`). Use `tmux::command_specs()` for
   the argument synopsis, the help text and first-word completion; `spec.destructive` and
   `TmuxCommand::is_destructive()` tell the palette which commands will ask.
5. **Effect.** The dispatcher turns that action into an effect
   (`Effect::Tmux { id, command, confirmation }`). The effect handler calls
   `tmux.spawn(id, command, confirmation, outcomes_tx)` and reports a refusal
   (`Err` from `spawn`: too many pending, shut down) as a notice. Dispatch stays pure; the
   service is the only place that awaits.
6. **Outcome event.** Forward `TmuxOutcome` from the bounded channel into the event loop as a
   background event (`AppEvent::Tmux(TmuxOutcome)`), like client responses.
7. **Overlay state** (UI layer, not persisted): the last `TmuxReply`, the pending
   `ConfirmationRequest`, and an error line. Suggested rendering:
   - `Status`: availability line, version, mode label, location, managed summary, notes.
   - `Tree`: sessions, windows, panes with an ownership marker (`craft` / `yours`) and the reason
     from `NotOwned::describe()` on demand; `kind` for Craft windows; `dead` and exit status for
     finished programs.
   - `Captured`: plain text; already free of control characters.
   - `Attach`: show `program` and `args`; offer to leave the TUI and run it only on an explicit
     key press.
8. **Confirmation dialog.** On `TmuxReply::NeedsConfirmation(request)` show `request.summary`,
   `will_close` and `will_leave`. On the affirmative key dispatch the *same* command again with
   `Some(request.confirm())`. On anything else drop the request. Never construct a
   `Confirmation` anywhere else.
9. **Refresh.** Call `tmux.refresh()` when the overlay opens and on an explicit refresh key;
   render the returned `TmuxEvent`s as notices. Do not add a background poller.
10. **Status line** (optional): `status().mode` and the managed state are cheap to show; call
    `status()` when the overlay opens, not on every frame.
11. **Docs.** Update `docs/architecture/tui.md` (module table, the `/tmux` row of the command
    table, the phase note) and the README user guide when the command is live.

Suggested additions to the action and event types:

```text
TuiAction::Tmux(TmuxAction)        TmuxAction::Run(TmuxCommand)
                                   TmuxAction::Confirm           (affirmative key in the dialog)
                                   TmuxAction::Dismiss
                                   TmuxAction::Refresh
Effect::Tmux { id, command, confirmation }
Effect::TmuxRefresh
AppEvent::Tmux(TmuxOutcome)
AppEvent::TmuxEvents(Vec<TmuxEvent>)
```

`/tmux` subcommands (`tmux::command_specs()`):

| Command | Arguments | Effect |
|---|---|---|
| `status` | | Availability, version, mode, location, managed workspace |
| `sessions` | `[--here]` | Sessions with ownership |
| `windows` | `[--here] [$session]` | Windows with ownership |
| `panes` | `[--here] [@window]` | Panes with ownership, command, exit status |
| `new` | `[shell\|logs\|<name>]` | Create the managed workspace if needed; open that window |
| `attach` | | The command that attaches to the managed session |
| `split` | `[--here] [h\|v] [%pane] [-- <program> [args…]]` | Split; the new pane is Craft's |
| `run` | `[--name <window>] <program> [args…]` | Run in a new managed window, keeping the exit status |
| `send` | `[--here] %pane [--enter] <text…>` or `%pane --keys <key>…` | Type literal text, or named keys |
| `capture` | `[--here] %pane [<history lines>]` | Pane contents |
| `close` | `[--here] %pane\|@window\|$session`, or `workspace` | Close something Craft created (asks first) |
| `config` | `[show\|apply\|revert]` | Managed configuration (§5) |

`--here` addresses the tmux server Craft is running in instead of the managed one. Without it the
managed server is used when managed mode is on.

## 12. Tests

| Suite | Needs tmux | What it proves |
|---|---|---|
| Unit tests in `src/tmux/**` | No | Argument construction for every operation including hostile input, format parsing, version matrix, environment detection, ownership truth table, registry atomicity and corruption, configuration plan/apply/revert, error mapping from real diagnostics, timeout and cancellation, the facade |
| `tests/tmux_fake_exec.rs` | No (scripted `tests/support_tmux/fake_tmux.sh`) | The real process boundary: missing binary, old version, non-zero exits, garbage, hang killed on timeout and on cancellation, bounded output, signal death, arguments and environment arriving verbatim |
| `tests/tmux_real.rs` | Yes; skipped with a printed reason otherwise | Each test starts its own server on `-L craft-test-<random>` in a temporary `TMUX_TMPDIR` with `-f /dev/null`, can only address that socket, and asserts at the end that the server is gone |

Run them with `cargo test -p craft-tui --all-features tmux`. The integration test functions are
prefixed `tmux_` so that this filter selects them.

How the real-tmux tests stay away from a developer's tmux:

- The executor they hand to the code under test (`ScopedExec`) panics on any command that is not
  for the test's own socket (`tmux -V`, which contacts no server, is the one exception).
- "User" actions in a test (a pane the user opens, a server restart) run tmux directly, also only
  on that socket, with a cleared environment.
- The server is stopped by a drop guard on every exit path that runs destructors. For the paths
  that do not (the test process is aborted or killed), a small watchdog process per server waits
  for the test process to disappear and then stops that one server.
- `HOME` is the temporary directory and panes start `/bin/sh`, so no personal start-up file runs.

`tmux_futures_stay_small` guards a failure found while testing against a real server: with the
process executor's future embedded in every caller, an unoptimised build overflowed a 2 MiB
thread stack. `TmuxClient` now boxes the executor's future; the test keeps the facade's futures
below 16 KiB.
