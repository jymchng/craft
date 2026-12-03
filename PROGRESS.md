# craft: current progress

The coordinating agent keeps this snapshot current (see `CLAUDE.md` §5.4). The dated decision log is in [`prds/02-wave-plan.md`](prds/02-wave-plan.md). Owner rules are in [`docs/development/lessons-learned.md`](docs/development/lessons-learned.md) §1 and `CLAUDE.md` §5.3–5.4.

**Last updated:** 2026-12-03

## `main`

- Head: the commit that adds this file (the previous head was `bed0b3a`).
- The latest integration tag is `integration-wave-1` (`8398e6a`), a local tag. Its full gate passed: 3547 tests, 0 failed.

## In flight

Every worktree is under `.claude/worktrees/agent-<id>/` on branch `worktree-agent-<id>`, with a committed `HANDOFF.md`.

| Branch `worktree-agent-…` | Model | Task | State |
|---|---|---|---|
| `aaa3567c50192b347` | Fable | Integration wave 2: 9 merges, regenerated files, full gate, `Cargo.lock`, secret scan | Merges 1–5 done (`68ff94a`, fix-up `03c1d49`, handoff `14ec5d2`). Merges 6–9 remain. |
| `a802bc8e44792d276` | Fable | WP12 T4: memory tool, FTS index `0021`, recall, verifier, worker memory | Implemented (`ccfa39e`). Relaunched 2026-12-03 to re-run stale tests, merge `integration-wave-1`, and run the gates. |
| `a0fdbcacbddc610af` | Fable | Skills `allowed-tools` as pre-approval, plus the narrowing-removal docs sweep | Implemented (`0161fe2`). Relaunched 2026-12-03 for tests, gates and the final docs re-grep. |
| `research-monitor-study` | Sonnet | Study Claude Code's Monitor; update parity §2.8; write a gap list | **Finished** (`083e44b`, pushed; docs only). §2.8 now has 38 Monitor/background rows; totals recomputed to 306 rows. Waiting for wave 3. |
| Fable worktree (scratch workspace) | Fable | Per-session scratch workspace: ADR, permissions source `scratch`, context, lifecycle, protocol | Launched 2026-12-03, based on wave 2 `14ec5d2`. |
| Sonnet worktree (effort study) | Sonnet | Study Claude Code's `/effort` (levels, per-model support, API mapping, settings and flags, UI); expand the effort rows of the parity matrix; write a gap list | Launched 2026-12-03, based on wave 2 `14ec5d2`. |
| Sonnet worktree (usage study) | Sonnet | Study Claude Code's `/usage` family (`/cost`, `/stats`, `/context`, plan limits, rate-limit notices, status line and headless usage fields); expand the usage rows of the parity matrix; write a gap list | Launched 2026-12-03, based on wave 2 `14ec5d2`. |
| `a3b0f239e013dd182` | none | WP12 T6: `/memory`, `/remember`, `craft memory` | Finished (`3b48953`). Waiting for wave 3. Before merging, re-bless the generated docs and check the protocol method count. |

## Next

1. When wave 2 is green: review it, fast-forward `main`, tag `integration-wave-2`, push.
2. Integration wave 3: T4, T6, skills pre-approval, the Monitor study and the scratch workspace.
3. End-user install and release (WP-REL, see the plan's 2026-12-03 entry): top-level `install.sh`, a release dry run, then the first tag, an install smoke job, and bare `craft` autostarting the daemon.
4. Match Claude Code's user-message band. This waits for the owner to run `scripts/research/capture-user-message.sh`.
5. Monitor parity gaps (study §16), after wave 3:
   - P0: a TUI task list and detail view for monitors (output from `process.logs`, `x` to stop);
   - P1: wake input rendered as system rows; no-human-input framing and an origin kind on wake turns (security: monitor output currently arrives with user authority); tell the model when a user stops a task (correct ADR 0024, background-work §5 and requests.md); a focusable footer count and a "still running" turn summary;
   - P2: `craft -p` waits for monitors (10-minute ceiling); stop a session's monitors and shells on cancel, archive, delete or child stop; notice quality.
6. WP12 T5: compaction, agents and replay for memory. It starts after T4.
7. TUI follow-ups:
   - the `/tasks` shell rows and Ctrl+B;
   - the messaging UI (`/peers`, message lines);
   - the `/context` breakdown and priced cost;
   - `/agents` from `agent.definitions.list`.
8. `permission.update_policy` on the daemon.
9. Deterministic timing tests, and the SQLite writer starvation finding.
10. The 49 broken rustdoc links.
11. The visual tmux parity gate (`docs/tui/parity-verification.md`).

## Open owner questions

- Should the reject option in the approval prompt say "craft" or, as Claude Code does, "Claude"?

## Environment notes

- On 2026-12-03 the disk was 86% full and the load was about 23. Agents run targeted tests and use `CARGO_INCREMENTAL=0` when disk is tight.
- Fable's quota reportedly resets on 2026-12-04. If Fable is rate limited, relaunch agents on Opus from their `HANDOFF.md`.
