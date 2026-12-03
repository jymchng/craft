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
| 4 | `craft-tools`: `ScratchDirs` (`src/scratch.rs`), scope built in `runtime/flow.rs::scratch_scope`, `tests/scratch.rs` | written; unit tests pass, see "State" |
| 5 | `craft-runtime`: `ScratchWorkspace` contributor (`context/scratch.rs`), `SnippetKind::Environment`, `WorkerSettings.scratch_root` | written, see "State" |
| 6 | `craft-application`: `ScratchSpace` port, `session.delete` hook, tests in `tests/services_sessions.rs` | written, see "State" |
| 7 | `craft-daemon`: `adapters/scratch.rs` (`ScratchStore`, sweep), `AdmittingRunner::with_scratch`, composition, sweeper task | written, see "State" |
| 8 | `craft-protocol` / `craft-server`: `Session.scratch_dir`, `mapping::session::apply_scratch`; TUI `/status` line | written, see "State" |
| 9 | daemon e2e test `crates/craft-daemon/tests/e2e_scratch.rs` | written, see "State" |
| 10 | docs, CHANGELOG, parity row | done |
| 11 | merge latest integration branch, final gates (fmt, clippy on touched crates, targeted tests) | todo |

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

The integration branch `origin/worktree-agent-aaa3567c50192b347` was still at `14ec5d2` (this
branch's base) when last fetched and no `integration-wave-2` tag existed, so there was nothing
to merge. Fetch again before the final gates.

The remaining commands of "Still to run" item 2 are driven by
`/tmp/craft-scratch-work/run_tests.sh` (log `/tmp/craft-scratch-tests.log`); that script is not
in the repository, the list below is what it runs.

### Still to run or do

1. `cargo check` over the touched crates with `--all-targets`, fix what does not compile.
2. Targeted tests (always `CARGO_INCREMENTAL=0`; the machine is loaded, run them one crate at a
   time and write the output to `/tmp/craft-scratch-*.log`):
   `craft-tools --test scratch`, `craft-runtime --lib context`, `craft-application --test
   services_sessions`, `craft-protocol --test golden_hub`, `craft-server --lib mapping`,
   `craft-daemon --lib adapters::scratch`, `craft-daemon --test e2e_scratch`,
   `craft-tui --lib dispatch::tests::status`.
3. `CRAFT_BLESS=1 cargo test -p craft-server --test status_doc --test event_conformance` (never
   edit the generated tables by hand).
4. Merge `origin/worktree-agent-aaa3567c50192b347` (or the tag `integration-wave-2`); keep this
   `HANDOFF.md`; regenerate generated files instead of resolving them by hand.
5. `cargo fmt --all --check`; clippy on the touched crates with
   `--all-targets --all-features -- -D warnings`.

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
* Open owner question: shell pre-approval is on by default (`auto_approve = "files_and_shell"`).
  It is not a sandbox. `"files"` keeps a prompt for every command.

## Rules

Commit and push after each step. Never commit `Cargo.lock`. No secret-shaped literals.
Trailer: `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`.
