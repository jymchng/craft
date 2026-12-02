# Claude Code ↔ Craft parity matrix

- Status: **complete for this study (2026-12-01).** One row per Claude Code feature found by the study; counts and work packages in §4. Memory and instruction rows were added on 2026-12-02 as §2.10 with work package **WP12** (study: `docs/research/tui/claude-code-memory.md`); they are **not** included in the §4.1 counts.
- Inventory behind the rows: `docs/research/tui/claude-code-tui-features.md`
- Trials: `docs/tui/claude-code-hands-on-journal.md` (ids `T-…`)
- Web survey: `docs/research/tui/handoff/survey-sources.md` (ids `S#`)
- Craft facts: `docs/research/tui/source-notes/craft-status-facts.md` (code read on `main`, 2026-12-01)

## 1. How to read this

**Evidence**: `T-…` = observed in a hands-on trial; `UX §n` / `Anim §n` = `docs/tui/ux-research.md` / `docs/tui/animation-research.md`; `Doc(slug)` = official page `https://code.claude.com/docs/en/<slug>` (digests in `docs/research/tui/handoff/`); `Help` = `claude --help`; `Claim(S#)` = blog or issue only, unverified.

**Craft today** is judged against `main` (code, `docs/tui/design.md`, `docs/tui/keybindings.md`, `docs/api/implementation-status.md`, `prds/02-wave-plan.md`):

| Value | Meaning |
|---|---|
| `has` | exists on `main` and is wired |
| `partial` | exists with a stated limit, or the TUI half exists without the daemon half |
| `missing` | not on `main`. `(in flight)` = the wave plan lists an implementation agent working on it; it may merge before this matrix is read |
| `n.a.` | does not apply to Craft's architecture or depends on Anthropic accounts or services |

**Needs**: `TUI` = client-only work; `Daemon: <capability>` = a named daemon or protocol capability (several clients share it); `CLI` = `craft-cli`.

**Priority**: P0 core interaction every user hits daily · P1 expected by Claude Code users, without which parity is visibly missing · P2 nice to have · P3 skip or later. The reason is in the last column of each row (short).

Craft architecture facts that shape many rows: sessions, turns, approvals, processes and agents are daemon-owned and survive any client; every client uses the same protocol; the TUI is an alternate-screen application (no scrollback renderer); queued input is kept locally in the TUI (design §4); `@` completes only paths seen in the session because no workspace listing method exists.

## 2. Matrix

### 2.1 Launch, trust, renderer

| Feature | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| Start in a conversation straight away (no home screen) | UX §1, Doc(agent-view) | has — `craft` opens a conversation (owner direction, wave plan) | — | P0 · core |
| Continue most recent / resume by id or name at launch (`-c`, `-r`) | Help, Doc(sessions) | partial — `/resume`, sessions overlay, `session.list/resume`; **no** `--resume`/`--continue` flags in `craft-cli` | CLI flags that open the TUI on a session | P0 · daily use |
| Name a session at launch; `/rename` | Help, T-MISC-01 | partial — `session.update{title}` exists; no `/rename` command or CLI `session rename` | TUI + CLI command | P1 · common |
| Fork on resume (`--fork-session`), `/branch` | Help, T-EDIT-01 | partial — `/fork` and `session.fork` exist (fork at turn/checkpoint and into a new worktree exist in protocol and CLI, not in the TUI command) | TUI: arguments for the fork point | P1 · common |
| Workspace trust dialog before loading project config | T-LAUNCH-01, UX §10.2 | missing | Daemon: workspace trust record; TUI dialog (needed once project hooks, rules, MCP load) | P1 · security |
| Trust dialog enumerates pre-approved rules, hooks, MCP servers | T-LAUNCH-01 | missing | Daemon: read-only listing of project policy and extensions | P1 · security |
| Project MCP server approval dialog | T-MCP-01 | missing (MCP client in flight) | Daemon: per-workspace server approval | P2 · with MCP |
| Start in a permission mode (`--permission-mode`) | Help, Doc(permission-modes) | missing (durable modes in flight) | Daemon: session approval mode; CLI flag | P1 · common |
| Safe mode / bare mode / restricted mode | Help, Doc(headless) | missing | CLI flag + daemon extension gating | P2 · after extensions |
| Worktree session (`--worktree`) | Help, Doc(worktrees) | missing | Daemon: worktree isolation per session (owner requirement for subagents) | P2 · ties to subagent isolation |
| Background start (`--bg`) | Help, Doc(agent-view) | has — `session.set_execution_mode`, `/background`, `/mode`; sessions are daemon-owned so detaching is the default | — | P2 · small |
| Exit prints the resume command | T-EXIT-01, UX §13.1 | missing — `/exit` detaches; no resume command is printed | TUI/CLI line on exit | P2 · convenience |
| Exit guard when background work runs ("stop tasks / move to background / stay") | T-MON-06 | n.a. — leaving detaches and never stops sessions; tasks keep running | — (document the difference) | P3 · design already safer |
| Continue notice for lost background work | T-MON-06 | n.a. — the daemon keeps processes; recovery is explicit | — | P3 |
| Alternate-screen (fullscreen) renderer: fixed composer, virtual transcript | T-FS-01, Doc(fullscreen) | has — the TUI is alternate-screen with a virtualised transcript | — | P0 · core |
| Classic inline renderer (scrollback-based) | UX §2 | n.a. — Craft chose alternate screen only | — | P3 · design choice |
| `/tui` switch command | T-FS-01 | n.a. — single renderer | — | P3 |
| In-app scrolling (PgUp/PgDn, Ctrl+Home/End), auto-follow, jump to bottom | T-FS-01 | has — PgUp/PgDn, Ctrl+Home/End, wheel; follow state in transcript | pill with new-message count if missing | P0 · core |
| Mouse: wheel scroll | T-FS-01 | partial — wheel scrolls but mouse capture is opt-in (`mouse`, default off) | enable by default or auto-detect | P0 |
| Mouse: click to expand a collapsed item, click to place cursor, select and copy | T-FS-01, Doc(fullscreen) | missing — no click, drag, selection or copy action; keyboard focus (Ctrl+Up/Down) and Enter expand one item | TUI | P1 · parity with fullscreen |
| Clipboard: OSC 52, native tool, tmux buffer; copy on select | Doc(fullscreen) | missing — clipboard capability is detected in `terminal/mod.rs`, no copy command exists | TUI | P1 · needed because the alt screen blocks native selection |
| Transcript mode with search (`/`, `n/N`), `{ }` prompt jumps, write to scrollback, open in `$EDITOR` | T-FS-01, Doc(fullscreen) | partial — Ctrl+O detail view and item focus exist; no search, prompt jumps or export | TUI | P1 · long sessions |
| Sticky header with the last prompt | Doc(fullscreen) | missing | TUI | P2 |
| Focus view (`/focus`) | T-FS-01 | missing | TUI | P2 |
| Side diff panel with per-turn sources (`/diff`) | T-EDIT-01, Doc(interactive-mode) | partial — per-tool `FileChange` diffs render in the transcript; no workspace diff method or panel (in flight: `workspace.diff/status`) | Daemon: `workspace.diff`; TUI panel | P1 · review loop |
| Resize handling, minimum size | UX §8.3, Anim §4.9 | has — responsive rules, 60x20 snapshots | — | P0 |
| Force redraw (Ctrl+L) | Doc(interactive-mode) | has — `app.refresh` on Ctrl+L | — | P2 |
| Synchronized output / flicker control | Claim(S15, S18) | missing — not confirmed in code | TUI: synchronized output when supported | P2 |
| Reduced motion, ASCII fallback | Anim §6 | has — reduced-motion and ASCII snapshots | — | P1 |
| Screen-reader mode (`--ax-screen-reader`) | Doc(accessibility) | missing | TUI: linear labelled output mode | P2 · accessibility |
| Terminal title, progress bar, notifications (bell, OSC) | Doc(terminal-config) | partial — toasts and a notification log, `bell` option; no OSC title, progress bar or desktop notification | TUI | P2 |
| Colour themes: dark, light, colourblind, ANSI-only, custom files | T-THEME-01 | partial — four built-in themes plus programmatic `custom_themes`; `/theme` cycles; **`craft` does not pass the TUI configuration to the TUI yet** (`HOOK(tui-config)`), so users cannot set a theme in a file | CLI: wire config into `TuiOptions`; TUI theme picker | P1 · customisation is unreachable |

### 2.2 Composer

| Feature | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| Enter submits; Ctrl+J, Alt+Enter, `\`+Enter, Shift+Enter newline | UX §11.2 | has — design §4 | — | P0 |
| Emacs editing keys, kill ring, undo | UX §7 | has — design §4 (kill, yank, undo) | — | P0 |
| Kill and yank (Ctrl+K/U/W/Y); kill-ring cycle (Alt+Y) | Doc(interactive-mode) | partial — kill and yank exist, no ring cycling | TUI | P3 |
| Bounded composer height with internal scroll | UX §11.1 | has — grows to max(3, rows/3) then scrolls | — | P0 |
| History per workspace, Up/Down | UX §11.3 | has — Ctrl+P/N and history at first/last line | — | P0 |
| Reverse history search (Ctrl+R) with scope cycling | T-COMPOSER-01 | partial — Ctrl+R search exists; no scope cycling (session, project, all) | TUI | P1 |
| Stash and restore draft (Ctrl+S) | T-COMPOSER-01 | missing — Ctrl+S opens the sessions overlay; drafts are parked per session automatically (design §4), which covers most of the need | TUI: stash on another key | P2 |
| Recover a cleared draft | Doc(interactive-mode) | has — Ctrl+C clears and Up brings it back | — | P1 |
| Paste collapse to a placeholder; expand | T-COMPOSER-01 | has — `[paste #n: N lines]`, Alt+V expands | — | P1 |
| Image paste as chips | Doc(interactive-mode) | missing — the server rejects `artifact_ids` inputs ("not supported yet") | Daemon: image input; TUI | P2 |
| Invisible-character stripping on paste | Doc(interactive-mode) | has — paste is sanitised (design §4) | — | P2 |
| `/` command completion, two columns, descriptions | UX §11.5 | has | — | P0 |
| Unavailable commands shown with the reason | (Craft design) | has — better than Claude Code | — | P0 |
| "Did you mean" for unknown commands | UX §11.5 | has | — | P1 |
| Mid-prompt `/` completion | Doc(interactive-mode) | missing | TUI | P3 |
| Argument hint after Tab | T-MCP-02 | partial — synopsis shown in the list | TUI | P3 |
| `@` file mention | T-COMPOSER-01 | partial — completes only paths seen in the session | Daemon: `workspace.list_files` (in flight); TUI | P0 · daily use |
| `@` agent mention, `@` MCP resource | T-MCP-04 | missing | Daemon: agents/MCP resources | P2 |
| `!` shell mode | T-BANG-01 | missing | Daemon: run a user shell command into context | P1 · common |
| `#` memory shortcut | Claim(S50) | n.a. — removed upstream | — | P3 |
| Emoji shortcodes | Doc(interactive-mode) | missing | TUI | P3 |
| `?` shortcut panel | UX §7 | has — F1 help generated from the registry (`?` itself not bound) | optional `?` alias | P1 |
| External editor (Ctrl+G, Ctrl+X Ctrl+E) | Doc(interactive-mode) | missing — Ctrl+G is the palette | TUI: bind another key | P1 · long prompts |
| Prompt suggestions | Doc(interactive-mode) | missing | Daemon: suggestion call | P3 |
| Spell check | Doc(interactive-mode) | missing | TUI | P3 |
| Voice dictation | Doc(voice-dictation) | n.a. — account feature | — | P3 |
| Vim editing mode | T-CFG-01 | missing | TUI: modal editor in the composer | P2 · loyal users |
| Queue while busy; list of queued input | UX §11.4 | has — local queue shown above the composer | — | P0 |
| Take back queued input | UX §11.4 | has — Alt+Up edit, `/unqueue` | — | P1 |
| Send now / steer the running turn | Doc(interactive-mode) | partial — Alt+S and `turn.steer` exist; daemon runner ignored the steer inbox (in flight) | Daemon: honour steer | P1 |
| Queue-only submit; mid-turn injection | Doc(keybindings) | partial — local queue sends one by one | TUI | P2 |
| Interrupt (Esc) | UX §7 | has | — | P0 |
| Double-press Ctrl+C to leave | UX §7 | has — 800 ms window | — | P0 |
| Per-session prompt colour and name on the rule | T-MISC-01 | missing | TUI + session metadata | P3 |
| Footer hints that change with state | UX §12.1 | has — status line, toasts | — | P1 |

### 2.3 Slash commands

Craft's commands on `main` (design §7): `/help /sessions /resume /approvals /tasks /agents /new /clear /back /interrupt /cancel /steer /archive /fork /mode /background /foreground /attach /detach /history /unqueue /theme /status /config /refresh /stop /retry /exit`; `/model /permissions /plan /compact` are registered but unavailable with the missing capability named. Rows below give Claude Code's command first.

| Command | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| `/help` | T-MISC-01 | has — `/help`, F1 | — | P0 |
| `/clear` (`/new`, `/reset`) | UX §13.1 | has — `/clear`, `/new` start a new session; old stays resumable | — | P0 |
| `/exit` (`/quit`) | T-EXIT-01 | has — detaches | — | P0 |
| `/resume [session]` | UX §13.1 | has — `/resume` with picker | picker preview and rename keys | P0 |
| `/status` | T-MISC-01 | has — connection, session, notifications | add model, base URL, MCP count when available | P0 |
| `/model [name]` | T-MISC-01 | partial — listed, unavailable | Daemon: durable session-level model change, `model.list` (in flight) | P0 · model choice is basic |
| `/effort [level]` | T-MISC-01 | missing | Daemon: session effort setting | P1 |
| `/fast` | Doc(fast-mode) | n.a. — Anthropic pricing mode | — | P3 |
| `/permissions` | T-PERM-01 | partial — listed, unavailable | Daemon: read-only policy listing (in flight) | P1 |
| `/plan [text]` | T-PLAN-01 | partial — listed, unavailable | Daemon: plan mode enforced by the application (in flight: durable permission modes) | P0 · core workflow |
| `/compact [focus]` | UX §1.6 | partial — listed, unavailable | Daemon: `session.compact` (in flight) | P1 |
| `/autocompact` | Doc(commands) | missing | Daemon: compaction threshold setting | P2 |
| `/context [all]` | T-MEM-01 | missing — no context segment (model window not exposed) | Daemon: context accounting (in flight: `session.usage`, context usage) | P1 |
| `/usage` (`/cost`, `/stats`) | T-MISC-01 | partial — per-turn tokens and a status-line segment exist; cost is empty because no pricing is wired; no `session.usage` | Daemon: `session.usage`, pricing (in flight); TUI dialog | P1 · cost visibility |
| `/rewind` (`/checkpoint`, `/undo`) | T-EDIT-01 | missing — runtime recovery checkpoints exist (`checkpoint.list/get`); `checkpoint.create` and `workspace.snapshot/restore` are not yet; no file restore | Daemon: file snapshots and restore (`craft-git` snapshot code exists unwired); TUI menu | P1 |
| `/branch [name]` | T-EDIT-01 | partial — `/fork` exists | alias and naming | P1 |
| `/fork [prompt]` (copy to a background session) | Doc(agent-view) | partial — `/fork` + `/background` | combine | P2 |
| `/background` (`/bg`) | T-BG-01 | has — `/background`, `/mode` | — | P1 |
| `/rename [name]` | T-MISC-01 | partial — `session.update{title}` exists, no command | TUI over `session.update` | P1 |
| `/export [file]` | T-EDIT-01 | partial — CLI `session transcript` prints a transcript; `diagnostics.export` not yet; no TUI command | TUI: render items to text | P2 |
| `/copy [N]` | Doc(commands) | missing | TUI + clipboard | P1 |
| `/diff` | T-EDIT-01 | partial — diff component, no workspace diff | Daemon: `workspace.diff/status` (in flight) | P1 |
| `/tasks` (`/bashes`) | T-MON-02, T-MON-08 | partial — overlay of processes and child agents, read-only (no stop key); `process.logs` not yet; `process.start/stop` need a backend | Daemon: `process.logs`, stop wiring; TUI stop key and output view | P0 |
| `/agents`, `/list-agents` (`/peers`) | UX §9.4 | has — `/agents` overlay over `session.tree` | child result reporting (in flight) | P1 |
| `/subtask <task>` | Doc(commands) | missing | Daemon: `agent.delegate` (not yet) | P2 |
| `/btw [question]` | T-EDIT-01 | missing | Daemon: side query against session context, not stored | P2 |
| `/goal [condition]` | T-GOAL-01 | missing | Daemon: goal evaluated between turns | P2 · see §3 |
| `/loop [interval] [prompt]` | T-LOOP-01 | missing | Daemon: scheduled turns (`ExecutionMode::scheduled` exists, trigger not) | P2 |
| `/recap` | Doc(interactive-mode) | missing | Daemon | P3 |
| `/config [key=value]` | T-CFG-01 | partial — `/config` shows the TUI configuration read-only; the CLI does not feed a config file to the TUI | CLI wiring + TUI settings dialog with write-back | P1 |
| `/theme` | T-THEME-01 | has — switches themes | theme picker with preview | P1 |
| `/keybindings` | T-KEY-01 | partial — `TuiConfig.keybindings` overrides (`command: none` unbinds) exist but no file feeds them; no command | CLI wiring + `/keybindings` | P1 |
| `/statusline` | T-STATUS-01 | missing | TUI: user status command | P2 |
| `/output-style [style]` | T-STYLE-01 | missing | Daemon: session prompt profile | P2 |
| `/memory`, `/init` | T-MEM-01 | partial — daemon loads `AGENTS.md`, `CLAUDE.md`, `.craft/instructions.md` from the workspace root with byte caps; no parent walk, user file, imports, listing or generator | Daemon: instruction-file discovery and listing; TUI `/memory` | P1 |
| `/hooks` | T-HOOK-02 | missing | Daemon: hook mechanism + listing | P2 |
| `/skills`, `/reload-skills` | T-MEM-01 | partial — `SkillProvider` trait and `AgentProfile.skills` only; `skill.list` not yet (`craft-skills` in flight) | Daemon: skill registry; TUI listing | P1 |
| `/plugin`, `/reload-plugins` | T-PLUG-06 | missing | Daemon: extension packaging | P2 |
| `/mcp` | T-MCP-05 | missing (`craft-mcp` in flight) | Daemon: MCP client; TUI panel | P1 |
| `/sandbox` | T-MISC-01 | missing | Daemon: execution-backend and sandbox policy listing | P2 |
| `/add-dir`, `/cd` | Doc(commands) | missing | Daemon: workspace roots change | P2 |
| `/focus`, `/scroll-speed`, `/color`, `/terminal-setup`, `/tui` | T-FS-01, T-MISC-01 | missing / n.a. (`/tui`) | TUI | P2–P3 |
| `/doctor`, `/debug`, `/feedback`, `/bug`, `/release-notes`, `/heapdump` | T-MISC-01 | partial — CLI `craft doctor` and `craft diagnostics …` exist; no TUI command | TUI command over `diagnostics.run` | P2 |
| `/code-review`, `/review`, `/security-review`, `/simplify`, `/batch`, `/run`, `/verify`, `/deep-research`, `/insights`, `/team-onboarding`, `/update-config`, `/fewer-permission-prompts`, `/workflows`, `/dataviz`, `/loop`-style bundled skills | T-CMD-01 | missing | Content shipped as skills/workflows once the skills mechanism exists | P3 · content, not UI |
| `/login`, `/logout`, `/upgrade`, `/usage-credits`, `/passes`, `/privacy-settings`, `/rate-limit-options`, `/mobile`, `/desktop`, `/remote-control`, `/teleport`, `/remote-env`, `/web-setup`, `/schedule`, `/autofix-pr`, `/ultrareview`, `/ship`, `/steward`, `/install-github-app`, `/install-slack-app`, `/chrome`, `/voice`, `/advisor`, `/artifacts`, `/design*`, `/slides`, `/motion`, `/whiteboard`, `/stickers`, `/radio`, `/powerup`, `/import`, `/setup-bedrock`, `/setup-vertex`, `/restart`, `/stop`, `/skill-doctor`, `/auto-mode-setup`, `/claude-*` | Doc(commands), T-MISC-01 | n.a. — Anthropic account, cloud or product specific (Craft's `/stop` means something else) | — | P3 |
| Custom command files with `$ARGUMENTS` | T-CMD-02 | missing | Daemon: prompt-template registry shared by clients | P1 |
| MCP prompts as commands | T-MCP-02 | missing | Daemon: MCP prompts; fix the label/name mismatch that Claude Code has | P3 |
| Skill stacking `/a /b text` | Doc(commands) | missing | with skills | P3 |
| Unknown command handled locally | UX §11.5 | has | — | P0 |
| Command palette over all commands | (Craft design) | has — F2 / Ctrl+G; Claude Code has none | — | P1 |
| Commands run while a turn is busy (`/status`, `/tasks`, `/usage`, `/model`) | Doc(interactive-mode) | partial — overlays open during turns; model/usage absent | with those commands | P1 |
| Dialog dismissal leaves a transcript line | T-HOOK-02 | n.a. — style choice | — | P3 |

### 2.4 Keybindings

| Feature | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| Submit / newline / editing / history / interrupt / quit defaults | UX §7 | has | — | P0 |
| Mode cycle (Shift+Tab) and footer indicator | T-MODE-02 | missing — no approval modes yet | Daemon: modes; TUI key | P0 · tied to modes |
| Detail view toggle (Ctrl+O) | UX §7 | has | — | P0 |
| Task list (Ctrl+T) | UX §7 | has — Ctrl+T opens background tasks (Claude Code: checklist) | todo checklist surface | P1 |
| Model picker key (Alt+P), thinking toggle (Alt+T), fast (Alt+O) | Doc(keybindings) | missing — `SessionConfig.reasoning_effort` is set at create only | with `/model`, `/effort` | P2 |
| Background the running command (Ctrl+B) | T-BG-02 | missing | Daemon: move a foreground tool execution to a managed process | P1 |
| Stop all agents (Ctrl+X Ctrl+K ×2) | Doc(keybindings) | partial — `agent.cancel` exists | TUI binding | P2 |
| Footer navigation (Down to focus counters, Enter, `x` stop) | T-MON-02 | partial — Ctrl+T overlay and sessions overlay with keys; no footer focus | TUI | P1 |
| User keybindings file, hot reload, `null` unbind | T-KEY-01 | partial — overrides and unbinding exist in `TuiConfig`; no file is read (`HOOK(tui-config)`); no hot reload | CLI wiring; TUI watcher | P1 |
| Named contexts (27) and `namespace:action` ids | Doc(keybindings) | has — scopes and command ids (`component:composer`, `composer.submit`) | — | P1 |
| Chords with a prefix | T-KEY-01 | missing | TUI | P2 |
| Bind a key to a slash command (`command:<name>`) | T-KEY-01 | partial — keys resolve to command ids that also have slash names | expose in the override file | P2 |
| Reserved and invalid bindings are reported | T-KEY-01 | missing — not confirmed | TUI: warn (Claude Code fails silently) | P2 |
| Dialog keys: tabs, list paging, `j/k`, number picks | UX §10.4 | has — list and approval scopes | — | P1 |
| Transcript-mode keys (search, jump prompts, page) | T-FS-01 | partial — item focus, page and top/bottom keys; no search or prompt jumps | TUI | P1 |
| Selection and copy keys | Doc(keybindings) | missing | TUI | P1 |
| Ctrl+Z suspend | Doc(interactive-mode) | missing — Ctrl+Z is undo in the composer | TUI: another key | P3 |
| Single help overlay generated from the registry | UX §7 | has — F1 | — | P1 |

### 2.5 Conversation rendering, tools, thinking

| Feature | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| Markdown: headings, lists, tables, quotes, links, code | UX §8.2 | has — `pulldown-cmark`, tables with narrow fallback | — | P0 |
| Syntax highlighting in code and diffs | UX §8.2 | has — `syntect` off the render path | toggle (Ctrl+T in `/theme`) | P1 |
| Streaming text with caret | Anim §4.6 | has — `stream.notify` deltas through `client/intake.rs` | — | P0 |
| Tool call row: glyph, name, argument, state, duration | UX §9.1 | has | — | P0 |
| Three-line preview with `… +N lines` and expand | UX §9.1 | has — `tool_preview_lines`, Ctrl+O, Enter on focus | full output on demand needs a tool-execution to invocation lookup | P0 |
| Numbered diffs with word-level emphasis | UX §9.1 | has — `components/diff.rs`; word emphasis to confirm | — | P0 |
| Grouping of reads and searches into one line | UX §9.2 | has — "Read 3 files, ran 1 search" | — | P1 |
| Live tail of a running command | UX §9.3 | partial — `tool.execution.output` events exist; live frames are not rendered (intake handles deltas only) | TUI: render output frames; Daemon: live tool output to the hub (in flight) | P0 · long commands look hung |
| Reasoning summary line | UX §8.1 | has — `∴` line | — | P1 |
| Thinking time escalation wording | Anim §4.3 | has — animation system | — | P2 |
| Turn summary (duration, tokens, cost) | UX §8.1 | has — cost empty without pricing | Daemon: pricing | P1 |
| Detailed transcript with time and model stamps | UX §9.2 | partial — Ctrl+O expands everything; stamps not confirmed | TUI | P1 |
| Task checklist (todo list) | Doc(interactive-mode) | missing — no todo tool or item kind | Daemon: todo/plan item kind + tool; TUI panel | P1 · visible progress |
| AskUserQuestion dialog (options, free text, "chat about this") | T-PLAN-01 | missing — no question tool or item | Daemon: question/elicitation request + response method; TUI dialog | P1 · plan mode depends on it |
| Skill load line, MCP call line, scheduled-task line | T-SKILL-01, T-MCP-03, T-LOOP-01 | missing | with skills, MCP, scheduling | P2 |
| Subagent line, backgrounded agent line, finished line | T-AGENT-01 | partial — delegation and result items render; Tab opens the child | Daemon: child result to parent (in flight) | P1 |
| Agent list in the footer with "waiting on N shells" | T-BG-04 | partial — status segment `agents` | TUI | P2 |
| `Loaded <rule file>` line when a rule applies | T-PLAN-01 | missing | Daemon: rule files | P3 |
| Hyperlinks (OSC 8), issue and PR links, PR badge | UX §8.2 | partial — links shown as `text (url)` | TUI | P3 |
| Session recap after absence | Doc(interactive-mode) | missing | Daemon | P3 |
| Animations: spinner, shimmer, blink, flash | Anim §2–§5 | has — 80 ms clock, `full/reduced/off` | — | P1 |
| Turn duration setting, tips setting, verbose output | T-CFG-01 | partial — status segments configurable | TUI | P3 |

### 2.6 Permissions, modes, plan

| Feature | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| Approval prompt: title, requester, subject, options, comment | UX §10, T-EDIT-01 | has — replaces the composer, risk-based default focus, countdown | — | P0 |
| Approve once | UX §10 | has | — | P0 |
| Approve for session / workspace / project ("don't ask again") | T-BG-01 | partial — buttons exist; **the server rejects every scope except `once`** (`handlers/permission.rs:119`) | Daemon: grant scopes on `permission.approve`; refusal reason | P0 · prompt fatigue |
| Edit-before-approve, amend with Tab | UX §10.3 | partial — comment (`c`) exists; no amend of the command | TUI | P2 |
| Approval decided by another client | (Craft design) | has — auto-close | — | P0 |
| Permission modes: manual, accept edits, plan, auto, dontAsk, bypass | T-MODE-02 | missing — no `PermissionMode` in code; wave plan lists durable modes in flight | Daemon: session approval mode (`default`, `accept_edits`, `plan` first) | P0 · core |
| Mode cycle key and footer indicator | T-MODE-02 | missing — status line has a `mode` segment but no source | TUI after daemon | P0 |
| "Approve and switch mode" option in prompts | T-BG-01, T-EDIT-01 | missing | Daemon + TUI | P1 |
| Plan mode: read-only exploration, plan file, approval dialog | T-PLAN-01, UX §10.4 | missing — `/plan` listed, unavailable | Daemon: plan mode enforced by the application (deny write/shell/git); plan approval item; TUI dialog | P0 · core workflow |
| Plan stored as a file, editable in `$EDITOR` | T-PLAN-01 | missing | Daemon: plan artifact; TUI | P1 |
| Auto mode with a classifier | Doc(permission-modes) | missing | Daemon: policy evaluator with a model check; large | P3 · gateway-hostile, risky |
| Rules allow / ask / deny, shell-aware matching, project scope | T-PERM-01 | partial — `[[permissions.rules]]` in the config file, deny > ask > allow, strong shell matcher; no project-level rules file, no runtime listing | Daemon: read-only rule listing (`/permissions`), project rule source | P1 |
| "Don't ask again" writes a rule to project local settings | T-BG-01 | missing | Daemon: grant becomes a durable rule | P1 |
| `/permissions` dialog with tabs and search | T-PERM-01 | partial — listed, unavailable | Daemon: listing (in flight) | P1 |
| Recently blocked list with retry | Doc(permission-modes) | missing | Daemon | P3 |
| Hook-based deny with message | T-HOOK-02 | missing | with hooks | P2 |
| Protected paths and critical-path removal prompts | Doc(permission-modes) | partial — `risk_level` and path matcher exist | Daemon policy defaults | P1 · safety |
| Working directories (`--add-dir`, `additionalDirectories`) | Doc(permissions) | partial — workspace roots per session | Daemon: add roots at runtime | P2 |
| Sandbox: OS-level confinement, `/sandbox` | T-MISC-01 | partial — `craft-execution` has local, container, remote backends; no UI | TUI listing | P2 |
| Workspace trust record | T-LAUNCH-01 | missing | Daemon + TUI | P1 |
| Subagent attribution in prompts | T-BG-04 | has — requesting agent shown | — | P1 |
| Notification when approval is waiting | T-HOOK-01 | partial — approvals overlay, `Alt+A`, toasts; no OS notification | TUI | P1 |

### 2.7 Sessions, context, rewind

| Feature | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| Durable sessions that survive client exit; reattach | (Craft design) | has — e2e-proven (SDK); real-TUI kill-and-reattach test pending | — | P0 |
| Multiple clients on one session | Doc(sessions) | has — by design, unlike Claude Code | — | P0 |
| Session picker: search, preview, rename, filters by branch/worktree/all projects | UX §13.1 | partial — tabs recent/active/waiting/background, search, open, new, archive; no preview or rename | TUI | P0 |
| New-session form | (Craft design) | has | — | P1 |
| Fork / branch | T-EDIT-01 | partial — see §2.3 | TUI | P1 |
| Rewind conversation to a prompt | T-EDIT-01 | missing | Daemon: truncate or branch from an item; TUI menu | P1 |
| Rewind file changes | T-EDIT-01 | missing | Daemon: file snapshots and restore | P1 |
| Rewind menu actions incl. "summarize from/up to here" | T-EDIT-01 | missing | Daemon: ranged compaction | P2 |
| Esc Esc opens the rewind menu | UX §13.1 | missing | TUI | P1 |
| Automatic compaction, never deletes history | UX §14.10 | has — runtime summariser, `context.compacted` event | TUI marker | P1 |
| Manual compaction with focus text | UX §1.6 | partial — listed, unavailable | Daemon: `session.compact` (in flight) | P1 |
| Context usage grid and breakdown | T-MEM-01 | missing | Daemon: model window + accounting (in flight) | P1 |
| Usage dialog: cost, time, tokens, cache hit rate | T-MISC-01 | partial — see `/usage` | Daemon: `session.usage`, cache stats | P1 |
| Rate-limit and plan-limit display | Doc(costs) | n.a. — account feature; provider rate-limit retry is separate | — | P3 |
| Usage-limit wait and auto-continue | Doc(interactive-mode) | n.a. | — | P3 |
| Overview of all sessions grouped by state; peek and reply without attaching | Doc(agent-view) | partial — sessions overlay filters by state; hub screen queued; see `docs/tui/agent-hub-research.md` | TUI hub (other study) | P1 |
| Worktree isolation for background sessions | Doc(agent-view) | partial — `GitWorktree` workspaces and fork into a worktree exist | Daemon + TUI options | P2 |
| Resume dialog showing usage estimate for long sessions | Doc(sessions) | missing | TUI | P3 |
| Remote Control, cloud sessions, teleport, desktop, mobile | Doc(remote-control) | n.a. — the multi-client protocol is the equivalent; no hosted relay | — | P3 |
| Session export to text | T-EDIT-01 | partial | see `/export` | P2 |
| Prompt cache indicator (warm/cold, TTL) | T-MISC-01 | missing | Daemon: provider cache metadata | P3 |
| Session name and colour in the prompt rule | T-MISC-01 | missing | TUI | P3 |

### 2.8 Background work, Monitor, scheduling

| Feature | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| Model starts a background shell (`run_in_background`) | T-BG-01 | has — tools `shell_bg_start/logs/stop`, `ProcessManager` | — | P0 |
| Footer counter of running shells/monitors; focus with Down | T-BG-01, T-MON-02 | partial — `processes` status segment, Ctrl+T overlay | TUI footer focus | P1 |
| List and detail view with live output; stop with `x` | T-MON-02 | partial — read-only overlay; stop and signal not wired in the TUI; `process.logs` not yet | Daemon: process log store; TUI stop key | P0 |
| Completion notice becomes an agent turn | T-BG-01 | missing — `process.exited` events exist; nothing starts a turn from them | Daemon: process-exit trigger → turn start (or queue) | P1 · long-task workflow |
| Move a running foreground command to the background (Ctrl+B) | T-BG-02 | missing | Daemon: promote a tool execution to a managed process | P1 |
| Auto-background on timeout | Doc(interactive-mode) | missing | Daemon | P2 |
| Output cap and memory-pressure reaping | Doc(interactive-mode) | partial — execution limits exist | Daemon policy | P2 |
| Background process survives the turn and the client | T-BG-03 | has — daemon-owned, stronger than Claude Code (`--continue` loses monitors, T-MON-06) | — | P0 |
| **Monitor**: each output line (batched) wakes the agent | T-MON-01, T-MON-04 | missing | Daemon: (1) output-line subscription from a managed process to a session, (2) event-triggered turn start when idle, (3) batching of events into one turn when busy, (4) per-event cap with truncation (Claude Code: about 200 lines) | P1 · push instead of poll |
| Monitor deadline with expiry notice | T-MON-03 | missing | Daemon: deadline on the monitor record; expiry event to the agent | P1 |
| Monitor record is durable (owner session, process, description, deadline, state) | T-MON-06 | missing | Daemon: monitor entity + events; survives restart (advantage over Claude Code) | P1 |
| Monitor end states: stream ended / script failed (exit N) / stopped by user / expired | T-MON-01, T-MON-05 | missing | Daemon: status items | P1 |
| Monitor stdout only; stderr not delivered | T-MON-05 | missing | Daemon: choose; document | P2 |
| Monitor permission follows shell rules (deny `Bash` removes Monitor) | T-MON-01, Doc(tools-reference) | missing | Daemon: same permission category as process start | P1 |
| Monitor events do not spam the model when told to stay silent | T-MON-02 | missing — Claude Code still invokes the model per batch | Daemon: optional filter or "silent unless matches" so no turn is spent | P2 · improvement over Claude Code |
| Monitor row in task list, footer count, turn summary "still running" | T-MON-01, T-MON-02 | missing | TUI over the monitor record | P1 |
| Stop a monitor by user (`x`) or by the agent (`TaskStop`) | T-MON-02 | partial — `process.stop` exists, backend pending | Daemon + TUI + agent tool | P1 |
| Monitor over WebSocket | Doc(tools-reference) | missing | Daemon | P3 |
| Plugin-declared monitors | T-PLUG-05 | missing | with plugins | P3 |
| Events fire a "prompt submitted" hook | T-MON-07 | missing | with hooks | P3 |
| Scheduled and recurring prompts (`/loop`, `CronCreate`) | T-LOOP-01 | missing — `ExecutionMode::Scheduled` is an enum value only | Daemon: scheduler with persisted jobs, expiry (30 days), cancel | P2 |
| Self-paced loop (`ScheduleWakeup`) | Doc(tools-reference) | missing | with scheduler | P3 |
| Cloud scheduled tasks | Doc(scheduled-tasks) | n.a. | — | P3 |
| `/goal`: evaluator checks a condition after every turn | T-GOAL-01 | missing | Daemon: goal condition evaluated between turns by a small model; result item | P2 |
| Subagents: foreground and background, switcher, child transcript | T-AGENT-01 | partial — `agent.spawn/list/get/cancel`, `session.tree`, `/agents`; no model-facing delegate tool; child result not returned to parent (in flight) | Daemon: delegate tool, result reporting, per-child usage | P1 · owner requirement |
| Subagent file definitions (`.claude/agents/*.md`) | T-AGENT-01 | partial — `AgentProfile` exists; no file loader | Daemon: loader | P1 |
| Subagent outlives its turn while it waits on a shell | T-BG-04 | partial — children are durable sessions | with delegation | P2 |
| Agent teams | Doc(agent-teams) | missing | Daemon: cross-session messaging | P3 |
| Workflows (`/workflows`, `/batch`, `/deep-research`) | Doc(workflows) | missing — `craft-workflows` absent (Wave 7) | Daemon | P3 |

### 2.9 Customisation and extension mechanisms

| Feature | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| Instruction files: `CLAUDE.md` chain, rules with `paths:`, `@` imports, `AGENTS.md` fallback | T-PLAN-01, Doc(memory), Obs(memory O1-O5) | partial — workspace-root `AGENTS.md`, `CLAUDE.md`, `.craft/instructions.md` with byte caps; no parent walk, user file, imports, path rules | Daemon: discovery chain, per-path rules, listing — **WP12-T2** | P1 · project context |
| Auto memory (Claude-written notes) | T-MEM-01, Doc(memory), Obs(memory O6-O10) | missing — no memory entity, store, tool or protocol | Daemon: memory store, `memory` tool, index contributor, `memory.*` — **WP12-T1, T3, T4** (study: `docs/research/tui/claude-code-memory.md`) | P1 · raised from P2: it is the persistent half of the parity goal |
| User-level `~/.craft` instructions | Doc(memory), Obs(memory O22) | missing | Daemon: user and managed sources in the resolver — **WP12-T2** | P1 |
| Hooks: lifecycle events with command handlers that can block or add context | T-HOOK-01, T-HOOK-02 | missing — only internal runtime collaborators | Daemon: hook runner at session, prompt, tool, permission, stop, compaction points; listing; JSON stdin/stdout; exit-2 blocking | P2 · power users, security surface |
| Hook handler types `http`, `prompt`, `agent`, `mcp_tool` | Doc(hooks) | missing | later | P3 |
| Skills: `SKILL.md`, model-loaded by description, `/name` | T-SKILL-01 | partial — trait and profile field; `craft-skills` in flight (reads `.agents/skills/`) | Daemon: registry, activation tool, listing | P1 |
| Custom slash commands / prompt templates with `$ARGUMENTS` | T-CMD-02 | missing — only compile-time `TuiExtension` | Daemon: template registry shared by every client | P1 |
| Custom subagents (frontmatter files) | T-AGENT-01 | partial | see §2.8 | P1 |
| MCP servers: tools, prompts, resources, approval, scopes, OAuth | T-MCP-01…05 | missing — config schema only; `craft-mcp` in flight | Daemon: MCP client, `mcp` tool category in permissions, approval per server; TUI `/mcp` | P1 · ecosystem |
| MCP elicitation, channels, `list_changed`, tool search | Doc(mcp) | missing | with MCP | P3 |
| Output styles | T-STYLE-01 | missing | Daemon: session prompt profile | P2 |
| Status line command fed JSON | T-STATUS-01 | missing — built-in configurable segments only | TUI: run user command with session JSON, debounce 300 ms | P2 |
| Themes as files (`base` + token overrides) | Doc(terminal-config) | partial — `custom_themes` in `TuiConfig`, not reachable from files | CLI wiring; TUI | P1 |
| Keybindings file | T-KEY-01 | partial | see §2.4 | P1 |
| Plugins: a directory bundling commands, skills, agents, hooks, MCP/LSP servers, monitors, output styles, themes | T-PLUG-04…07 | missing | Daemon: package format, loader, namespacing (`plugin:name`), enable/disable per scope, trust record, validator; TUI: manager | P2 · after skills, commands, hooks, MCP exist |
| Plugin install scopes user / project / local; marketplace file; add/remove | T-PLUG-04 | missing | Daemon: source registry; keep registry write atomic and reversible (Claude Code left a cache copy, T-PLUG-07) | P3 |
| `/reload-plugins` without restart; plugin monitors start on reload | T-PLUG-05 | missing | Daemon: live reload | P3 |
| Plugin validator listing provided components and undeclared hosts | T-PLUG-01 | missing | CLI `craft plugin validate` | P3 |
| Session-only plugin (`--plugin-dir`) | Help | missing | CLI | P3 |
| Mods: UI extensions (band above prompt, panes) with built-in guard | Doc(plugins/mods/*) | partial — in-process `TuiExtension` registers commands, keys, screens, themes (compile time) | TUI: dynamic extension loading is a design question | P3 |
| Plugin supply-chain controls (trust prompt, no auto-approve, allow-list) | Claim(S12–S14) | missing | design in from the start | P1 when plugins land |
| Bundled skills (`/code-review`, `/simplify`, `/run`, …) | T-CMD-01 | missing | content | P3 |
| Custom status line fields: model, context, cost, vim mode | T-STATUS-01 | partial — segments `model tokens cost mode`; no context | Daemon context usage | P2 |
| IDE integration (`/ide`, selection context, diagnostics) | Doc(vs-code) | missing | Protocol is the path: IDE client | P3 |
| Chrome integration | Doc(chrome) | n.a. | — | P3 |
| LSP code intelligence | Doc(tools-reference) | missing | Daemon: LSP tool | P3 |

### 2.10 Headless, SDK, platform surfaces

| Feature | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| One-shot prompt `claude -p "…"` with text / json / stream-json output | T-HEAD-01 | partial — `craft session send <id> … --wait --json` streams NDJSON, but needs an existing session; no `-p`/`exec` | CLI: `craft -p` (create session, send, print, exit) with `--output-format`, `--model`, `--permission-mode` | P0 · scripting and CI |
| Resume or continue in headless runs | Doc(headless) | missing | CLI flags | P1 |
| Structured output (`--json-schema`), budget cap, tool allow-list flags | Doc(headless) | missing | CLI + daemon limits | P2 |
| Stream events: init, status, hook, partial deltas, result with denials | T-HEAD-01 | partial — protocol events and `stream.notify` carry equivalent data | CLI mapping | P1 |
| Permission prompt tool for unattended runs | Doc(headless) | missing | Daemon: delegated approver client | P2 |
| Print mode waits for background work at exit | Doc(headless) | missing | CLI behaviour with monitors | P2 |
| SDK for external clients | Doc(headless) | has — `craft-client` over JSON-RPC (unix socket, WebSocket, HTTP, SSE) | — | P0 |
| Doctor (`claude doctor`) | Help | has — `craft doctor`, `craft diagnostics …` | — | P2 |
| Update / install / auth / purge subcommands | Help | n.a. / partial — `craft daemon install`, `craft config migrate` | — | P3 |
| Shell completions | Help | has — `craft completions` | — | P3 |
| Debug log, `--debug` flags | Help | partial — `--log-level` | — | P3 |
| Multiple model providers / gateway | T-MISC-01 | has — Anthropic and OpenAI-compatible adapters | — | P0 |
| Model aliases, `opusplan`, fallback model | Doc(model-config) | missing | Daemon: model routing policy | P2 |
| Effort levels and `ultrathink` keyword | Doc(model-config) | partial — `reasoning_effort` at session create | Daemon: per-session/turn effort | P1 |
| Fast mode | Doc(fast-mode) | n.a. | — | P3 |
| Advisor second model | Doc(advisor) | n.a. | — | P3 |
| Git worktree creation per session | Doc(worktrees) | has — `craft-git` worktrees, fork into worktree | TUI option | P2 |
| PR and CI integration (`/autofix-pr`, GitHub app) | Doc(github-actions) | n.a. | — | P3 |
| Remote and cloud execution of tools | Doc(claude-code-on-the-web) | partial — `craft-execution` remote executor | — | P3 |
| Telemetry opt-out, privacy | Doc(data-usage) | partial — `craft-observability` | doc | P3 |

### 2.10 Memory and instructions (WP12)

Added 2026-12-02 from `docs/research/tui/claude-code-memory.md` (35 documented rows D1-D35, 22 observed rows O1-O23, captures in `docs/tui/research-captures/memory/`). `Doc(memory)` is `https://code.claude.com/docs/en/memory`; `Obs(memory On)` is a row of the study. The three memory rows in §2.9 point here. 21 rows (13 P1, 4 P2, 4 P3; 2 `partial`, 2 `n.a.`, 17 `missing`). Status of each row on `main` is in its fourth column.

| Feature | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| Walk from the working directory to the repository root, on-demand nested `CLAUDE.md` / `AGENTS.md` with a `Loaded <path>` line | Doc(memory), Obs(O5) | missing — workspace root only | Resolver, durable activation (`instruction_activations`), `instructions.loaded` event — **WP12-T2** | P1 · project context |
| `CLAUDE.local.md` and `.craft/instructions.local.md` (uncommitted) | Doc(memory), Obs(O1) | missing | Resolver `local` source — **WP12-T2** | P1 |
| `@path` imports: depth four, cycle detection, code-span skipping, external-import trust | Doc(memory), Obs(O3, O4, O22) | missing | Import expander and trust check (WP1 trust record) — **WP12-T2** | P1 |
| Rules: `.claude/rules/*.md` unscoped at launch, `paths:` globs on demand | Doc(memory), Obs(O1, O5) | missing | Read `.craft/rules/` and `.claude/rules/` — **WP12-T2** | P1 |
| Instruction size policy, load diagnostics, `claudeMdExcludes` | Doc(memory) | partial — 16 KiB per file, silent truncation | Token budget, diagnostics, `instructions.exclude` — **WP12-T2** | P1 |
| `/memory`: instruction tree (imports, rules, local, user), memory list, auto-memory toggle, open file | Doc(commands), Obs(O12) | missing | TUI dialog over `instructions.resolve` and `memory.*` — **WP12-T6** | P1 |
| `/context` memory-files section with token counts | Obs(O12) | missing (`/context` itself is WP3) | `session.context` categories — **WP12-T5, T6** | P1 |
| `/init` generates `CLAUDE.md` / `AGENTS.md` | Doc(memory) | missing | Prompt template via the command registry — **WP12-T6** (after WP7) | P2 |
| Model-written memory: typed entries, `MEMORY.md`-style index in context, dedupe, delete, links | Doc(memory), Obs(O6-O9) | missing | `memory` tool + store + index contributor — **WP12-T1, T4** | P1 |
| Memory recall on demand and automatic relevant recall | Doc(changelog), Obs(O10, O14) | missing | `memory view/search` and deterministic FTS auto-recall — **WP12-T4** | P1 (tool), P2 (auto-recall) |
| Staleness: verify before recommending, `modified` timestamp | Obs(O6, O16) | missing | Claim checks through the executor, age buckets — **WP12-T4** | P1 |
| Memory size caps (index 200 lines / 25 KiB) and over-limit guidance | Doc(memory) | missing | Index renderer and write-time guidance — **WP12-T1, T4** | P1 |
| Agent-type memory (`memory:` frontmatter, user/project/local) | Doc(sub-agents), Obs(O7, O18, O19) | missing — depends on file-based agent definitions (WP9) | `agent` scope and `AgentProfile.memory` — **WP12-T5** | P2 |
| Subagents, forks, teammates load the same instructions | Doc(sub-agents), Obs(O18) | missing | Equivalence by construction (owner decision: no `omitClaudeMd`) — **WP12-T5** | P1 |
| Instructions and memory survive compaction and resume | Doc(context-window), Obs(O17) | partial — contributors are rebuilt per request, so text survives; on-demand files do not exist yet | Durable activations, `PinnedFacts.memories_changed` — **WP12-T5** | P1 |
| Pre-compaction memory flush | Doc(memory-tool, compaction) | missing | Optional extra turn, default off — **WP12-T5** | P3 |
| `#` quick-add | Obs(O11), Claim(S50) | n.a. — does not exist upstream | `/remember` instead — **WP12-T6** | P3 |
| Memory viewer, hub row "wrote N memories", transcript lines | Obs(O10) | missing | `memory.*` events and viewer — **WP12-T6** | P2 |
| Memory export and import (Claude Code layout) | Doc(managed-agents memory) pattern | missing | `memory.export/import` — **WP12-T3** | P2 |
| Auto-extraction sidecar (a background pass that writes memories) | Doc(changelog) only | missing | not planned; the model writes through the tool | P3 · mechanism Unverified |
| Team or shared memory stores across machines | Doc(changelog) | n.a. — daemon storage is shared by all clients of one daemon | none | P3 |

## 3. Where Craft is ahead of, or should differ from, Claude Code

These come from the trials and should not be copied.

| Claude Code behaviour | Evidence | Craft stance |
|---|---|---|
| Background work dies with the session; `--continue` cannot re-arm a monitor | T-MON-06 | Keep monitors and processes daemon-owned; a client exit never stops them; reattach shows them |
| Exit asks whether to stop tasks | T-MON-06 | Not needed: leaving detaches |
| One session in two terminals corrupts the transcript | Doc(sessions) | Multi-client attach is the design |
| Every Monitor batch costs a model turn even when told to stay silent | T-MON-02 | Offer a line filter so no turn is started without a match |
| Monitor bursts collapse to the first line in the collapsed row and truncate near 200 lines | T-MON-04 | Show a count (`+N lines`) in the row; keep the full output in the process log |
| Reserved or invalid key bindings fail silently | T-KEY-01 | Report in the help overlay and the status log |
| Unavailable commands are invisible or error out | T-CMD-01 | Craft lists them dimmed with the missing capability (keep) |
| `/diff` shows nothing for untracked files | T-EDIT-01 | Show new files as additions |
| `/plugin` detail omits some component kinds; uninstall leaves a cache copy | T-PLUG-06, T-PLUG-07 | List every component; delete on uninstall |
| `MCP` prompt label differs from the accepted command name | T-MCP-02 | One name everywhere |
| Plan mode needs a server-side classifier for subagent calls | T-PLAN-01 | Enforce plan mode in the application, no model-based gate |
| Auto mode depends on a server-side classifier | T-MODE-01 | Do not build a classifier now |
| Rewind list includes slash commands as rows | T-EDIT-01 | List only turns that changed something or carry a prompt |
| Vim NORMAL mode shows no indicator | T-CFG-01 | Show `NORMAL` |
| Classic renderer duplicates scrollback on resize (Claude Code's reason for fullscreen) | Claim(S16, S17) | Alternate screen only |

## 4. Summary

### 4.1 Counts

Rows in §2 (a row may stand for several commands or keys; the bundled-skill and account-command rows stand for about 80 commands):

| Craft today | Rows | of which P0 | P1 | P2 | P3 |
|---|---|---|---|---|---|
| has | 65 | 35 | 23 | 6 | 1 |
| partial | 77 | 11 | 42 | 16 | 8 |
| missing | 118 | 4 | 38 | 44 | 32 |
| n.a. | 18 | 0 | 0 | 0 | 18 |
| **Total** | **278** | **50** | **103** | **66** | **59** |

Reading: of 50 P0 rows Craft has 35, and 15 are open (11 partial, 4 missing). Of 103 P1 rows Craft has 23 and 80 are open. The strongest areas are transcript rendering, approval prompt, queue and steer, palette, themes, animation and durable detach and reattach. The weakest are approval modes and plan mode, context and model control, rewind, Monitor-style triggers, customisation (nothing reaches the TUI from a config file) and the whole extension family.

### 4.2 The 15 open P0 rows

| Row | Needed |
|---|---|
| Resume or continue at launch | CLI flags that open the TUI on a session |
| Mouse wheel (opt-in today) | on by default or auto-detected |
| `@` file mention (session paths only) | `workspace.list_files` |
| `/model` | durable model switch, `model.list` |
| `/plan`, plan mode, permission modes, mode cycle key and indicator (5 rows) | approval modes and plan mode in the application |
| Approve for session or project | grant scopes on `permission.approve` |
| `/tasks` view, list with live output and stop | `process.logs`, stop wiring, TUI keys |
| Live tail of a running command | render `tool.execution.output` frames |
| Session picker preview and rename | TUI |
| One-shot headless prompt | `craft -p` |

### 4.3 P0 and P1 gaps grouped into work packages

Order is by dependency and user value. "Daemon first" means the TUI row stays `unavailable` with the named reason until the capability exists (Craft's rule against cosmetic toggles).

| Package | Contents (rows) | Side | Priority |
|---|---|---|---|
| **WP1 Approval modes, plan mode, grants** | permission modes; Shift+Tab cycle and footer indicator; "approve and switch mode"; plan mode enforced in the application with a plan item and approval dialog; plan file editable externally; `AskUserQuestion`-style question dialog; grant scopes on approve (`session`, `workspace`, `project`) and refusal reason; "don't ask again" persisted as a rule; read-only rule listing (`/permissions`); protected-path defaults; workspace trust record and dialog | Daemon first, then TUI | P0 |
| **WP2 Workspace services** | `workspace.list_files` for `@`; `workspace.diff/status` for `/diff` and a review panel (include untracked files); `!` user shell command whose output enters context; instruction-file chain, `/memory` and `/init` (moved to WP12-T2 and T6) | Daemon + TUI | P0 (`@`), P1 |
| **WP3 Model, context, usage** | durable model and effort switch (`/model`, `/effort`); manual `session.compact` with focus text; context accounting (model window, categories) and `/context`; `session.usage`, pricing for cost, cache stats and `/usage` | Daemon + TUI | P0 (`/model`), P1 |
| **WP4 Rewind and branching** | file snapshots and restore (`checkpoint.create`, `workspace.snapshot/restore`); conversation rewind; Esc Esc menu with the six actions; ranged compaction for "summarize from/up to"; `/branch` with fork point; `/rename`; `/export` | Daemon + TUI | P1 |
| **WP5 Background work and Monitor** | `process.logs` and stop wiring; tasks overlay with live output, stop and signal keys; footer focus; process-exit and output-line triggers that start or queue a turn; durable monitor record with deadline, expiry event, end states; batching with per-event cap; line filter; Monitor permission = shell permission; promote a running tool to the background (Ctrl+B) | Daemon + TUI | P0 (list, output, stop), P1 |
| **WP6 Transcript and composer ergonomics (TUI only)** | live tool-output tail; click to expand; selection, copy and OSC 52 clipboard; transcript search and prompt jumps; reverse-search scope cycling; external editor on a free key; `?` alias for help; mouse on by default; session picker preview and rename; resume dialogs; todo checklist panel once a todo item exists | TUI | P0 (tail, wheel, picker), P1 |
| **WP7 Customisation wiring** | pass `TuiConfig` from the config file to the TUI (`HOOK(tui-config)`); theme picker and theme files; keybindings file with hot reload and warnings; `/keybindings`; read-write `/config`; custom command files shared through the daemon; user status command | CLI + TUI (+ daemon for commands) | P1 |
| **WP8 Headless and launch flags** | `craft -p` with `--output-format text|json|stream-json`, `--model`, `--permission-mode`, `--resume/--continue`; open the TUI on a session; stream mapping; print mode waits for background work | CLI | P0 (`-p`, resume), P1 |
| **WP9 Agents** | model-facing delegate tool and `agent.delegate`; child result to parent; per-child usage; file-based agent definitions; agent hub screen (see `docs/tui/agent-hub-research.md`); steer honoured by the runner | Daemon + TUI | P1 |
| **WP10 Ecosystem** | skills registry and `/skills` (`craft-skills`); MCP client and `/mcp` with per-server approval (`craft-mcp`); instruction and plugin trust rules defined before plugins land | Daemon + TUI | P1 (skills, MCP); hooks, output styles, plugins P2 |
| **WP12 Memory** | instruction resolver (parent walk, user and managed files, `.local`, imports, rules, on-demand activation, diagnostics); memory core (entities, revisions, `0020_memory`); memory service, `memory.*` protocol and events; model `memory` tool, index and recall, staleness claims (`0021_memory_search`); compaction, agent scope and replay; `/memory`, viewer, CLI. Six tasks T1-T6, waves A (T1, T2) / B (T3, T4) / C (T5, T6): `docs/research/tui/claude-code-memory.md` §5 | Daemon first, then TUI and CLI | P1 (P2 for agent scope, auto-recall, flush) |

### 4.4 Daemon capabilities required

| Capability | Needed by | Status on main |
|---|---|---|
| Session approval mode and plan mode enforcement | WP1 | missing (in flight) |
| Grant scopes and refusal reason on `permission.approve`; rule listing | WP1 | missing; server rejects non-`once` |
| Question request and answer (`AskUserQuestion`) | WP1 | missing |
| Workspace trust record | WP1 | missing |
| `workspace.list_files`, `workspace.diff/status` | WP2 | missing (in flight) |
| User shell command into session context | WP2 | missing |
| Instruction-file discovery chain and listing | WP2 | partial |
| Durable model and effort switch, `model.list` | WP3 | missing (in flight) |
| `session.compact` and context accounting | WP3 | missing (in flight) |
| `session.usage`, pricing | WP3 | missing (in flight); no `CostEstimator` wired |
| File snapshots and restore; conversation rewind | WP4 | missing; `craft-git` snapshot code unwired |
| `process.logs`, `ProcessControl` backend for stop and signal | WP5 | not yet / partial |
| Event-triggered turns (process exit, output line) with batching | WP5 | missing |
| Durable monitor record with deadline | WP5 | missing |
| Promote a running tool execution to a managed process | WP5 | missing |
| Live tool output to the hub (`stream.notify`) | WP5, WP6 | missing (in flight) |
| Todo item kind and tool | WP6 | missing |
| Prompt-template (custom command) registry | WP7 | missing |
| `agent.delegate`, delegate tool, child result reporting | WP9 | not yet (in flight) |
| Skills registry, `skill.list`; MCP client | WP10 | missing (in flight) |
| Instruction resolver, `instructions.resolve`, `instructions.loaded` event, durable activations | WP12-T2 | missing; `ProjectInstructions` reads three root files |
| Memory aggregate, revisions, change feed, `0020_memory` | WP12-T1 | missing |
| `memory.*` protocol, events, export/import, settings | WP12-T3 | missing |
| `memory` tool, index and recall contributors, claim verifier, `0021_memory_search` | WP12-T4 | missing |
| `PinnedFacts` memory changes, `AgentProfile.memory`, replay of instructions and index | WP12-T5 | missing |
| Hook runner; scheduler (`/loop`); goal evaluator; output-style profile | P2 items | missing |
| Image input | P2 | server rejects |

### 4.5 Decisions the study suggests

1. Build WP1 and WP8 first: without modes and plan mode Craft cannot match the default Claude Code workflow, and without `-p` it cannot be scripted. Both are daemon or CLI work that every client then shares.
2. WP5 is where Craft can be better than Claude Code. The daemon already owns processes; adding the monitor record and triggers gives Monitor semantics that survive client exit and daemon restart, which Claude Code's do not (T-MON-06).
3. Do not build an auto-mode classifier; the first version of "auto" can be `accept_edits` plus rules.
4. Wire `TuiConfig` from the CLI before adding customisation features; otherwise WP7 rows are unreachable.
5. Define plugin trust (no auto-approval, undeclared hosts flagged, reversible install) before any plugin loader, using the weaknesses in `claude-code-tui-features.md` §4 and the supply-chain claims (S12 to S14).
