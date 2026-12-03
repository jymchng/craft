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
| 2 | `craft-config`: `CraftPaths::scratch_root()`, `[scratch]` section, schema, validation | todo |
| 3 | `craft-permissions`: `ScratchScope`, `ReasonKind::Scratch`, engine + fingerprint + tests | todo |
| 4 | `craft-tools`: `ScratchDirs`, scope built in `runtime/flow.rs::prepare`, tests | todo |
| 5 | `craft-runtime`: `ScratchWorkspace` contributor; `WorkerSettings.scratch_root` | todo |
| 6 | `craft-application`: `ScratchSpace` port, `session.delete` hook | todo |
| 7 | `craft-daemon`: creation + executor admission in `AdmittingRunner`, sweep task, composition | todo |
| 8 | `craft-protocol` / `craft-server`: `Session.scratch_dir`; regenerate docs with `CRAFT_BLESS=1` | todo |
| 9 | daemon e2e test (script in scratch without a prompt; project write still asks) | todo |
| 10 | docs, CHANGELOG, parity row | todo |
| 11 | merge latest integration branch, final gates (fmt, clippy on touched crates, targeted tests) | todo |

## Rules

Commit and push after each step. Never commit `Cargo.lock`. No secret-shaped literals.
Trailer: `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`.
