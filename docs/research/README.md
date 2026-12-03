# Research and studies index

Every research or study finding for `craft` is recorded in this repository.
Scratch material produced during a study (cloned upstream sources, sandboxes,
raw terminal recordings) lives outside the repo under `/root/.cache/` and is
not authoritative; anything a decision relies on is copied here.

Evidence labels used throughout: **Observed** (seen hands-on in a terminal),
**Source** (read in upstream source at a cited path and commit),
**Documented** (official documentation, URL cited), **Unverified**,
**Recommendation**.

## Architecture research (Wave 0)

| Document | Subject | Status |
|---|---|---|
| [codex-architecture.md](codex-architecture.md) | OpenAI Codex app-server architecture | complete |
| [opencode-architecture.md](opencode-architecture.md) | OpenCode server/client architecture | complete |
| [architectural-comparison.md](architectural-comparison.md) | Codex vs OpenCode vs Craft | complete |
| [architectural-decisions.md](architectural-decisions.md) | Decision index, roadmap, risk register | complete |

## Terminal UI research

| Document | Subject | Method | Status |
|---|---|---|---|
| [../tui/ux-research.md](../tui/ux-research.md) | Claude Code TUI: layout, composer, rendering, tools, permissions, commands, status, tmux | hands-on (tmux, isolated sandbox) + docs | complete |
| [../tui/animation-research.md](../tui/animation-research.md) | Claude Code TUI motion: timings, glyph cycles, redraw strategy | timed byte-stream recordings | complete |
| [../tui/agent-hub-research.md](../tui/agent-hub-research.md) | Claude Code Agent Hub (`claude agents`) + Craft hub design (§10, §10.15), model-backed verification incl. subagents (§13; captures in `../tui/research-captures/subagents/isolated-hub/`) | hands-on (isolated config started by the owner) + docs | complete (hub reopen in the same config: Documented only) |
| [tui/codex-tui-features.md](tui/codex-tui-features.md) | Codex CLI TUI feature inventory (465 rows) | source + partial hands-on | complete (live model output not observed) |
| [tui/deepseek-harness-tui-features.md](tui/deepseek-harness-tui-features.md) | "DeepSeek harness": Codewhale (primary, ~50% confidence), official harness + dsh-TUI | desk study (source + docs) | complete; identification needs owner confirmation |
| [tui/opencode-tui-features.md](tui/opencode-tui-features.md) | OpenCode v2.4.3 TUI inventory (~1,500 rows, 251 keybinding ids, 50 slash commands), multi-client attach, staged undo/redo, steer vs queue, Craft gap mapping | source + docs + isolated hands-on (37 captures in `tui/captures/opencode/`) | complete |
| [tui/claude-code-tui-features.md](tui/claude-code-tui-features.md), [../tui/claude-code-hands-on-journal.md](../tui/claude-code-hands-on-journal.md), [../tui/claude-code-parity.md](../tui/claude-code-parity.md) | Claude Code full inventory, 110-source survey ([tui/handoff/survey-sources.md](tui/handoff/survey-sources.md)), 51 hands-on trials (incl. Monitor, local plugins), **parity matrix** (278 rows, P0–P3, work packages WP1–WP10) | survey + hands-on | complete |
| [tui/claude-code-subagents.md](tui/claude-code-subagents.md) | Claude Code subagents: spawning (Agent tool, built-in and custom types, background/foreground, worktrees, limits, SendMessage, forks, teams) and their display (agent panel, tasks dialog, detail view, notices, hub row), plus the Craft child-session mapping and TUI spec | docs (68 rows) + owner-authorised live view of a session with ~16 agents (23 rows, 13 captures in `../tui/research-captures/subagents/live-craft-session/`) | complete (foreground/nested/failed rendering Unverified) |
| [tui/claude-code-usage.md](tui/claude-code-usage.md) | Claude Code usage, cost, limits and context: `/usage` (`/cost`, `/stats`) tabs, Session block, `Prompt cache` line, plan bars and breakdown, usage credits, `/context` grid and categories, limit messages and the wait-and-continue banner, status line `cost` / `context_window` / `rate_limits` / `prompt_cache`, headless `result` and `modelUsage`, OTel counters, differences by sign-in; Craft gap list (price table missing, so cost is always 0). Verbatim changelog entries in [tui/source-notes/claude-code-usage-changelog-extract.md](tui/source-notes/claude-code-usage-changelog-extract.md) | docs and changelog desk study (docs up to 2.1.335) joined with earlier hands-on captures (2.1.333, gateway, no claude.ai account) and a read of Craft code on `14ec5d2` | complete; plan-limit rendering not observed (needs a subscription session) |

Supporting material:

- [tui/handoff/](tui/handoff/) — handoff summaries written when a study changed hands (model switch / quota).
- [tui/source-notes/](tui/source-notes/) — detailed source-study notes with `path:line@commit` evidence, used to build the inventories: Codex composer, rendering, approvals/modes, sessions/layout, chrome/motion, keymap/config/extensions; OpenCode CLI/headless/attach. Line numbers may be off by one or two where stated.
- [../tui/research-captures/](../tui/research-captures/) and [tui/captures/](tui/captures/) — trimmed, privacy-scrubbed terminal captures.

## Provider and live-endpoint studies

| Document | Subject | Status |
|---|---|---|
| [../development/live-testing.md](../development/live-testing.md) | Live record/replay against the local Anthropic-compatible endpoint; proxy deviations; adapter findings | complete (OpenAI-compatible recordings in progress) |
| [../development/provider-testing.md](../development/provider-testing.md) | Provider test doubles (PRD 03) | complete |

## Skills ecosystem

| Document | Subject | Status |
|---|---|---|
| [skills-cli-study.md](skills-cli-study.md) | `npx skills` CLI (skills@1.9.1): commands, install targets, `skills-lock.json` v2 hash (independently reproduced), telemetry, implications for `craft-skills`; evidence in [skills-cli/](skills-cli/) | complete |

Correction found hands-on: global `universal` installs land in `~/.agents/skills/`,
not `~/.config/agents/skills/` as the package docs say.

## Where findings become decisions

- Process and engineering lessons from building craft with parallel agents: [../development/lessons-learned.md](../development/lessons-learned.md).

- ADRs in [../adr/](../adr/) (0013 TUI dependencies, 0014 approval flow, 0015 ephemeral stream delivery, …).
- Capability backlog and wave status: [../../prds/02-wave-plan.md](../../prds/02-wave-plan.md).
- Acceptance status: [../development/acceptance-matrix.md](../development/acceptance-matrix.md).
