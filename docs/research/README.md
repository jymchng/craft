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
| [sxh-exchange.md](sxh-exchange.md) | Split of Claude Code studies with the sxh project; read sxh `docs/cc-parity/research/craft-exchange.md` before any new study | active |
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
| [tui/claude-code-tui-features.md](tui/claude-code-tui-features.md), [../tui/claude-code-hands-on-journal.md](../tui/claude-code-hands-on-journal.md), [../tui/claude-code-parity.md](../tui/claude-code-parity.md) | Claude Code full inventory, 110-source survey ([tui/handoff/survey-sources.md](tui/handoff/survey-sources.md)), 51 hands-on trials (incl. Monitor, local plugins), **parity matrix** (305 rows, P0–P3, work packages WP1–WP11) | survey + hands-on | complete |
| [tui/claude-code-subagents.md](tui/claude-code-subagents.md) | Claude Code subagents: spawning (Agent tool, built-in and custom types, background/foreground, worktrees, limits, SendMessage, forks, teams) and their display (agent panel, tasks dialog, detail view, notices, hub row), plus the Craft child-session mapping and TUI spec | docs (68 rows) + owner-authorised live view of a session with ~16 agents (23 rows, 13 captures in `../tui/research-captures/subagents/live-craft-session/`) | complete (foreground/nested/failed rendering Unverified) |
| [tui/claude-code-messaging.md](tui/claude-code-messaging.md) | Claude Code agent-to-agent and session-to-session messaging: `SendMessage`/`ListAgents`, queued vs resumed delivery, sibling and team mailboxes, cross-session framing and consent, hub peek reply and footer counts; Craft today (`turn.steer`, `agent.*`, no message item) and the recommended design (durable `agent_message` item, attribution envelope, addressing, replies, protocol, TUI); parity rows `MSG-01`…`MSG-27` in work package WP11 | docs (45 findings) + isolated-hub probes (37 findings incl. two-session messaging and agent teams; 41 captures in `../tui/research-captures/messaging/`) | complete; `@name` typeahead, held-message dialog, delivery guards, task claiming and shutdown protocol Unverified |
| [tui/claude-code-composer-keys.md](tui/claude-code-composer-keys.md) | Claude Code composer Up/Down, history and queued messages: state table (composer x queue x cursor x key, 47 cells, each labelled), craft's actual behaviour per cell with code references, 25 numbered differences with recommended behaviour and priority, acceptance criteria, unresolved cells; changelog extract in [tui/source-notes/](tui/source-notes/claude-code-composer-keys-changelog-extract.md); owner-run probe `scripts/research/probe-composer-keys.sh` | docs + changelog + issues + earlier captures + craft code reading (no live session) | complete; open cells (section 6) await the owner-run probe |
| [tui/claude-code-memory.md](tui/claude-code-memory.md) | Claude Code memory: `CLAUDE.md` family (locations, imports, rules, on-demand loading), auto memory (typed files, `MEMORY.md` index, caps, staleness), subagent and team memory, compaction and resume, API `memory` tool and context editing; Craft gap map; **recommended daemon-owned design** and **WP12 "Memory"** (six tasks, migrations `0020`-`0022`) | docs (35 rows) + isolated-hub hands-on read from the session transcripts (22 rows, 13 captures in `../tui/research-captures/memory/`) | complete (recall/extraction sidecars, `/init`, resume Unverified) |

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
