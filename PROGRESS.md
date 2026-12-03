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
| `aaa3567c50192b347` | Fable | Integration wave 2: 9 merges, regenerated files, full gate, `Cargo.lock`, secret scan | Merges 1–8 done (merge 8 = WP12 T2 instructions, `d602019`, pushed). Merge 9 (T3 memory service) and the gate remain. Known gate issue: clippy `collapsible_match` in `craft-provider/src/sse.rs:170` on clippy 0.1.95. |
| `a802bc8e44792d276` | Fable | WP12 T4: memory tool, FTS index `0021`, recall, verifier, worker memory | Implemented (`ccfa39e`). Relaunched 2026-12-03 to re-run stale tests, merge `integration-wave-1`, and run the gates. |
| `a0fdbcacbddc610af` | Fable | Skills `allowed-tools` as pre-approval, plus the narrowing-removal docs sweep | **Finished** (`2927e4e`, pushed). Test matrix complete; fmt, clippy (`--no-deps`) and targeted tests green. At the wave 3 merge, take wave 2's version of `session.rs`, `overlay_on`, `new_child` and `adapters/delegation.rs` (this branch still has the old parent clamps and the `budgets_clamp_to_the_remainder` test, which wave 2 removed). Delete its `HANDOFF.md` at merge. |
| `research-monitor-study` | Sonnet | Study Claude Code's Monitor; update parity §2.8; write a gap list | **Finished** (`083e44b`, pushed; docs only). §2.8 now has 38 Monitor/background rows; totals recomputed to 306 rows. Waiting for wave 3. |
| Fable worktree (scratch workspace) | Fable | Per-session scratch workspace: ADR, permissions source `scratch`, context, lifecycle, protocol | Launched 2026-12-03, based on wave 2 `14ec5d2`. |
| `aae1539cf5fdcb08f` | Sonnet | Study Claude Code's `/effort`; expand the effort rows of the parity matrix; write a gap list | **Finished** (`5425b7e`, pushed; docs only). Replaced 3 rows with 27 (net +24); study §9 has gaps G1–G18. Waiting for wave 3. |
| `a22bc0fe633ff00d3` | Sonnet | Study Claude Code's `/usage` family; expand the usage rows of the parity matrix; gap list | **Finished** (`34751e1`, pushed; docs only). 11 rows expanded to 39, plus 1 new (net +29); backlog in study §7. Based on `14ec5d2`: merge 7 later added priced/unpriced fields to `session.usage`, but there is still no price table or cost estimator, so its main finding stands. Waiting for wave 3. |
| `a855fdbf02ff61297` | Sonnet | Composer Up/Down and queue spec | **Finished** (`738d9a4`, pushed; docs only). 47 spec cells, 25 differences; 6 rows has→partial, 2 new missing rows (no §4.1 recount). Probe `scripts/research/probe-composer-keys.sh` is owner-run, not yet run. |
| Fable worktree (composer key parity) | Fable | Implement the P1/P2 differences from the composer-keys spec. Covers Esc delivering the queue and Esc Esc clearing a draft, which change existing craft behaviour to match Claude Code. | Launched 2026-12-03, based on `738d9a4`. |
| Sonnet worktree (subagent panel, hands-on) | Sonnet | Isolated Claude Code 2.1.335: spawn 3 agents; capture the `main` and agent rows below the prompt, Down and Enter navigation, the panel staying while attached, return to `main`, switching agents; parity rows and gap list | Launched 2026-12-03, based on wave 2. Own config, sandbox and tmux socket; never the owner's sessions. If the launch is refused, it writes the owner-run `scripts/research/probe-subagent-panel.sh`. |
| `a3b0f239e013dd182` | none | WP12 T6: `/memory`, `/remember`, `craft memory` | Finished (`3b48953`). Waiting for wave 3. Before merging, re-bless the generated docs and check the protocol method count. |

## Next

1. When wave 2 is green: review it, fast-forward `main`, tag `integration-wave-2`, push.
2. Integration wave 3: T4, T6, skills pre-approval, the scratch workspace, and the Monitor, effort and usage studies. Reconcile the parity §4.1 totals once over every branch's rows (the studies each recounted separately; the true base at `14ec5d2` was 283 rows).
3. End-user install and release (WP-REL, see the plan's 2026-12-03 entry): top-level `install.sh`, a release dry run, then the first tag, an install smoke job, and bare `craft` autostarting the daemon.
4. Match Claude Code's user-message band. This waits for the owner to run `scripts/research/capture-user-message.sh`.
5. Monitor parity gaps (study §16), after wave 3:
   - P0: a TUI task list and detail view for monitors (output from `process.logs`, `x` to stop);
   - P1: wake input rendered as system rows; no-human-input framing and an origin kind on wake turns (security: monitor output currently arrives with user authority); tell the model when a user stops a task (correct ADR 0024, background-work §5 and requests.md); a focusable footer count and a "still running" turn summary;
   - P2: `craft -p` waits for monitors (10-minute ceiling); stop a session's monitors and shells on cancel, archive, delete or child stop; notice quality.
6. Effort parity gaps (effort study §9), after wave 3:
   - P1: the Anthropic adapter sends `output_config.effort` and adaptive thinking instead of a fixed `thinking.budget_tokens` (confirmed in `anthropic/wire.rs:263`); levels `low`–`max` with per-model support, defaults and fallback; a `/effort` command and slider; display the level; a saved per-model default with `max` session-only; `--effort` and an env var; subagent effort without collapsing `xhigh`/`max`;
   - P2: `ultrathink` per-turn override, skill `effort:` frontmatter, effort in hooks and status JSON, a thinking toggle;
   - fix `docs/tui/ux-research.md` §7 (the effort level is shown in the header and spinner).
7. Usage parity gaps (usage study §7), after wave 3:
   - P1: a price table and a `CostEstimator` wired in the daemon, with `[pricing]` overrides; until then nothing shows `$0.0000` (the turn summary and the status segment hide cost when unpriced); session-lifetime cost with the child roll-up (`include_children: true`); per-category context reported by the runtime for a `/context` grid; API and wall duration in `session.usage` (`UsageRecord.duration_ms` exists); cache-write tokens kept (dropped in `runtime/agent/model.rs` `to_tokens`);
   - P2: headless `modelUsage` and `duration_api_ms`; `--max-budget-usd` (today `max_cost_micro_usd` is never enforced because cost is 0); provider rate-limit headers and retry state in the TUI; `/stats`; a live token counter; OTel counters (check the suspected `craft_provider_tokens_total` double count).
8. WP12 T5: compaction, agents and replay for memory. It starts after T4.
9. TUI follow-ups:
   - the `/tasks` shell rows and Ctrl+B;
   - the messaging UI (`/peers`, message lines);
   - the `/context` breakdown and priced cost;
   - `/agents` from `agent.definitions.list`.
10. `permission.update_policy` on the daemon.
11. Deterministic timing tests, and the SQLite writer starvation finding.
12. The 49 broken rustdoc links.
13. The visual tmux parity gate (`docs/tui/parity-verification.md`).

## Open owner questions

- Run the owner-only probes when convenient: `scripts/research/capture-user-message.sh` (user-message band) and `scripts/research/probe-composer-keys.sh` (composer cells marked Inferred or Unknown).

- Should the reject option in the approval prompt say "craft" or, as Claude Code does, "Claude"?

## Environment notes

- On 2026-12-03 the disk was 86% full and the load was about 23. Agents run targeted tests and use `CARGO_INCREMENTAL=0` when disk is tight.
- Fable's quota reportedly resets on 2026-12-04. If Fable is rate limited, relaunch agents on Opus from their `HANDOFF.md`.
