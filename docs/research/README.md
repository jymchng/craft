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
| [../tui/agent-hub-research.md](../tui/agent-hub-research.md) | Claude Code Agent Hub (`claude agents`) + Craft hub design (§10) | hands-on + docs | model-backed verification in progress |
| [tui/codex-tui-features.md](tui/codex-tui-features.md) | Codex CLI TUI feature inventory (465 rows) | source + partial hands-on | complete (live model output not observed) |
| [tui/deepseek-harness-tui-features.md](tui/deepseek-harness-tui-features.md) | "DeepSeek harness": Codewhale (primary, ~50% confidence), official harness + dsh-TUI | desk study (source + docs) | complete; identification needs owner confirmation |
| [tui/opencode-tui-features.md](tui/opencode-tui-features.md) | OpenCode v2.4.3 TUI inventory (~1,500 rows, 251 keybinding ids, 50 slash commands), multi-client attach, staged undo/redo, steer vs queue, Craft gap mapping | source + docs + isolated hands-on (37 captures in `tui/captures/opencode/`) | complete |
| [tui/claude-code-subagents.md](tui/claude-code-subagents.md) | Claude Code subagents: spawning (Agent tool, built-in and custom types, background/foreground, worktrees, limits, SendMessage, forks, teams) and their display (agent panel, tasks dialog, detail view, notices, hub row), plus the Craft child-session mapping and TUI spec | docs (68 rows) + owner-authorised live view of a session with ~16 agents (23 rows, 13 captures in `../tui/research-captures/subagents/`) | complete (foreground/nested/failed rendering Unverified) |
| tui/claude-code-tui-features.md, ../tui/claude-code-hands-on-journal.md, ../tui/claude-code-parity.md | Claude Code full inventory, blog survey, hands-on trials (incl. Monitor, plugins), **parity matrix** | survey + hands-on | in progress |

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
| skills-cli-study.md | `npx skills` CLI (skills@1.9.1): commands, install targets, `skills-lock.json` v2 hash, hands-on with a copy of the owner's skills | in progress |

Findings recorded in `prds/02-wave-plan.md` (status log) until the study lands:
generic `universal` target installs to `.agents/skills/` (project) and
`~/.config/agents/skills/` (global); local-path sources supported; documented
lock hash with test vectors; telemetry off via `DISABLE_TELEMETRY=1`.

## Where findings become decisions

- ADRs in [../adr/](../adr/) (0013 TUI dependencies, 0014 approval flow, 0015 ephemeral stream delivery, …).
- Capability backlog and wave status: [../../prds/02-wave-plan.md](../../prds/02-wave-plan.md).
- Acceptance status: [../development/acceptance-matrix.md](../development/acceptance-matrix.md).
