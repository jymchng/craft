# Claude Code ↔ Craft parity matrix

- Status: **incomplete and provisional — handed off on 2026-12-01.** Rows exist for the areas the
  first researcher inventoried; areas listed in §3 have no rows yet. Handoff notes:
  `docs/research/tui/handoff/claude-code-handoff.md`
- Inventory behind the rows: `docs/research/tui/claude-code-tui-features.md`
- Trial ids (`T-…`): `docs/tui/claude-code-hands-on-journal.md`

## 1. How to read this

**Evidence**: `T-…` = observed in a trial of this study; `UX §n` / `Anim §n` = observed in
`docs/tui/ux-research.md` / `docs/tui/animation-research.md`; `Doc(slug)` = official documentation
page `https://code.claude.com/docs/en/<slug>`; `Help` = `claude --help` output; `Claim(S#)` = blog
or issue only (`docs/research/tui/handoff/survey-sources.md`), unverified.

**Craft status**: `has` / `partial` / `missing` / `n/a`.

> **Caveat on the status column.** The planned code inspection (`crates/craft-tui`,
> `crates/craft-cli`, `crates/craft-protocol`, `docs/api/implementation-status.md`,
> `docs/architecture/tui.md`, PRD 06/07) was **not carried out** before the handoff. Statuses are
> derived only from: the protocol mapping in `docs/tui/ux-research.md` §14 (methods named there
> exist on `main` as of that study), its §14.10 list of missing capabilities, the "Capability
> backlog" and daemon findings in `prds/02-wave-plan.md`, and the Craft facts in the research
> brief. Every TUI-side status carries `(U)` = unverified against code; the TUI interface is being
> rewritten on another branch. Daemon-side `missing` entries that come from the capability backlog
> are reliable; daemon-side `has` entries mean "a protocol method is named in §14", not "tested".

**Needs**: `TUI` = client-only work; `Daemon` = a daemon/protocol capability, named.

**Priority**: P0 core interaction · P1 expected by users · P2 nice to have · P3 skip.

## 2. Matrix

### 2.1 Launch, trust, renderer

| Feature | Evidence | Craft status | What Craft needs | Priority |
|---|---|---|---|---|
| Start interactive UI in cwd | UX §1 | partial (U) — `craft-tui` foundation exists | TUI | P0 |
| Workspace trust dialog before loading project config | UX §10.2, T-LAUNCH-01 | missing (U) | Daemon: workspace trust record; TUI: dialog. Needed once project-scoped hooks/rules/MCP exist | P1 |
| Trust dialog enumerates pre-approved rules, hooks, MCP | T-LAUNCH-01 | missing | Daemon: read-only policy/extension listing per workspace (policy listing is in the capability backlog) | P1 |
| Project MCP server approval dialog | T-MCP-01 | missing | Daemon: MCP client support + per-workspace server approval | P2 |
| Continue most recent / resume by id or name at launch | Help, Doc(sessions) | partial (U) — `session.list`, `session.attach`, `session.resume` exist; CLI flags unverified | TUI/CLI flags | P0 |
| Name a session at launch / rename | Doc(sessions) | partial — `session.update` accepts title | TUI/CLI | P1 |
| Start in a permission mode | Help | missing — no approval modes | Daemon: session approval mode | P1 |
| Safe mode (all customisations off) | Help | missing (U) | TUI + Daemon flag once extensions exist | P2 |
| Classic inline renderer (scrollback-based) | UX §2 | n/a — Craft chose an alternate-screen app (UX §14.1) | — | P3 |
| Fullscreen renderer: fixed composer, virtualised transcript | Doc(fullscreen) | partial (U) — design decision in UX §14.1 | TUI | P0 |
| In-app scrolling (PgUp/PgDn, Ctrl+Home/End), auto-follow, jump-to-bottom | Doc(fullscreen) | partial (U) | TUI | P0 |
| Sticky header showing the last prompt scrolled away | Doc(fullscreen) | missing (U) | TUI | P2 |
| Mouse: wheel scroll, click to expand, click to position cursor, select + copy | Doc(fullscreen) | missing (U) | TUI | P1 |
| Clipboard via native tool / tmux buffer / OSC 52 | Doc(fullscreen) | missing (U) | TUI | P1 |
| Transcript mode with `less`-style search | Doc(fullscreen) | missing (U) | TUI | P1 |
| Dump conversation to native scrollback / open in `$EDITOR` | Doc(fullscreen) | missing (U) — suggested in UX §14.1 | TUI | P2 |
| Focus view (prompt, one-line summary, answer) | Doc(commands) | missing (U) | TUI | P2 |
| Side diff panel with per-turn sources | Doc(interactive-mode) | missing | Daemon: workspace diff method (backlog); TUI: panel; per-turn view can aggregate `FileChange` items | P1 |
| Resize repaint, minimum size notice | UX §8.3 | partial (U) — rules in UX §14.6 | TUI | P0 |
| Force redraw key | Doc(interactive-mode) | missing (U) | TUI | P2 |
| Renderer switch command (`/tui`) | Doc(fullscreen) | n/a — single renderer | — | P3 |

### 2.2 Composer

| Feature | Evidence | Craft status | What Craft needs | Priority |
|---|---|---|---|---|
| Multi-line input; Enter submits; Ctrl+J / Alt+Enter / `\`+Enter newline; Shift+Enter when distinguishable | UX §11.2 | partial (U) — specified UX §14.3 | TUI | P0 |
| Emacs editing keys, kill ring, undo | UX §7 | partial (U) | TUI | P0 |
| Kill-ring cycle (Alt+Y) | Doc(interactive-mode) | missing (U) | TUI | P2 |
| Bounded composer height with internal scroll | (Claude Code lacks it: UX §11.1) | partial (U) — specified UX §14.3 | TUI | P0 |
| Prompt history per workspace, Up/Down | UX §11.3 | partial (U) | TUI (local history) | P0 |
| Reverse history search with scope cycling | UX §11.3, Doc(interactive-mode) | partial (U) | TUI | P1 |
| Stash / restore draft (Ctrl+S) | UX §11.3 | missing (U) — "draft safety" specified, stash not | TUI | P1 |
| Recover a cleared draft with Up | Doc(interactive-mode) | missing (U) | TUI | P2 |
| Paste collapse to a placeholder, expand on demand | UX §11.6 | partial (U) — specified | TUI | P1 |
| Image paste as `[Image #N]` chips | Doc(interactive-mode) | missing | Daemon: `file_upload` / image input negotiation; TUI | P2 |
| Invisible-character stripping in pasted prompts | Doc(interactive-mode) | missing (U) | TUI | P2 |
| `/` command completion, two-column list, fuzzy | UX §11.5 | partial (U) — registry specified | TUI | P0 |
| Mid-prompt `/` completion with ghost text | Doc(interactive-mode) | missing (U) | TUI | P3 |
| Argument hint ghost text after a command | T-MCP-02 | missing (U) | TUI | P2 |
| `@` file mention completion | UX §11.5 | missing — backlog: workspace file listing | Daemon: `workspace.list_files`-style method; TUI | P0 |
| `@` agent mention | UX §11.5 | missing (U) | TUI over `agent.list`; daemon delegation (`agent.delegate` not built) | P2 |
| `@` MCP resource mention | T-MCP-04 | missing | Daemon: MCP resources | P3 |
| `!` shell mode with output into context | UX §9.1 | missing — backlog: user shell command into context | Daemon: user-command-into-context method | P1 |
| `:` emoji shortcodes | Doc(interactive-mode) | missing (U) | TUI | P3 |
| `?` shortcut help panel | UX §7 | partial (U) | TUI | P0 |
| External editor for the draft (Ctrl+G) | Doc(interactive-mode) | missing (U) | TUI | P1 |
| Prompt suggestions (ghost next prompt) | Doc(interactive-mode) | missing | Daemon: suggestion generation; low value | P3 |
| Spell check | Doc(interactive-mode) | missing | TUI | P3 |
| Voice dictation | Doc(voice-dictation) | n/a — Anthropic account feature | — | P3 |
| Vim editing mode | Doc(interactive-mode) | missing (U) | TUI | P2 |
| Queue message while busy; queued list | UX §11.4 | partial — `turn.start{queue_if_busy}`, `turn.queued` exist | TUI | P0 |
| Take back queued messages (Up) | UX §11.4 | partial — `turn.cancel` on queued turn | TUI | P1 |
| Send queued now / steer the running turn | Doc(interactive-mode) | partial — `turn.steer` exists; daemon finding: `AgentRunner` ignores the steer inbox | Daemon: honour steer; TUI key | P1 |
| Interrupt with Esc | UX §7 | partial (U) — `turn.interrupt` exists | TUI | P0 |
| Double-press confirmations (Ctrl+C / Ctrl+D exit) | UX §7 | partial (U) | TUI | P0 |
| Per-session prompt-bar colour | Doc(commands) | missing (U) | TUI (local) or session metadata | P3 |

### 2.3 Slash commands

One row per command. `local` = TUI-only.

| Command | Evidence | Craft status | What Craft needs | Priority |
|---|---|---|---|---|
| `/help` | T-CMD-01 | partial (U) | TUI | P0 |
| `/clear` (`/new`) | UX §13.1 | partial (U) — `session.create` | TUI | P0 |
| `/exit` (`/quit`) — detach | T-EXIT-01 | partial (U) — `session.detach`, `client.bye` | TUI | P0 |
| `/resume` | UX §13.1 | partial (U) — `session.list`/`attach`/`subscribe` | TUI picker | P0 |
| `/status` | UX §12.2 | partial (U) — `system.*`, `session.get`, `runtime.get` | TUI | P0 |
| `/model` | UX capture 24 | partial — `model.list`; no durable switch (backlog) | Daemon: session-level model change | P0 |
| `/effort` | Doc(commands) | missing (U) | Daemon: session/turn effort setting (existence unverified) | P1 |
| `/fast` | Doc(fast-mode) | n/a — Anthropic product feature | — | P3 |
| `/permissions` | UX §10.4 | partial — `permission.list`, `permission.update_policy`; no read-only rule listing (backlog) | Daemon: policy listing | P1 |
| `/plan` | UX §10.4 | missing — backlog | Daemon: plan mode | P0 |
| `/compact` | UX §1.6 | missing — backlog | Daemon: manual compaction trigger | P1 |
| `/autocompact` | Doc(commands) | missing (U) | Daemon: compaction threshold setting | P2 |
| `/context` | UX §12.2 | partial — totals only; no per-category accounting (UX §14.10) | Daemon: context accounting | P1 |
| `/usage` (`/cost`, `/stats`) | UX §12.2 | partial — `Turn.token_usage`, `cost_usage` | TUI aggregation; plan limits n/a | P1 |
| `/rewind` (`/checkpoint`, `/undo`) | UX §13.1, Doc(checkpointing) | missing — backlog: rewind/restore of file changes; `checkpoint.list/create` exist | Daemon: checkpoint restore (conversation and files) | P1 |
| `/branch` | Doc(sessions) | partial — `session.fork` exists | TUI command | P1 |
| `/fork` (copy to background) | Doc(agent-view) | partial — `session.fork` + `session.set_execution_mode` | TUI | P2 |
| `/background` (`/bg`) | Doc(agent-view) | partial — sessions are daemon-owned; detach is the default | TUI wording | P1 |
| `/rename` | Doc(sessions) | partial — `session.update{title}` | TUI | P1 |
| `/export` | Doc(sessions) | missing (U) | TUI (render items to text) | P2 |
| `/copy [N]` | Doc(commands) | missing (U) | TUI | P2 |
| `/diff` | UX capture 53 | missing — backlog: workspace diff | Daemon + TUI | P1 |
| `/tasks` (`/bashes`) | UX §9.3, T-MON-02 | partial (U) — `process.list/logs/stop` | TUI | P0 |
| `/agents`, `/list-agents` | UX §9.4 | partial (U) — `agent.list/get`, `session.tree` | TUI | P1 |
| `/subtask` | Doc(commands) | missing — `agent.delegate` not built (daemon finding) | Daemon: delegation with context fork | P2 |
| `/btw` side question | Doc(interactive-mode) | missing | Daemon: ephemeral side query against session context | P2 |
| `/goal` | Doc(goal) | missing | Daemon: goal condition evaluated between turns | P2 |
| `/loop` | Doc(commands) | missing | Daemon: scheduled/recurring turn (`ExecutionMode::scheduled` exists; trigger unverified) | P2 |
| `/recap` | Doc(interactive-mode) | missing | Daemon: summary request; low value | P3 |
| `/config` | UX §12.2 | partial (U) — local TUI config; server config read-only | TUI | P1 |
| `/theme` | UX capture 01 | partial (U) | TUI | P1 |
| `/keybindings` | Doc(keybindings) | partial (U) — registry specified (PRD 06 §14) | TUI | P1 |
| `/statusline` | Doc(statusline) | missing (U) | TUI | P2 |
| `/output-style` | Doc(output-styles) | missing | Daemon: per-session system-prompt profile | P2 |
| `/memory`, `/init` | Doc(memory) | missing (U) — instruction-file loading unverified | Daemon: instruction file discovery + listing | P1 |
| `/hooks` | T-HOOK-01 | missing | Daemon: hook mechanism | P2 |
| `/skills`, `/reload-skills` | T-SKILL-01 | missing | Daemon: skills/prompt-template registry | P1 |
| `/plugin`, `/reload-plugins` | T-PLUG-01 | missing | Daemon: extension packaging (see §2.9) | P2 |
| `/mcp` | T-MCP-01 | missing | Daemon: MCP client | P1 |
| `/sandbox` | Doc(sandboxing) | missing (U) — execution backends exist as a concept; UI absent | Daemon: backend/sandbox policy listing | P2 |
| `/add-dir`, `/cd` | Doc(commands) | missing (U) | Daemon: workspace roots update | P2 |
| `/focus`, `/tui`, `/scroll-speed`, `/color`, `/terminal-setup` | Doc(commands) | missing (U) / n/a for `/tui` | TUI | P2–P3 |
| `/doctor`, `/debug`, `/feedback`, `/bug`, `/release-notes`, `/heapdump` | Doc(commands) | partial (U) — `system.health` exists | TUI + CLI | P2 |
| `/code-review`, `/security-review`, `/simplify`, `/batch`, `/run`, `/verify`, `/deep-research`, `/insights`, `/team-onboarding`, `/update-config`, `/fewer-permission-prompts`, `/workflows` | T-CMD-01 | missing | Bundled skills/workflows: content, not UI. Needs the skills mechanism | P3 |
| `/login`, `/logout`, `/upgrade`, `/usage-credits`, `/passes`, `/privacy-settings`, `/rate-limit-options`, `/mobile`, `/desktop`, `/remote-control`, `/teleport`, `/remote-env`, `/web-setup`, `/schedule`, `/autofix-pr`, `/ultrareview`, `/ship`, `/steward`, `/install-github-app`, `/install-slack-app`, `/chrome`, `/voice`, `/advisor`, `/artifacts`, `/design*`, `/slides`, `/motion`, `/whiteboard`, `/stickers`, `/radio`, `/powerup`, `/import`, `/setup-bedrock`, `/setup-vertex`, `/restart`, `/stop`, `/skill-doctor`, `/auto-mode-setup`, `/claude-*` | Doc(commands) | n/a — Anthropic account, cloud or product-specific | — | P3 |
| Custom command files with `$ARGUMENTS` | T-CMD-02 | missing | Daemon or TUI: prompt-template registry | P1 |
| MCP prompts as commands | T-MCP-02 | missing | Daemon: MCP prompts | P3 |
| Unknown command handled locally | UX §11.5 | partial (U) | TUI | P0 |
| Disabled commands shown with the missing capability | (Craft design, UX §14.5) | partial (U) | TUI over `system.capabilities` | P0 |

### 2.4 Keybindings

| Feature | Evidence | Craft status | What Craft needs | Priority |
|---|---|---|---|---|
| Default keys of UX §7 (submit, newline, editing, history, interrupt, mode cycle, transcript toggle, tasks) | UX §7 | partial (U) | TUI | P0 |
| Named contexts and `namespace:action` registry | Doc(keybindings) | partial (U) — registry in PRD 06 §14 | TUI | P1 |
| User keybindings file, hot reload, `null` unbind | Doc(keybindings) | missing (U) | TUI | P1 |
| Chords (Ctrl+X prefix) | Doc(keybindings) | missing (U) | TUI | P2 |
| Bind a key to a slash command | Doc(keybindings) | missing (U) | TUI | P2 |
| Model picker key (Alt+P), thinking toggle (Alt+T) | Doc(interactive-mode) | missing (U) | TUI + daemon model/effort capability | P2 |
| Background running command (Ctrl+B) | Doc(interactive-mode) | missing | Daemon: move a foreground tool execution to a managed process | P1 |
| Stop all agents (Ctrl+X Ctrl+K twice) | Doc(keybindings) | partial (U) — `agent.cancel` | TUI | P2 |
| Footer navigation (Down to focus counters, Enter open, `x` stop) | UX §9.3, T-MON-02 | missing (U) | TUI | P1 |
| Dialog tab switching, list paging keys | Doc(keybindings) | partial (U) | TUI | P1 |
| Transcript-mode keys (search, prompt jumps) | Doc(fullscreen) | missing (U) | TUI | P1 |
| Selection keys (Shift+arrows), copy | Doc(keybindings) | missing (U) | TUI | P2 |

### 2.5 Rendering, tools, thinking

| Feature | Evidence | Craft status | What Craft needs | Priority |
|---|---|---|---|---|
| Markdown rendering (headings, lists, tables, code, links) | UX §8.2 | partial (U) — specified UX §14.2 | TUI | P0 |
| Streaming text | Anim §4.6 | partial (U) — `stream.notify` deltas merged in daemon and SDK | TUI | P0 |
| Tool call header + result lines with status | UX §9.1 | partial (U) | TUI | P0 |
| Diff rendering with word-level emphasis | UX §9.1 | partial (U) | TUI | P0 |
| Grouping of reads/searches/thinking into one line | UX §9.2 | partial (U) | TUI | P1 |
| Global detailed view (Ctrl+O) | UX §9.2 | partial (U) | TUI | P0 |
| Per-item expand | Doc(fullscreen) | partial (U) — specified UX §14.2 | TUI | P1 |
| Live tail of a running command | UX §9.3 | partial (U) — `tool.execution.output` | TUI | P0 |
| Reasoning summary display | UX §8.1 | partial (U) — `ReasoningSummary` item | TUI | P1 |
| Turn summary line (duration, tokens) | UX §8.1 | partial (U) | TUI | P1 |
| Task checklist (Ctrl+T) | Doc(interactive-mode) | missing (U) — todo tool unverified | Daemon: todo/plan item kind; TUI | P1 |
| MCP call line, skill load line | T-MCP-03, T-SKILL-01 | missing | With MCP / skills | P2 |
| PR/MR badge in footer, issue links | Doc(interactive-mode) | missing | TUI + git host lookup | P3 |
| Session recap after absence | Doc(interactive-mode) | missing | Daemon | P3 |
| Animations and reduced motion | Anim §2–§6 | partial (U) — subsystem in progress | TUI | P1 |

### 2.6 Permissions and modes

| Feature | Evidence | Craft status | What Craft needs | Priority |
|---|---|---|---|---|
| Approval prompt (title, subject, options, comment) | UX §10 | partial (U) — `ApprovalRequest`, `permission.approve/reject` with comment | TUI | P0 |
| Approve with scope (session / workspace / project) | UX §10.2 | partial — `ApprovalScope` exists; daemon finding: `permission.approve` cannot pass a grant scope; no refusal reason | Daemon: scope on approve + refusal reason | P0 |
| Approval decided elsewhere / expiry | (Craft design) | partial (U) | TUI | P0 |
| Permission modes (manual / accept edits / plan / auto / dontAsk / bypass) | UX §10.4, Doc(permission-modes) | missing — backlog | Daemon: server-side approval modes | P0 |
| Mode cycle key and footer indicator | UX §10.4 | missing | TUI after the daemon capability | P0 |
| "Approve and switch mode" options | UX §10.2 | missing | Same | P1 |
| Auto mode with a classifier | Doc(permission-modes) | missing | Daemon: policy evaluator; large | P3 |
| Rules: allow / ask / deny with patterns, project and user scope | T-LAUNCH-01 | partial — `[[permissions.rules]]` in craft-config; listing missing | Daemon: read-only rule listing | P1 |
| Recently blocked list with retry | Doc(permission-modes) | missing | Daemon | P3 |
| Protected paths / critical-path removal prompts | Doc(permission-modes) | partial (U) — `risk_level` on approvals | Daemon policy; TUI warning style | P1 |
| Sandbox configuration UI | Doc(sandboxing) | missing (U) | Daemon | P2 |
| Subagent attribution in prompts | UX §9.4 | partial (U) — `requesting_agent` | TUI | P1 |

### 2.7 Sessions and context

| Feature | Evidence | Craft status | What Craft needs | Priority |
|---|---|---|---|---|
| Durable sessions surviving client exit | (Craft design) | has — daemon-owned sessions, e2e-proven per wave plan | — | P0 |
| Session picker with search, preview, rename, scope filters | UX §13.1, Doc(sessions) | partial (U) | TUI | P0 |
| Multi-client attach to one session | (Claude Code: unsafe, Doc(sessions)) | has — by design | — | P0 |
| Fork / branch | Doc(sessions) | partial — `session.fork` | TUI | P1 |
| Rewind conversation | Doc(checkpointing) | missing | Daemon | P1 |
| Rewind file changes | Doc(checkpointing) | missing — backlog | Daemon | P1 |
| Summarise from / up to a message | Doc(checkpointing) | missing | Daemon: ranged compaction | P2 |
| Automatic compaction with markers | UX §14.10 | partial — automatic exists in the runtime | TUI markers | P1 |
| Manual compaction | UX §1.6 | missing — backlog | Daemon | P1 |
| Context breakdown per category | UX §12.2 | missing | Daemon | P2 |
| Background sessions + overview table (agent view) | Doc(agent-view) | partial — daemon hosts sessions; `session.list`, `session.tree`, `session.set_execution_mode` | TUI: overview grouped by state, peek and reply | P1 |
| Peek and reply without attaching | Doc(agent-view) | missing (U) | TUI over `turn.start` on a non-attached session | P2 |
| Worktree isolation for background sessions | Doc(agent-view) | missing (U) | Daemon | P2 |
| Usage-limit wait and auto-continue | Doc(interactive-mode) | n/a — subscription feature; provider rate-limit retry is a separate daemon concern | — | P3 |
| Remote Control / cloud / teleport / desktop / mobile | Doc(remote-control) | partial — multi-client protocol is the equivalent; no hosted relay | — | P3 |

### 2.8 Monitor and background work

| Feature | Evidence | Craft status | What Craft needs | Priority |
|---|---|---|---|---|
| Background shell: start, footer count, list, detail with live output, stop | UX §9.3 | partial — `process.start/list/logs/stop`, `process.*` events | TUI views | P0 |
| Completion notice re-invokes the agent | UX §9.3 | missing | Daemon: process-exit → turn trigger | P1 |
| Monitor: each output line becomes an event that wakes the agent | T-MON-01 | missing | Daemon: (1) subscription from a managed process's output to a session, (2) event-triggered turn start when idle, (3) batching into the next turn when busy, (4) a durable monitor record (process id, description, deadline, owner session), (5) optional line filter/pattern | P1 |
| Monitor permission prompt reusing shell rules | T-MON-01 | missing | Daemon: same permission as process start | P1 |
| Monitor deadline (default 5 min, max 30 min) with a notice | Doc(tools-reference) | missing | Daemon: deadline on the monitor record | P1 |
| Monitor rows in task list, footer count, "still running" in turn summary | T-MON-01, T-MON-02 | missing | TUI over the monitor record | P1 |
| Stop a monitor by user (`x`) or by the agent | T-MON-02 | partial — `process.stop` | TUI; agent tool | P1 |
| Stream-ended / stopped-by-user transcript entries | T-MON-01, T-MON-02 | missing | Daemon: status items | P1 |
| WebSocket monitor source | Doc(tools-reference) | missing | Daemon | P3 |
| Plugin-declared monitors | Doc(plugins/components) | missing | With plugins | P3 |
| Monitors across resume | Claim(S60) | missing — and an advantage to design in: the daemon can keep the monitor alive | Daemon | P2 |
| Subagents: parallel children, switcher, child transcript | UX §9.4 | partial — `session.tree`, `agent.*` events; child result reporting not implemented (wave plan) | Daemon: child result to parent; TUI views | P1 |
| Agent teams | Doc(agent-teams) | missing | TODO (not inventoried) | P3 |

### 2.9 Extension mechanisms

| Feature | Evidence | Craft status | What Craft needs | Priority |
|---|---|---|---|---|
| Hooks on lifecycle events (command receives JSON, can block) | T-HOOK-01 | missing | Daemon: hook runner at session/turn/tool/approval points; TUI: listing and status text | P2 |
| Skills (model-loaded instruction files) | T-SKILL-01 | missing | Daemon: skills registry + tool; TUI: `/skills` | P1 |
| Custom slash commands | T-CMD-02 | missing | Prompt-template registry (daemon, so all clients share it) | P1 |
| Custom subagent definitions | (file created, not exercised) | missing (U) — agent profiles planned | Daemon | P2 |
| MCP servers: tools, prompts, resources, approval | T-MCP-01…04 | missing | Daemon: MCP client; TUI: `/mcp`, prompt variant | P1 |
| Output styles | Doc(output-styles) | missing | Daemon: session prompt profile | P2 |
| Status line command fed JSON | T-STATUS-01 | missing (U) | TUI: build JSON from protocol state, run command, debounce | P2 |
| Plugin = directory bundling commands, skills, agents, hooks, MCP/LSP servers, monitors, output styles, themes | Doc(plugins/components), T-PLUG-01 | missing | Daemon: package format, loader, namespacing, enable/disable per scope, trust record. TUI: manager UI, namespaced listing, theme/status-line/keybinding contributions | P2 |
| Marketplaces (catalogue file, add/update/remove, scopes) | T-PLUG-01, T-PLUG-02 | missing | Daemon: source registry, fetch, pinning | P3 |
| Plugin validator CLI | T-PLUG-01 | missing | CLI | P3 |
| Session-only plugin loading (`--plugin-dir`) | Help | missing | CLI + daemon | P3 |
| Mods (UI extensions: bands, panes) | Doc(plugins/mods/*) | missing | TUI extension registration; TODO (not inventoried) | P3 |
| Project memory files | T-LAUNCH-01 | missing (U) | Daemon | P1 |

## 3. Areas with no rows yet (TODO)

Headless mode and output formats; model configuration detail (aliases, fallback, thinking budget);
cost and rate-limit UI detail; terminal notifications, title and progress bar; themes and custom
theme files; accessibility / screen-reader mode; IDE integration; Remote Control and other
surfaces in detail; agent teams; workflows; scheduled tasks; cross-session messaging and channels;
diagnostics and update flow; settings keys and environment variables that change the UI; mods.
Source material for most of these: `docs/research/tui/handoff/digest-platform-partial.md` and
`digest-extensions-partial.md` (unreviewed).

## 4. Provisional summary

Counts (rows in §2; one row may cover several commands): see the handoff file for the numbers at
handoff time. They are provisional because of the caveat in §1.

P0/P1 gaps grouped into work packages (provisional):

| Package | Contents | Side |
|---|---|---|
| WP1 Approval modes and plan mode | Session approval mode (manual / accept edits / plan), mode cycle + indicator, "approve and switch", plan approval dialog, scope on `permission.approve`, grant-refusal reason, rule listing | Daemon first, then TUI |
| WP2 Workspace services | File listing/search for `@`, workspace diff for `/diff`, user shell command into context for `!`, instruction-file discovery | Daemon + TUI |
| WP3 Context control | Manual compaction, ranged summarise, context accounting, durable model and effort switch | Daemon + TUI |
| WP4 Rewind | Checkpoint restore of conversation and file changes; rewind menu | Daemon + TUI |
| WP5 Background work and monitors | Process views in the TUI; process-exit and output-line triggers that start turns; durable monitor record with deadline; steer inbox honoured; move a running tool to the background | Daemon + TUI |
| WP6 Transcript ergonomics | Scrolling, auto-follow, transcript search, per-item expand, mouse, clipboard, stash, external editor, queue take-back | TUI |
| WP7 Sessions overview | Picker with search/preview/rename, overview grouped by state, branch/fork commands, child-agent views, child result reporting | TUI (+ daemon for child results) |
| WP8 Customisation | Keybindings file with contexts, themes, status-line command, custom commands, skills | TUI + daemon registry |
| WP9 Extensions | MCP client, hooks, plugin packaging | Daemon |

Capabilities the daemon must gain (from the rows above): session approval modes; plan mode;
scope + refusal reason on approvals; read-only policy listing; workspace file listing; workspace
diff; user shell command into context; manual and ranged compaction; context accounting; durable
model/effort change; checkpoint restore; event-triggered turns (process exit, monitor line) with a
durable monitor record; background-ing a running tool; steer handling in the runner; child result
reporting and delegation; todo item kind; instruction-file loading; prompt-template/skills
registry; MCP client; hook runner; extension packaging; workspace trust record.
