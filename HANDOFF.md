# Session scratch workspace: handoff

Branch `worktree-agent-a78ae0a155fc4dc20`, based on `14ec5d2` (integration wave 2 after merge 5).
Design: `docs/adr/0030-session-scratch-workspace.md` (read it first; it is the plan).

Note: this file replaces the integration-wave-2 handoff that was at this path on the base
commit. When merging `worktree-agent-aaa3567c50192b347` (or tag `integration-wave-2`), a
conflict here is expected: keep this file on this branch.

## Steps

| # | Step | State |
|---|---|---|
| 1 | ADR 0030 | done |
| 2 | `craft-config`: `CraftPaths::scratch_root()`, `[scratch]` section, schema, validation | done, tests pass |
| 3 | `craft-permissions`: `ScratchScope`, `ReasonKind::Scratch`, engine + fingerprint + `tests/scratch.rs` | done, tests pass |
| 4 | `craft-tools`: `ScratchDirs` (`src/scratch.rs`), scope built in `runtime/flow.rs::scratch_scope`, `tests/scratch.rs` | done, tests pass (before the merge) |
| 5 | `craft-runtime`: `ScratchWorkspace` contributor (`context/scratch.rs`), `SnippetKind::Environment`, `WorkerSettings.scratch_root` | done, tests pass (before the merge) |
| 6 | `craft-application`: `ScratchSpace` port, `session.delete` hook, tests in `tests/services_sessions.rs` | done, tests pass (before the merge) |
| 7 | `craft-daemon`: `adapters/scratch.rs` (`ScratchStore`, sweep), `AdmittingRunner::with_scratch`, composition, sweeper task | written and type-checked; unit tests never run |
| 8 | `craft-protocol` / `craft-server`: `Session.scratch_dir`, `mapping::session::apply_scratch`; TUI `/status` line | done, tests pass before the merge (TUI test not run) |
| 9 | daemon e2e test `crates/craft-daemon/tests/e2e_scratch.rs` | written and type-checked; never run |
| 10 | docs, CHANGELOG, parity row | done |
| 11 | merge latest integration branch, final gates (fmt, targeted tests) | merge done (`030dd62`), merged tree type-checks; fmt and tests not run on it |

## State

See the last commits and the "Verification" list below for what has actually been run. Anything
not listed there has only been written, not executed.

### Verification (update when a command has been run to completion)

| Command | Result |
|---|---|
| `cargo check -p craft-tools -p craft-runtime -p craft-application -p craft-protocol -p craft-server -p craft-daemon -p craft-tui --all-targets` | exit 0 (at `9a54137`, before the later test files) |
| `cargo test -p craft-config` | pass (57 unit + 21 loader) |
| `cargo test -p craft-permissions` | pass, all targets (`tests/scratch.rs`: 20) |
| `cargo test -p craft-tools --lib scratch` | 8 passed |
| `cargo test -p craft-tools --test scratch --test builtin_shell --test builtin_fs` | 6 + 13 + 13 passed |
| `cargo test -p craft-runtime --lib context` | 38 passed (5 in `context::scratch`) |
| `cargo test -p craft-application --test services_sessions` | 24 passed (2 scratch) |
| `cargo test -p craft-protocol --test golden_hub` | 5 passed (`scratch_dir_is_optional_and_round_trips`) |
| `cargo test -p craft-server --lib mapping` | 17 passed (1 scratch) |

All results above were obtained **before** the merge described next.

### Merge of integration wave 2

`origin/worktree-agent-aaa3567c50192b347` at `030dd62` (merges 1 to 9) is merged into this
branch. Conflicts and how they were resolved (all were "both sides added something at the same
place"; both additions are kept):

| File | Resolution |
|---|---|
| `HANDOFF.md` | this branch's file kept |
| `crates/craft-config/src/{model,schema,validate}.rs` | `[scratch]` next to `[messaging]` and `[instructions]` |
| `crates/craft-daemon/src/adapters/mod.rs`, `compose/mod.rs` | `ScratchStore` / `Composition.scratch` next to the memory service |
| `crates/craft-daemon/src/compose/stack.rs` | `ScratchWorkspace` contributor first, then the `InstructionContributor` |
| `crates/craft-runtime/src/context/{mod,contributors}.rs` | `SnippetKind::Environment` ahead of `SnippetKind::Instructions`; `render_snippets` auto-merged (environment sections first, then the untrusted block with the instruction bundle) |
| `docs/getting-started/configuration.md` | `[scratch]` section before `[messaging]` |
| `docs/tui/claude-code-parity.md` | the integration branch's counts, plus one for the scratchpad row (has 127, P1 64, total 311, P1 total 121) |

No generated file conflicted. **Nothing has been run on the merged tree except what the
"After the merge" table lists.**

### After the merge

| Command | Result |
|---|---|
| `CARGO_INCREMENTAL=0 cargo check --workspace --all-targets` | exit 0, no error and no warning (16m 46s), on the source tree of `63a07ed` |
| `cargo fmt --all --check` | **no verdict**: killed by a 120 s timeout under machine load before it printed anything |

So the merged tree compiles, tests included; no test has been executed on it.

### Wave 2.5 gate run (Opus, taking over)

`origin/main` `a95b7b1` is already merged (`319cd24`); `origin/main` is now at `fdc66df`
(PROGRESS.md only). Results on the merged tree:

| Command | Result |
|---|---|
| `cargo test -p craft-daemon --test e2e_scratch` | first run: 1 failed at line 168 (test bug: `permission.evaluated` of a parked call is committed **after** `permission.requested`, so the window ended too early); fixed in `330e0ee` (window extended to the parked call's evaluation, assertions unchanged); re-run: 2 passed |
| `cargo test -p craft-daemon --lib adapters` | 50 passed (all `scratch::tests` and `scratch::sweep_tests`) |
| `cargo test -p craft-tui --lib dispatch::tests` | 65 passed (incl. `status_shows_the_session_scratch_directory_when_the_server_reports_one`) |
| `cargo test -p craft-config` | 57 + 21 passed |
| `cargo test -p craft-permissions` | all targets pass (40, 38, 24, 12, 11, 20 scratch, 2, 1) |
| `cargo test -p craft-tools --lib scratch` | 8 passed |
| `cargo test -p craft-tools --test scratch --test builtin_shell --test builtin_fs` | 13 + 13 + 6 passed |
| runtime, application, protocol, server, bless | died on a full disk (not a test failure); being re-run |

### Still to run or do (in this order)

1. (done) The merged workspace type-checks.
2. Tests never run so far, on any tree: `cargo test -p craft-tui --lib dispatch::tests`
   (`status_shows_the_session_scratch_directory_when_the_server_reports_one`),
   `cargo test -p craft-daemon --lib adapters` (the `scratch` unit tests and `sweep_tests`),
   `cargo test -p craft-daemon --test e2e_scratch` (two tests; the main acceptance test).
   `e2e_scratch` asserts the wire shape `decision.outcome` / `decision.reason == "Scratch"` of
   `permission.evaluated`; if it fails there, read the payload it prints before changing code.
3. Re-run on the merged tree the tests of the first table (one crate at a time,
   `CARGO_INCREMENTAL=0`).
4. `CRAFT_BLESS=1 cargo test -p craft-server --test status_doc --test event_conformance` (never
   edit the generated tables by hand). No method or event was added, so no change is expected.
5. `cargo fmt --all --check` (no verdict yet; `compose/mod.rs` was re-indented by hand and
   probably needs `cargo fmt --all`). No clippy: the owner decided on 2026-12-03 that clippy is
   not a gate (`CLAUDE.md` §13), and the owner approved removing it from this list.
6. Not done, listed as remaining work: the TUI does not register the current directory as a
   workspace by itself; a worker on another host would need to report its own scratch root for
   `Session.scratch_dir`; there is no hard size quota.

## Decisions worth knowing before changing anything

* The path is a pure function of the scratch root and the session id: no database row, no
  migration.
* Created lazily and idempotently by `AdmittingRunner` before each turn (also in worker
  processes, which get the root in `WorkerSettings.scratch_root`). Nothing is created at
  `session.create`.
* Child sessions get their own directory, exactly like any session (owner rule: sessions are
  equivalent; nothing is narrowed against a parent).
* `session.delete` removes the directory; archive leaves it to the sweep; the sweep never
  deletes on a failed session lookup and never touches anything that is not a real directory
  named by a session id directly under the root.
* The tool layer proves containment canonically and attaches a `ScratchScope`; the engine
  decides (`apply_scratch`, before the permission mode). Only an `Ask` from the default policy
  or from the outside-workspace rule becomes `Allow`.
* Decided by the owner (2026-12-03): shell pre-approval stays on by default
  (`auto_approve = "files_and_shell"`). It is not a sandbox; `"files"` keeps a prompt for every
  command.

## Rules

Commit and push after each step. Never commit `Cargo.lock`. No secret-shaped literals.
Trailer: `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`.

## Owner decisions (2026-12-03)

- Keep the default `[scratch] auto_approve = "files_and_shell"`: shell commands run from the session's scratch directory are pre-approved and run with the daemon user's full rights. Record this as decided in ADR 0030 and in the permissions docs, replacing any "owner decision needed" wording.
- No clippy gate.
