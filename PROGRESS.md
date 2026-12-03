# craft: current progress

The coordinating agent keeps this snapshot current (see `CLAUDE.md` §5.4). The dated decision log is in [`prds/02-wave-plan.md`](prds/02-wave-plan.md). Owner rules are in [`docs/development/lessons-learned.md`](docs/development/lessons-learned.md) §1 and `CLAUDE.md` §5.3–5.4.

**Last updated:** 2026-12-03, progress save requested by the owner

## `main`

- Head: the commit that adds this file (the previous head was `bed0b3a`).
- The latest integration tag is `integration-wave-1` (`8398e6a`), a local tag. Its full gate passed: 3547 tests, 0 failed.

## Wind-down (owner, 2026-12-03)

The owner asked to wind down: no new agents. The four running agents finish their current work:
- integration wave 2 (the full gate);
- the scratch workspace;
- composer key parity;
- configuration profiles.

When the wave 2 gate is green, the coordinator reviews it, fast-forwards `main`, and tags `integration-wave-2`. Everything under **Next** is for a later session, starting with integration wave 3.


**Status (2026-12-03):** step 1 done. Wave 2 `6e5df41` was merged into `main` as `a95b7b1` (a merge, not a fast-forward, because `main` had 30 coordinator doc commits; the only conflict was `prds/02-wave-plan.md`, both sides kept), tagged `integration-wave-2` and pushed. Wave 2 gate: fmt passes; the TUI docs regeneration made no change; the workspace tests ran once in full (3923 passed, 28 failed), then each failing binary was fixed or re-run alone. Still failing, for environmental reasons: 3 `container_docker` tests (container root with cap-drop ALL cannot write the uid-1000 0700 temp dir). Known: `craft-cli` pid-file tests fail under umask 0002 (pass under 022), which goes to the runtime-dir branch. Clippy is no longer a gate; the style commits `b80324a` and `d3a4891` are kept but were never confirmed by clippy.
Step 2 in progress (moved to Opus after Fable's rate limit; Fable resets Dec 9, 9pm Europe/Berlin): composer, profiles and scratch resumed (Fable), each merging `main` `a95b7b1` first; the runtime-dir implementation was launched (Fable, new worktree) from sxh's `runtime-dirs.md` porting spec and craft's captures (`fd59aae`), and it includes the umask fix.

**ALL WORK STOPPED (2026-12-03, owner instruction).** No agent is running. Every branch is pushed. Wave 2.5 was not integrated. Ready: composer key parity `b4bbf3f`. Unfinished: scratch `930cb77`, runtime dirs `1519696`, profiles `95b86b8`. Open owner question: should profiles be part of wave 2.5? Fable resets Dec 9, 9pm Europe/Berlin.

**Owner plan (2026-12-03), after the wind-down:**
1. Merge wave 2 into `main`, tag `integration-wave-2`, push.
2. Resume three branches, each merging the final wave 2 first, on Fable (Opus if Fable is rate limited):
   - composer key parity (`aabdec75e8df7b805`);
   - configuration profiles (`af21a48f7f3fd7761`);
   - scratch workspace (`a78ae0a155fc4dc20`).
3. Also for wave 2.5 (owner request, 2026-12-03): the daemon-directory implementation (Fable, `a02fbd282e9bbe994`). It is built from sxh's RUNDIR-1 study `runtime-dirs.md` (landed, with a porting spec) and craft's captures; the craft study agent is not relaunched. This covers runtime-dir resolution with an ownership check and fallbacks, warnings with remedies, and lock and stale-socket recovery. On this machine `XDG_RUNTIME_DIR=/run/user/0` is root's, so craft's default runtime dir is unusable for uid 1000.
4. When all four are finished and green, integrate them as **wave 2.5** into `main`, tag `integration-wave-2.5`, and push.
5. Then stop. Nothing else starts; everything under **Next** waits for a later session.

## In flight

Every worktree is under `.claude/worktrees/agent-<id>/` on branch `worktree-agent-<id>`, with a committed `HANDOFF.md`.

| Branch `worktree-agent-…` | Model | Task | State |
|---|---|---|---|
| `aaa3567c50192b347` | Fable | Integration wave 2 | **Done.** `6e5df41` merged into `main` as `a95b7b1`, tagged `integration-wave-2`. |
| `a802bc8e44792d276` | Fable | WP12 T4: memory tool, FTS index `0021`, recall, verifier, worker memory | **Finished** (`ccfba1a`, pushed). Merged `integration-wave-1`; targeted tests, clippy on 11 crates and fmt are green; 136 methods and 96 event types regenerated. Reverted 1470 accidental mode flips (`e35204d`; verified none remain). At wave 3: keep wave 2's `craft-provider/src/sse.rs` clippy fix (`b80324a`) over this branch's `0cb30e5`, and re-bless the generated docs. |
| `a0fdbcacbddc610af` | Fable | Skills `allowed-tools` as pre-approval, plus the narrowing-removal docs sweep | **Finished** (`2927e4e`, pushed). Test matrix complete; fmt, clippy (`--no-deps`) and targeted tests green. At the wave 3 merge, take wave 2's version of `session.rs`, `overlay_on`, `new_child` and `adapters/delegation.rs` (this branch still has the old parent clamps and the `budgets_clamp_to_the_remainder` test, which wave 2 removed). Delete its `HANDOFF.md` at merge. |
| `research-monitor-study` | Sonnet | Study Claude Code's Monitor; update parity §2.8; write a gap list | **Finished** (`083e44b`, pushed; docs only). §2.8 now has 38 Monitor/background rows; totals recomputed to 306 rows. Waiting for wave 3. |
| `a78ae0a155fc4dc20` | Opus | Per-session scratch workspace (ADR 0030) | **Stopped by the owner** (2026-12-03). Pushed at `930cb77` (the last commit is a coordinator WIP: `cargo fmt` reformatted 13 files, unverified). The gates the agent passed are recorded in `HANDOFF.md` (`ca7fadc`); bless regenerated nothing; `fmt --check` was not re-run. |
| `aae1539cf5fdcb08f` | Sonnet | Study Claude Code's `/effort`; expand the effort rows of the parity matrix; write a gap list | **Finished** (`5425b7e`, pushed; docs only). Replaced 3 rows with 27 (net +24); study §9 has gaps G1–G18. Waiting for wave 3. |
| `a22bc0fe633ff00d3` | Sonnet | Study Claude Code's `/usage` family; expand the usage rows of the parity matrix; gap list | **Finished** (`34751e1`, pushed; docs only). 11 rows expanded to 39, plus 1 new (net +29); backlog in study §7. Based on `14ec5d2`: merge 7 later added priced/unpriced fields to `session.usage`, but there is still no price table or cost estimator, so its main finding stands. Waiting for wave 3. |
| `a855fdbf02ff61297` | Sonnet | Composer Up/Down and queue spec | **Finished** (`738d9a4`, pushed; docs only). 47 spec cells, 25 differences; 6 rows has→partial, 2 new missing rows (no §4.1 recount). Probe `scripts/research/probe-composer-keys.sh` is owner-run, not yet run. |
| `aabdec75e8df7b805` | Opus | Composer key parity | **Ready for wave 2.5** at `b4bbf3f` (Opus), verified by the coordinator: wave 2 merged in, `HANDOFF.md` deleted, lock identical to `main`'s. fmt passes; `craft-tui` lib 456 passed and all 9 integration test files passed (the animation timing test flaked once under load). Remaining, needing the daemon or protocol: `!` shell mode, in-place removal of an interrupted turn, a daemon-owned queue, MSG-27, image chips. |
| `a2b199d970fa53762` | Sonnet | Hands-on subagent panel study (isolated Claude Code 2.1.335) | **Finished** (`9939bf0`, pushed; docs and 44 captures). New study `claude-code-subagent-panel.md`; parity rows PNL-01–08 added, one row changed from has to partial (no §4.1 recount). Waiting for wave 3. |
| `af21a48f7f3fd7761` | Opus | Configuration profiles (ADR 0031) | **Stopped by the owner** (2026-12-03) at `95b86b8`, pushed, worktree clean. All nine ADR 0031 steps are written. Tests pass for `craft-config`, `craft-domain`, `craft-application` (`da7b20d`) and the `craft-protocol` fixtures (`95b86b8`). Not yet compiled or tested: `craft-client`, `craft-server` (plus bless), `craft-daemon` (plus e2e), `craft-cli`, `craft-tui` (plus snapshot and docs). Docs written. `HANDOFF.md` lists the order. Not restarted; waiting for the owner. |
| `a02fbd282e9bbe994` | Opus | Runtime and daemon directory parity (wave 2.5) | **Stopped by the owner** (2026-12-03). Pushed at `1519696` (handoff: daemon tests green). Remaining work is in `HANDOFF.md`. |
| `ab4f6cf43c25e4c54` | Sonnet | Daemon directories study | **Failed** after 14 min, nothing written up; the coordinator saved the raw captures (`fd59aae`, pushed). Not relaunched: sxh RUNDIR-1 is the reference. |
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
8. Subagent panel parity (panel study §9). Start after composer key parity lands, since both change TUI dispatch:
   - P1: focus stays on the panel after Enter, so Up/Down switch between `main` and agents directly (PNL-01); `x` stops at once with no confirmation, Claude Code's stopped-row format, and `x` on the viewed row types into the composer (PNL-02);
   - P2: Ctrl+X Ctrl+K stop-all with a second-press confirm (PNL-03); layout: the mode line as footer, a blank line, `● main`, then agent rows, with a focus hint that replaces the footer (PNL-04); colours, and the agent description as a chip on the composer's rule (PNL-05); blocked-row text `waiting on N shells, M monitors` and the pill kinds (PNL-06);
   - P3: the finished-row and `/tasks to see subagents` hints; the `Completed` group (PNL-07, PNL-08).
9. WP12 T5: compaction, agents and replay for memory. T4 is done; start it after the wave 2 gate, on wave 2 plus T4.
10. TUI follow-ups:
   - the `/tasks` shell rows and Ctrl+B;
   - the messaging UI (`/peers`, message lines);
   - the `/context` breakdown and priced cost;
   - `/agents` from `agent.definitions.list`.
11. `permission.update_policy` on the daemon.
12. Deterministic timing tests, and the SQLite writer starvation finding.
13. The 49 broken rustdoc links.
14. The visual tmux parity gate (`docs/tui/parity-verification.md`).

## Shared research with sxh

Shared private repo: `jymchng/claude-code-parity-research`. craft's research is under `craft/` (snapshot `c5948ce`, 2026-12-03); refresh it after each new study.

Before any Claude Code study, read `/root/golang_projects/sxh/docs/cc-parity/research/craft-exchange.md` (the shared index) and craft's reply `docs/research/sxh-exchange.md`. The user-message band colours are now known from sxh (dark `rgb(55,55,55)`), so the owner capture is no longer needed.

## Open owner questions


- Run the owner-only probes when convenient: `scripts/research/capture-user-message.sh` (user-message band) and `scripts/research/probe-composer-keys.sh` (composer cells marked Inferred or Unknown).

- Should the reject option in the approval prompt say "craft" or, as Claude Code does, "Claude"?

## Owner decisions this session

- 2026-12-03: **scratch shell pre-approval stays on by default** (`files_and_shell`, full user rights). The coordinator removed clippy from the scratch `HANDOFF.md` with the owner's explicit approval, after the classifier had refused the agent's own edit.
- 2026-12-03: **no clippy checks.** Clippy was removed from the gates in `CLAUDE.md` and `AGENTS.md`. CI (`.github/workflows/ci.yml`, a `clippy` job) and `make clippy` still have it, pending the owner's confirmation.

## Backups

On 2026-12-03 every local `worktree-agent-*` branch that is not on origin was checked: each is already merged into `main` or wave 2, except `ae7041c72f38af251`, which must never be pushed.

## Environment notes

- 2026-12-03: the disk filled up and the four Opus agents stopped on connection errors. The coordinator deleted the build output (`target/`) of every idle worktree (wave 2, T4, T6, skills, `af1ffad043e19a273`, `a45896cd98b9da907`, `integrate-runtime`) and killed three orphaned `fake_daemon_entry` test processes left by wave 2. The root disk went from 92% to 62% used (446G free). All four agents were resumed. Active worktrees each build their own `target/` (3–10G each); clean idle worktrees' `target/` after each wave.

- On 2026-12-03 the disk was 86% full and the load was about 23. Agents run targeted tests and use `CARGO_INCREMENTAL=0` when disk is tight.
- Fable's quota reportedly resets on 2026-12-04. If Fable is rate limited, relaunch agents on Opus from their `HANDOFF.md`.
