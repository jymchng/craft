# Claude Code ↔ Craft parity matrix

- Status: **complete for this study (2026-12-01).** One row per Claude Code feature found by the study; counts and work packages in §4.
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

Craft architecture facts that shape many rows: sessions, turns, approvals, processes and agents are daemon-owned and survive any client; every client uses the same protocol; the TUI is an alternate-screen application (no scrollback renderer); queued input is kept locally in the TUI (design §4); `@` lists the session's workspace through the daemon (`workspace.list_files`).

## 2. Matrix

### 2.1 Launch, trust, renderer

| Feature | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| Start in a conversation straight away (no home screen) | UX §1, Doc(agent-view) | has — `craft` opens a conversation (owner direction, wave plan) | — | P0 · core |
| Continue most recent / resume by id or name at launch (`-c`, `-r`) | Help, Doc(sessions) | partial — `craft -c` (latest session of the cwd workspace), `craft -r <id>`, `craft -r` (session picker) open the TUI on the session (WP8; `TuiOptions.open_session` / `restore`); unknown id or no session exit 5 before the TUI starts (`craft-cli/tests/headless.rs`: `resume_of_an_unknown_session_is_a_clear_not_found`, `continue_without_a_session_or_workspace_is_not_found`); resume **by name** is not offered | resume by session title; an interactive test of the TUI open path | P0 · daily use |
| Name a session at launch; `/rename` | Help, T-MISC-01 | partial — `session.update{title}` exists; no `/rename` command or CLI `session rename` | TUI + CLI command | P1 · common |
| Fork on resume (`--fork-session`), `/branch` | Help, T-EDIT-01 | partial — `/fork` and `session.fork` exist (fork at turn/checkpoint and into a new worktree exist in protocol and CLI, not in the TUI command) | TUI: arguments for the fork point | P1 · common |
| Workspace trust dialog before loading project config | T-LAUNCH-01, UX §10.2 | missing | Daemon: workspace trust record; TUI dialog (needed once project hooks, rules, MCP load) | P1 · security |
| Trust dialog enumerates pre-approved rules, hooks, MCP servers | T-LAUNCH-01 | missing | Daemon: read-only listing of project policy and extensions | P1 · security |
| Project MCP server approval dialog | T-MCP-01 | missing (MCP client in flight) | Daemon: per-workspace server approval | P2 · with MCP |
| Start in a permission mode (`--permission-mode`) | Help, Doc(permission-modes) | partial — `craft -p --permission-mode default\|acceptEdits\|bypassPermissions\|dontAsk` is a client-side approval mapping (`headless/policy.rs`; tests `an_approval_nobody_can_give_fails_fast_with_exit_11`, `allowed_tools_and_bypass_approve_through_the_protocol`, `dont_ask_declines_and_lets_the_turn_finish`); `plan` exits 7; no TUI flag (durable modes in flight) | Daemon: session approval mode; forward the flag; TUI flag | P1 · common |
| Safe mode / bare mode / restricted mode | Help, Doc(headless) | missing | CLI flag + daemon extension gating | P2 · after extensions |
| Worktree session (`--worktree`) | Help, Doc(worktrees) | missing | Daemon: worktree isolation per session (owner requirement for subagents) | P2 · ties to subagent isolation |
| Background start (`--bg`) | Help, Doc(agent-view) | has — `session.set_execution_mode`, `/background`, `/mode`; sessions are daemon-owned so detaching is the default | — | P2 · small |
| Exit prints the resume command (and no cost summary) | T-EXIT-01, UX §13.1, Usage §3.8, Doc(changelog 2.1.31, 2.1.299, 2.1.317) | missing — `/exit` detaches; no resume command is printed. Claude Code prints only `Resume this session with <command>` (session id, launch flags repeated); it prints **no** cost or token summary at exit (Inferred: nothing documents one) | TUI/CLI line on exit naming `craft --resume <id>`; do not add a cost line | P2 · convenience |
| Exit guard when background work runs ("stop tasks / move to background / stay") | T-MON-06 | n.a. — leaving detaches and never stops sessions; tasks keep running | — (document the difference) | P3 · design already safer |
| Continue notice for lost background work | T-MON-06 | n.a. — the daemon keeps processes; recovery is explicit | — | P3 |
| Alternate-screen (fullscreen) renderer: fixed composer, virtual transcript | T-FS-01, Doc(fullscreen) | has — the TUI is alternate-screen with a virtualised transcript | — | P0 · core |
| Classic inline renderer (scrollback-based) | UX §2 | n.a. — Craft chose alternate screen only | — | P3 · design choice |
| `/tui` switch command | T-FS-01 | n.a. — single renderer | — | P3 |
| In-app scrolling (PgUp/PgDn, Ctrl+Home/End), auto-follow, jump to bottom | T-FS-01 | has — PgUp/PgDn, Ctrl+Home/End, wheel; follow state in transcript | pill with new-message count if missing | P0 · core |
| Mouse: wheel scroll | T-FS-01 | has (WP6) — mouse reporting is on by default (`mouse = false` turns it off); native selection then needs Shift+drag | — | P0 |
| Mouse: click to expand a collapsed item, click to place cursor, select and copy | T-FS-01, Doc(fullscreen) | partial (WP6) — a click expands or collapses the entry under it; no click-to-place-cursor, drag selection or copy on select | TUI: in-app selection | P1 · parity with fullscreen |
| Clipboard: OSC 52, native tool, tmux buffer; copy on select | Doc(fullscreen) | partial (WP6) — `/copy [N]` puts a response's Markdown source on the clipboard with OSC 52 (works over SSH and in tmux with `set-clipboard on`); no native tool, no copy on select | TUI: selection | P1 · needed because the alt screen blocks native selection |
| Transcript mode with search (`/`, `n/N`), `{ }` prompt jumps, write to scrollback, open in `$EDITOR` | T-FS-01, Doc(fullscreen) | partial (WP6) — Ctrl+O detail view, item focus, Ctrl+F search with highlighted, wrapping older matches, Alt+{ / Alt+} prompt jumps; no write to scrollback (alt screen only) or transcript in `$EDITOR` | TUI: export | P1 · long sessions |
| Sticky header with the last prompt | Doc(fullscreen) | missing | TUI | P2 |
| Focus view (`/focus`) | T-FS-01 | missing | TUI | P2 |
| Side diff panel with per-turn sources (`/diff`) | T-EDIT-01, Doc(interactive-mode) | partial — `/diff` overlay from `workspace.status` + `workspace.diff` (file list, numbered diffs, untracked as additions); no side panel beside the conversation, no per-turn sources (tests: `src/dispatch/controls/tests.rs`, `tests/controls.rs`, snapshots `diff_list`, `diff_detail`) | Daemon: per-turn change sources; TUI side panel | P1 · review loop |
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
| Kill and yank (Ctrl+K/U/W/Y); kill-ring cycle (Alt+Y) | Doc(interactive-mode) | has (WP6) — 16-entry kill ring; Alt+Y right after Ctrl+Y cycles | — | P3 |
| Bounded composer height with internal scroll | UX §11.1 | has — grows to max(3, rows/3) then scrolls | — | P0 |
| History per workspace, Up/Down | UX §11.3 | has (WP6) — entries tagged with workspace and session; Up/Down browse this workspace and never lose the draft (property test); kept across runs when the host passes a `PromptHistoryStore` (the CLI does not yet) | CLI: a store | P0 |
| Reverse history search (Ctrl+R) with scope cycling | T-COMPOSER-01 | has (WP6) — `search prompts (<scope>): <query>`; Ctrl+S cycles this workspace / this session / all sessions | — | P1 |
| Stash and restore draft (Ctrl+S) | T-COMPOSER-01 | has (WP6) — Ctrl+S in the composer stashes (with cursor and pastes), restores on an empty composer, swaps when both exist; with neither it still opens the sessions overlay | — | P2 |
| Recover a cleared draft | Doc(interactive-mode) | has — Ctrl+C clears and Up brings it back | — | P1 |
| Paste collapse to a placeholder; expand | T-COMPOSER-01 | has (WP6) — Claude Code's `[Pasted text #N +L lines]` above 8 lines or 800 bytes, expanded on send, Alt+V expands in place | — | P1 |
| Image paste as chips | Doc(interactive-mode) | missing — the server rejects `artifact_ids` inputs ("not supported yet") | Daemon: image input; TUI | P2 |
| Invisible-character stripping on paste | Doc(interactive-mode) | has — paste is sanitised (design §4) | — | P2 |
| `/` command completion, two columns, descriptions | UX §11.5 | has | — | P0 |
| Unavailable commands shown with the reason | (Craft design) | has — better than Claude Code | — | P0 |
| "Did you mean" for unknown commands | UX §11.5 | has | — | P1 |
| Mid-prompt `/` completion | Doc(interactive-mode) | missing | TUI | P3 |
| Argument hint after Tab | T-MCP-02 | partial — synopsis shown in the list | TUI | P3 |
| `@` file mention | T-COMPOSER-01 | has — fuzzy completion from `workspace.list_files` (prefix, directories, debounce, pages); sent as text (tests: `src/dispatch/controls/tests.rs`, `tests/controls.rs`, snapshot `at_completion`) | Protocol: a file-reference input kind on `turn.start` (gap) | P0 · daily use |
| `@` agent mention, `@` MCP resource | T-MCP-04 | missing | Daemon: agents/MCP resources | P2 |
| `!` shell mode | T-BANG-01 | missing | Daemon: run a user shell command into context | P1 · common |
| `#` memory shortcut | Claim(S50) | n.a. — removed upstream | — | P3 |
| Emoji shortcodes | Doc(interactive-mode) | missing | TUI | P3 |
| `?` shortcut panel | UX §7 | has (WP6) — `?` on an empty composer toggles a panel generated from the registry; the status line says `? for shortcuts`; F1 remains the full help | — | P1 |
| External editor (Ctrl+G, Ctrl+X Ctrl+E) | Doc(interactive-mode) | has (WP6) — Ctrl+G in the composer (the palette keeps F2, and Ctrl+G elsewhere) opens `$VISUAL`/`$EDITOR` through an effect; no Ctrl+X chord (chords are not supported) | — | P1 · long prompts |
| Prompt suggestions | Doc(interactive-mode) | missing | Daemon: suggestion call | P3 |
| Spell check | Doc(interactive-mode) | missing | TUI | P3 |
| Voice dictation | Doc(voice-dictation) | n.a. — account feature | — | P3 |
| Vim editing mode | T-CFG-01 | has (WP6) — `editor_mode = "vim"`: insert, normal, visual; `-- INSERT --`, `-- NORMAL --`, `-- VISUAL --` on the composer rule; Esc leaves insert mode instead of interrupting | CLI: map `editorMode` | P2 · loyal users |
| Queue while busy; list of queued input | UX §11.4 | has — local queue shown above the composer | — | P0 |
| Take back queued input | UX §11.4 | has (WP6) — Up on an empty composer takes the newest back (Alt+Up too); Esc interrupts and moves every queued input back into the composer; `/unqueue` | — | P1 |
| Send now / steer the running turn | Doc(interactive-mode) | partial — Alt+S and `turn.steer` exist; daemon runner ignored the steer inbox (in flight) | Daemon: honour steer | P1 |
| Queue-only submit; mid-turn injection | Doc(keybindings) | partial — local queue sends one by one | TUI | P2 |
| Interrupt (Esc) | UX §7 | has | — | P0 |
| Double-press Ctrl+C to leave | UX §7 | has — 800 ms window | — | P0 |
| Per-session prompt colour and name on the rule | T-MISC-01 | missing | TUI + session metadata | P3 |
| Footer hints that change with state | UX §12.1 | has (WP6) — `? for shortcuts` while idle, `esc to interrupt · enter queues · alt+s sends now` while a turn runs, `Showing detailed transcript · ctrl+o to toggle`; keys come from the registry | — | P1 |

### 2.3 Slash commands

Craft's commands on `main` (design §7): `/help /sessions /resume /approvals /tasks /agents /new /clear /back /interrupt /cancel /steer /archive /fork /mode /background /foreground /attach /detach /history /unqueue /theme /status /config /refresh /stop /retry /exit`; `/model /compact /context /usage /cost /diff /plan /permissions /skills` and `/<skill-name>` work when the server lists their methods. Rows below give Claude Code's command first.

| Command | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| `/help` | T-MISC-01 | has — `/help`, F1 | — | P0 |
| `/clear` (`/new`, `/reset`) | UX §13.1 | has — `/clear`, `/new` start a new session; old stays resumable | — | P0 |
| `/exit` (`/quit`) | T-EXIT-01 | has — detaches | — | P0 |
| `/resume [session]` | UX §13.1 | has — `/resume` with picker | picker preview and rename keys | P0 |
| `/status` | T-MISC-01, capture 25, Usage §2 | has — connection, session, notifications. Claude Code opens one Settings dialog with tabs `Status · Config · Usage · Stats`; the Status tab lists version, session name and id, session kind, cwd, auth, base URL, model, setting sources, managed settings, organisation policy | add model, base URL, MCP count when available (tab shape: see the dialog row below) | P0 |
| `/model [name]` | T-MISC-01 | has — picker from `model.list` (provider, window, tags, current marked, effort ←/→), `/model [provider/]model [effort]`, `session.set_model` with structured errors, "applies from the next turn" (tests: `src/dispatch/controls/tests.rs`, `tests/controls.rs`, snapshot `model_picker`) | — | P0 · model choice is basic |
| `/effort [level]` | T-MISC-01 | partial — effort is chosen in the `/model` picker (←/→) or `/model <model> <effort>`; no separate `/effort` command or slider | TUI: `/effort` command | P1 |
| `/fast` | Doc(fast-mode) | n.a. — Anthropic pricing mode | — | P3 |
| `/permissions` | T-PERM-01 | has — overlay on `permission.list_policies`: mode and bypass availability on top, rules grouped by source (configured, workspace/project grants, session grants) with effect, target, scope, expiry and reason; `d` revokes a grant through `permission.update_policy` when the server lists it (today's daemon does not) (tests: `src/dispatch/permissions/tests.rs`, `tests/permissions.rs` `slash_permissions_groups_rules_by_source_and_revokes_grants`, `a_session_grant_is_created_listed_and_revoked`; snapshot `permissions_overlay`) | — | P1 |
| `/plan [text]` | T-PLAN-01 | has — toggles `plan` and `default` through `session.set_permission_mode`; with a text, enters plan mode and sends the text once the server confirms; banner while planning (tests: `src/dispatch/permissions/tests.rs`, `tests/permissions.rs` `slash_plan_toggles_and_sends_its_description_once_planning`, `a_refused_plan_puts_the_description_back`, `the_plan_banner_and_indicator_follow_the_event_stream`) | — | P0 · core workflow |
| `/compact [focus]` | UX §1.6 | has — `session.compact` with an idempotency key and focus text; busy (`-32005`) explained; request and `✻ Conversation compacted · before → after` lines (tests: `src/dispatch/controls/tests.rs`, `tests/controls.rs`, snapshot `compaction_lines`) | — | P1 |
| `/autocompact [auto\|<tokens>]`, `--autocompact`, `/config` Auto-compact window row | Doc(commands, model-config), Usage §3.4, Doc(changelog 2.1.221, 2.1.334) | missing — `session.context` already reports the compaction strategy and threshold; no way to set the window. Claude Code saves it per model (`auto` is about 400K on 1M-window models) and shows it as `Auto-compact window:` under `/context` | Daemon: compaction threshold setting (per model); TUI command and `/config` row | P2 |
| `/context` grid and legend (20 by 10 cells `⛁ ⛀ ⛶ ⛝`, model, `used/window tokens (%)`) | T-MEM-01, capture 28, Usage §3.3 | partial — `/context` tab from `session.context`: model and source, window, max output, session cap, last request size and share, cached tokens, a 20-cell `█░` bar, compaction strategy and threshold, last summary (code `craft-tui/src/screens/usage.rs`; tests `src/dispatch/controls/tests.rs`, `tests/controls.rs`, snapshot `context_indicator`). No category grid; the screen says the breakdown is not reported by the daemon | TUI grid once the daemon reports categories | P1 |
| `/context` per-category table (system prompt, system tools, MCP tools and instructions, custom agents, memory files, skills, messages, free space, auto-compact buffer) | capture 28, Usage §3.3, Doc(agent-sdk getContextUsage) | missing — the runtime context engine builds system, tools and messages for every request and counts them (`craft-runtime/src/context/engine.rs`, `tokens.rs`), but the split is neither persisted nor sent in `session.context` | Daemon: per-category accounting (runtime reports the split; `session.context.categories`); counts use provider usage plus a local estimate, as Claude Code does | P1 · first tool users reach for when sessions get slow or costly |
| `/context all` and per-item lists (memory files, MCP tools, agents, skills by source, message breakdown by tool) | Usage §3.3, Doc(commands) | missing | Daemon: item-level accounting; TUI expandable list | P2 |
| `/context` optimisation suggestions (heavy tools, memory bloat, capacity) | Usage §3.3, Doc(changelog 2.1.74) | missing | Daemon: rules over the category data; TUI lines | P3 |
| `/usage` and `/cost` commands (cost alias opens the same view) | T-MISC-01, Usage §2, Doc(commands) | has — `/usage` and `/cost` open the `Usage` tab of the context and usage overlay from `session.usage` (`craft-tui/src/commands/controls.rs`; tests `src/dispatch/controls/tests.rs`, `tests/controls.rs`); open during a busy turn | — | P1 |
| `/stats` alias and Stats tab (favourite model, usage graph and heatmap, streak, most active day, daily token chart, `r` range 7d/30d/all, Ctrl+S copy) | Doc(commands), Doc(changelog 2.0.64, 2.1.6, 2.1.221, 2.1.330), Usage §3.1 (not captured) | missing — no `/stats`; `session.usage` is per session, there is no cross-session aggregate | Daemon: `usage.report` over the durable usage records (by day, model, workspace); TUI tab | P2 · per-user history |
| Settings-style dialog with tabs `Status · Config · Usage · Stats` (Up and Down move between tab row and content) | capture 25, Doc(changelog 2.1.118, 2.1.281), Usage §3.1 | partial — separate overlays: `/status`, `/config`, and `/usage` with tabs `Context` and `Usage` (Tab switches) | TUI: one tabbed dialog; part of the visual parity gate | P3 · layout only |
| `/usage` Session block: `Estimated cost` | T-MISC-01, Usage §3.1, Doc(costs) | missing — the overlay shows the cost, but **no code prices tokens**: `CostEstimator` has no production implementor, so every `cost_micro_usd` is 0 and the overlay prints `(no price reported for these models)` | Daemon: price table and estimator (next row); explicit `unpriced` state | P1 · cost visibility |
| `/usage` Session block: `Total duration (API)` and `Total duration (wall)` | T-MISC-01, Usage §3.1, Doc(costs) | missing — `UsageRecord.duration_ms` (request latency) is recorded per request but `session.usage` returns no durations | Daemon: sum API time and session wall time in `session.usage`; TUI lines | P1 · cost visibility |
| `/usage` Session block: `Total code changes: N lines added, M removed` | Usage §3.1, Doc(costs), Doc(statusline cost.total_lines_*) | missing — no line counts are tracked for edits | Daemon: count added and removed lines in the edit and patch tools' results; session total | P2 |
| `/usage` Session block: `Usage by model` (input, output, cache read, cache write, cost per model) | Usage §3.1, Doc(costs, agent-sdk modelUsage) | partial — per-model rows with input, output, cached share, reasoning and request count; **no cache-write tokens** (`TokenUsage` has no field; the provider layer's `cache_write_tokens` is dropped in `craft-runtime/src/agent/model.rs` `to_tokens`) and no cost | Domain: cache-write tokens (5m and 1h where reported) in `TokenUsage` and `UsageRecord` with a storage migration; TUI column | P1 |
| Subagent and child-session spend in `/usage` | Usage §3.1, Doc(costs), Doc(agent-sdk cost-tracking) | partial — `session.usage` has `include_children` and a `children` roll-up; the TUI sends `include_children: false` (`craft-tui/src/client/controls.rs`). Sessions are equivalent, so the roll-up is a labelled addition, never merged into the parent's own totals | TUI: request the roll-up and show `+ N child sessions` | P1 |
| Session totals reset on `/clear`, restored on resume | Doc(costs, agent-sdk cost-tracking), Doc(changelog 2.1.211, 2.1.277) | has — `/clear` starts a new session whose totals start at zero; totals are derived from durable usage records, so they survive resume, daemon restart and client exit (Claude Code keeps counters in memory, writes them at exit, and zeroes them after a crash) | — | P2 |
| Plan usage breakdown: usage attributed to skills, subagents, plugins and MCP servers; `d` and `w` (24h, 7d) keys | Doc(costs), Doc(changelog 2.1.149, 2.1.222), Usage §3.1 | missing — usage records carry provider and model only, not agent, skill or tool | Domain and storage: `agent_id`, `skill`, `tool` attribution on usage records; TUI breakdown (Craft equivalent of the plan breakdown, available on every provider) | P2 |
| Usage recommendations (share of usage, `f` applies the fix), Loops rows | Doc(costs), Doc(changelog 2.1.243, 2.1.299, 2.1.305) | missing | Needs the attribution row above; TUI | P3 |
| Usage-credits row in `/usage`, and the gateway `Spend limit` bar and `Spend (UTC)` row | Doc(costs, claude-apps-gateway-spend-limits), Doc(changelog 2.1.251, 2.1.284, 2.1.319) | n.a. — Anthropic billing and the Claude apps gateway. Craft equivalent: per-session budgets (`max_cost_micros`) and provider rate-limit headers, see the rows below | — | P3 |
| `/rewind` (`/checkpoint`, `/undo`) | T-EDIT-01 | has — `/rewind` with aliases `/checkpoint`, `/undo` opens the rewind picker over `session.checkpoints.list`; restore runs `session.rewind` (ADR 0021; `crates/craft-tui/src/screens/rewind.rs`, `crates/craft-daemon/tests/e2e_rewind.rs`) | — | P1 |
| `/branch [name]` | T-EDIT-01 | partial — `/fork` exists | alias and naming | P1 |
| `/fork [prompt]` (copy to a background session) | Doc(agent-view) | partial — `/fork` + `/background` | combine | P2 |
| `/background` (`/bg`) | T-BG-01 | has — `/background`, `/mode` | — | P1 |
| `/rename [name]` | T-MISC-01 | partial — `session.update{title}` exists, no command | TUI over `session.update` | P1 |
| `/export [file]` | T-EDIT-01 | partial — CLI `session transcript` prints a transcript; `diagnostics.export` not yet; no TUI command | TUI: render items to text | P2 |
| `/copy [N]` | Doc(commands) | missing | TUI + clipboard | P1 |
| `/diff` | T-EDIT-01 | has — overlay from `workspace.status`/`workspace.diff`; Enter/→ open, ←/Esc back; truncation and binary marked; non-git reason shown (tests: `src/dispatch/controls/tests.rs`, `tests/controls.rs`) | — | P1 |
| `/tasks` (`/bashes`) | T-MON-02, T-MON-08 | partial — Claude Code's `Background` dialog: `N background tasks`, groups `Shells` and `Background agents`, collapsed `Earlier in this session (N)`; on an agent row Enter opens the agent detail view, `x` stops it after a confirmation (`agent.cancel`), `f` moves it to the foreground (TUI subagent display, 2026-12-02; tests `dispatch::subagents::tests`, snapshot `tasks_dialog`). Shell rows stay read-only; the daemon side is done (`process.logs`, `process.stop`, `monitor.list/stop`) | TUI shell stop key, monitors and output view | P0 |
| `/agents`, `/list-agents` (`/peers`) | UX §9.4, A12 | has — `/agents` lists the agent types from `agent.definitions.list` with the open session's workspace (built-in, then custom user and project definitions, untrusted project ones marked), plus every type the server reports for a child of the session (`AgentNode.activity.agent_type`); an older server without the method gets the documented built-ins and a note; running children are in `/tasks` and the agent panel (tests `tests/subagents.rs` `agents_lists_the_definitions_the_daemon_resolved`, `agents_falls_back_to_the_builtin_types_on_an_older_server`) | — | P1 |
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
| `/skills`, `/reload-skills` | T-MEM-01 | has — overlay on `skill.list` (rescans on every call; `r` reloads): scope, available/untrusted/unavailable, integrity, argument hint, pre-approved tools, path; tabs Shadowed, Missing, Problems; Enter writes `/name ` into the composer; no token estimates or visibility toggle (tests: `src/dispatch/permissions/tests.rs`, `tests/permissions.rs` `slash_skills_shows_state_integrity_pre_approved_tools_and_the_other_lists`, `skills_are_listed_and_activated_for_a_turn`; snapshots `skills_overlay`, `skills_problems`) | — | P1 |
| `/plugin`, `/reload-plugins` | T-PLUG-06 | missing | Daemon: extension packaging | P2 |
| `/mcp` | T-MCP-05 | missing (`craft-mcp` in flight) | Daemon: MCP client; TUI panel | P1 |
| `/sandbox` | T-MISC-01 | missing | Daemon: execution-backend and sandbox policy listing | P2 |
| `/add-dir`, `/cd` | Doc(commands) | missing | Daemon: workspace roots change | P2 |
| `/focus`, `/scroll-speed`, `/color`, `/terminal-setup`, `/tui` | T-FS-01, T-MISC-01 | missing / n.a. (`/tui`) | TUI | P2–P3 |
| `/doctor`, `/debug`, `/feedback`, `/bug`, `/release-notes`, `/heapdump` | T-MISC-01 | partial — CLI `craft doctor` and `craft diagnostics …` exist; no TUI command | TUI command over `diagnostics.run` | P2 |
| `/code-review`, `/review`, `/security-review`, `/simplify`, `/batch`, `/run`, `/verify`, `/deep-research`, `/team-onboarding`, `/update-config`, `/fewer-permission-prompts`, `/workflows`, `/dataviz`, `/loop`-style bundled skills | T-CMD-01 | missing | Content shipped as skills/workflows once the skills mechanism exists | P3 · content, not UI |
| `/insights` (HTML report of how you use Claude Code from up to 200 sessions; costs tokens) | Doc(commands, costs), Usage §3.11 | missing | Content shipped as a skill over the usage report once `/stats` data exists | P3 · content |
| `/login`, `/logout`, `/upgrade`, `/usage-credits`, `/passes`, `/privacy-settings`, `/rate-limit-options`, `/mobile`, `/desktop`, `/remote-control`, `/teleport`, `/remote-env`, `/web-setup`, `/schedule`, `/autofix-pr`, `/ultrareview`, `/ship`, `/steward`, `/install-github-app`, `/install-slack-app`, `/chrome`, `/voice`, `/advisor`, `/artifacts`, `/design*`, `/slides`, `/motion`, `/whiteboard`, `/stickers`, `/radio`, `/powerup`, `/import`, `/setup-bedrock`, `/setup-vertex`, `/restart`, `/stop`, `/skill-doctor`, `/auto-mode-setup`, `/claude-*` | Doc(commands), T-MISC-01, Usage §2 | n.a. — Anthropic account, cloud or product specific (Craft's `/stop` means something else). `/usage-credits` (formerly `/extra-usage`) opens usage-credit billing in a browser, or sends a Team or Enterprise member's request to an admin; `/rate-limit-options` is the menu shown when a plan limit blocks a request (wait and continue, add credits, upgrade, stop) | — | P3 |
| Custom command files with `$ARGUMENTS` | T-CMD-02 | missing | Daemon: prompt-template registry shared by clients | P1 |
| MCP prompts as commands | T-MCP-02 | missing | Daemon: MCP prompts; fix the label/name mismatch that Claude Code has | P3 |
| Skill stacking `/a /b text` | Doc(commands) | missing | with skills | P3 |
| Unknown command handled locally | UX §11.5 | has | — | P0 |
| Command palette over all commands | (Craft design) | has — F2 / Ctrl+G; Claude Code has none | — | P1 |
| Commands run while a turn is busy (`/status`, `/tasks`, `/usage`, `/model`) | Doc(interactive-mode) | has — overlays open during turns; `/model` applies from the next turn | — | P1 |
| Dialog dismissal leaves a transcript line | T-HOOK-02 | n.a. — style choice | — | P3 |

### 2.4 Keybindings

| Feature | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| Submit / newline / editing / history / interrupt / quit defaults | UX §7 | has | — | P0 |
| Mode cycle (Shift+Tab) and footer indicator | T-MODE-02 | has — Shift+Tab cycles default, accept edits, plan (then bypass when the operator enabled it); `⏵⏵ accept edits on (shift+tab to cycle)`, `⏸ plan mode on`, `⏵⏵ bypass permissions on`; rapid presses are coalesced (tests: `src/dispatch/permissions/tests.rs`, `tests/permissions.rs` `shift_tab_cycles_default_accept_edits_plan_and_coalesces_presses`, `bypass_is_in_the_cycle_only_when_the_operator_enabled_it`, `shift_tab_cycles_modes_through_the_daemon`; snapshots `mode_*`) | — | P0 · tied to modes |
| Detail view toggle (Ctrl+O) | UX §7 | has | — | P0 |
| Task list (Ctrl+T) | UX §7 | has — Ctrl+T opens background tasks (Claude Code: checklist) | todo checklist surface | P1 |
| Model picker key (Alt+P), thinking toggle (Alt+T), fast (Alt+O) | Doc(keybindings) | partial — Alt+P opens the model picker; no thinking or fast toggles | Daemon: thinking/fast settings | P2 |
| Background the running command (Ctrl+B) | T-BG-02 | partial — daemon `tool.background` done | TUI binding | P1 |
| Stop all agents (Ctrl+X Ctrl+K ×2) | Doc(keybindings) | partial — `agent.cancel` per child from the panel, the dialog and the detail view (`x`, confirmed) | TUI chord binding | P2 |
| Footer navigation (Down to focus counters, Enter, `x` stop) | T-MON-02 | partial — Ctrl+T overlay and sessions overlay with keys; no footer focus | TUI | P1 |
| User keybindings file, hot reload, `null` unbind | T-KEY-01 | partial — overrides and unbinding exist in `TuiConfig`; no file is read (`HOOK(tui-config)`); no hot reload | CLI wiring; TUI watcher | P1 |
| Named contexts (27) and `namespace:action` ids | Doc(keybindings) | has — scopes and command ids (`component:composer`, `composer.submit`) | — | P1 |
| Chords with a prefix | T-KEY-01 | missing | TUI | P2 |
| Bind a key to a slash command (`command:<name>`) | T-KEY-01 | partial — keys resolve to command ids that also have slash names | expose in the override file | P2 |
| Reserved and invalid bindings are reported | T-KEY-01 | missing — not confirmed | TUI: warn (Claude Code fails silently) | P2 |
| Dialog keys: tabs, list paging, `j/k`, number picks | UX §10.4 | has — list and approval scopes | — | P1 |
| Transcript-mode keys (search, jump prompts, page) | T-FS-01 | has (WP6) — item focus, page and top/bottom keys, Ctrl+F search, Alt+{ / Alt+} prompt jumps (no separate transcript mode, so the keys are modified) | — | P1 |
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
| Three-line preview with `… +N lines` and expand | UX §9.1 | has (WP6: `… +N lines (ctrl+o to expand)`, `Read 3 files (ctrl+o to expand)`) — `tool_preview_lines`, Ctrl+O, Enter on focus, click | full output on demand needs a tool-execution to invocation lookup | P0 |
| Numbered diffs with word-level emphasis | UX §9.1 | has — `components/diff.rs`; word emphasis to confirm | — | P0 |
| Grouping of reads and searches into one line | UX §9.2 | has — "Read 3 files, ran 1 search" | — | P1 |
| Live tail of a running command | UX §9.3 | partial — `tool.execution.output` events exist; live frames are not rendered (intake handles deltas only) | TUI: render output frames; Daemon: live tool output to the hub (in flight) | P0 · long commands look hung |
| Reasoning summary line | UX §8.1 | has — `∴` line | — | P1 |
| Thinking time escalation wording | Anim §4.3 | has — animation system | — | P2 |
| Turn summary line (duration, tokens, cost) | UX §8.1, capture 06, Usage §3.6 | partial — `completed in 4s · 1.2k in / 356 out tokens · $0.0000` (`craft-tui/src/screens/conversation/blocks.rs`). Two defects: the cost is **always shown as `$0.0000`** because `craft-server/src/mapping/turn.rs` sets `cost_usage` even when nothing priced it (not "empty"), and Claude Code's own line is `Worked for 10s · done 12:58 PM` with no cost or tokens | Daemon: price table and an explicit unpriced state; TUI: hide the cost when unpriced; optional `done HH:MM` | P1 · wrong data on every turn |
| Live output-token counter beside the spinner (`↓ 5.5k tokens`: main turn, includes foreground subagents, resets per turn and on compaction) | Doc(costs), Anim §4.4, Doc(changelog 2.1.84, 2.1.328), Usage §3.6 | missing — agent panel rows show `↓ tokens` per child; the main turn has no live counter | Daemon: per-request usage deltas on the stream; TUI spinner suffix | P2 |
| Detailed transcript with time and model stamps | UX §9.2 | has (WP6) — Ctrl+O expands everything and stamps each response `HH:MM:SSZ · <model>` (server time, UTC) | — | P1 |
| Task checklist (todo list) | Doc(interactive-mode) | missing — no todo tool or item kind | Daemon: todo/plan item kind + tool; TUI panel | P1 · visible progress |
| AskUserQuestion dialog (options, free text, "chat about this") | T-PLAN-01 | missing — no question tool or item | Daemon: question/elicitation request + response method; TUI dialog | P1 · plan mode depends on it |
| Skill load line, MCP call line, scheduled-task line | T-SKILL-01, T-MCP-03, T-LOOP-01 | missing | with skills, MCP, scheduling | P2 |
| Subagent line, backgrounded agent line, finished line | T-AGENT-01, B14–B16 | has — a `delegate` call renders `● Agent(<description>) <model>` with `⎿ Backgrounded agent (↓ to manage · ctrl+o to expand)`, or a live block for a foreground call; `delegation_message` renders `Message queued for delivery …` / `Resuming agent …`; the `agent_result` report is the notice `● Agent "<description>" finished · <elapsed>`, collapsed, Ctrl+O shows report, structured result and artifacts; Tab opens the child (snapshots `spawn_block`, `finished_notice`, `agent_result_expanded`) | — (the delegation id is read from the tool's text output: the tool result item has no structured data) | P1 |
| Agent list in the footer with "waiting on N shells" | T-BG-04, B6–B9 | has — agent panel under the composer: `● main`, then `◯ <type> (+N) <activity> … <elapsed> · ↓ <tokens> tokens` in start order, 5 rows then `↓ N more`, `▲` for `needs_input`, `waiting on N agents` for a child whose own children work; footer pill `← N agents · M background tasks · ↓ to manage`; Down focuses the pill, then the rows (Enter view, `x` stop, `f` foreground, Esc back); static glyphs, one repaint per second of the digits only while a child works, none when idle (snapshots `panel_three`, `panel_seven`, `footer_pill`; tests `only_the_digits_repaint…`, `an_idle_panel_costs_no_redraw…`) | Daemon: "waiting on N shells" needs the child's processes in `AgentNode`; the activity cell does not yet read `AgentNode.activity` `tool_call_count` / `last_tool` / `last_activity_text` (follow-up) | P2 |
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
| Approve for session / workspace / project ("don't ask again") | T-BG-01 | has — options from `ApprovalRequest.offered_scopes` in Claude Code's words (`Yes, and don't ask again for: <target> (this session)`); the grant outcome is reported, a refused grant with its reason while the approval stands (tests: `src/dispatch/permissions/tests.rs`, `tests/permissions.rs` `options_follow_the_offered_scopes_in_claude_code_words`, `a_created_grant_is_reported_and_refreshes_the_rules`, `a_refused_grant_says_why_and_that_the_approval_stands`, `a_refused_grant_keeps_the_approval`; snapshot `approval_scopes`) | — | P0 · prompt fatigue |
| Edit-before-approve, amend with Tab | UX §10.3 | partial — comment (`c`) exists; no amend of the command | TUI | P2 |
| Approval decided by another client | (Craft design) | has — auto-close | — | P0 |
| Permission modes: manual, accept edits, plan, auto, dontAsk, bypass | T-MODE-02 | partial — durable `default`, `accept_edits`, `plan`, `bypass` (operator switch) enforced by the daemon and switchable from the TUI; no `auto` or `dontAsk` | Daemon: `auto`, `dontAsk` | P0 · core |
| Mode cycle key and footer indicator | T-MODE-02 | has — `permission` status segment from `Session.permission_mode` and `session.permission_mode.changed`; refusals explained (tests: `src/dispatch/permissions/tests.rs`, `tests/permissions.rs` `a_refused_mode_change_is_explained_and_the_indicator_falls_back`, `a_refused_mode_is_reported_and_bypass_needs_the_operator`) | — | P0 |
| "Approve and switch mode" option in prompts | T-BG-01, T-EDIT-01 | missing | Daemon + TUI | P1 |
| Plan mode: read-only exploration, plan file, approval dialog | T-PLAN-01, UX §10.4 | partial — plan mode is enforced by the daemon (writes, shell, git denied) and entered with Shift+Tab or `/plan`, with a banner; no plan file and no plan approval dialog | Daemon: plan approval item; TUI dialog | P0 · core workflow |
| Plan stored as a file, editable in `$EDITOR` | T-PLAN-01 | missing | Daemon: plan artifact; TUI | P1 |
| Auto mode with a classifier | Doc(permission-modes) | missing | Daemon: policy evaluator with a model check; large | P3 · gateway-hostile, risky |
| Rules allow / ask / deny, shell-aware matching, project scope | T-PERM-01 | partial — `[[permissions.rules]]` in the config file, deny > ask > allow, strong shell matcher; no project-level rules file, no runtime listing | Daemon: read-only rule listing (`/permissions`), project rule source | P1 |
| "Don't ask again" writes a rule to project local settings | T-BG-01 | partial — a session, workspace or project grant is a durable daemon rule, listed in `/permissions`; no project settings file | Daemon: project rule source | P1 |
| `/permissions` dialog with tabs and search | T-PERM-01 | partial — one grouped list with details and revoke; no tabs, search, recently blocked or "add a new rule" | TUI: tabs and search; Daemon: rule creation | P1 |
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
| Rewind conversation to a prompt | T-EDIT-01 | has — `session.rewind` mode `conversation` forks at the turn boundary (non-destructive; the source keeps its history), the fork's model context ends at the boundary (lineage resolution in the daemon), the prompt returns to the composer (`e2e_rewind.rs`) | the fork's transcript view does not show the inherited prefix yet | P1 |
| Rewind file changes | T-EDIT-01 | has — pre-image snapshots of `fs_write`/`fs_edit` (content-addressed, git-free, size cap and per-session retention), restore with conflict detection (`force` to overwrite), symlink-safe writes; shell turns flagged as not restorable like Claude Code's warning (ADR 0021, `services_rewind.rs`, `e2e_rewind.rs`) | — | P1 |
| Rewind menu actions incl. "summarize from/up to here" | T-EDIT-01 | partial — restore code and conversation / conversation / code / never mind; the two summarize actions are not offered | Daemon: ranged compaction | P2 |
| Esc Esc opens the rewind menu | UX §13.1 | has — Esc Esc on an empty composer with no active turn (within 0.8 s) opens the picker | — | P1 |
| Automatic compaction, never deletes history | UX §14.10 | has — runtime summariser, `context.compacted` event, `✻ Conversation compacted` marker with `automatic` | — | P1 |
| Manual compaction with focus text | UX §1.6 | has — `/compact [instructions]` (see the `/compact` row) | — | P1 |
| Context-left indicator and over-limit warning (`Context exceeds the 200k-token limit by 94k tokens`, `Context limit reached · /compact or /clear to continue`) | T-MEM-01, Usage §3.3, §3.4, Doc(errors) | partial — `context` status segment ("N% context left", shown from 50% used, warns at the daemon's compaction threshold or 80%; `craft-tui/src/layouts/status.rs`); no over-limit or hard-stop text naming `/compact` and `/clear` | TUI: over-limit line using `session.context`; Claude Code shows the low warning as a transient notice, not a permanent row | P1 |
| Cost basis: bundled price table, managed `modelPricing` override (multiplier, per-model input, output, cache read and write), data-residency 1.1 times, unknown model marked as unpriced | Doc(costs, settings-reference), Doc(agent-sdk modelUsage.costBasis), Doc(changelog 2.1.243, 2.1.271, 2.1.334), Usage §3.2 | missing — no price table, no pricing configuration (`craft-config` has none), no price in `ModelInfo`; `AgentRunner` is built without `.cost_estimator(...)` in `craft-daemon/src/compose/stack.rs`, so the session cost budget is never enforced and `craft_provider_estimated_cost_usd_total` never increments | Daemon and config: default list prices plus `[pricing]` overrides; estimator wired into the runner; `unpriced` state in the protocol | P1 · cost visibility; unblocks budgets and headless cost |
| Plan limit bars: 5-hour, weekly, per-model weekly; last-known bars with `r` retry when the usage endpoint is limited | Doc(costs), Doc(changelog 2.0.52, 2.1.89, 2.1.116, 2.1.208, 2.1.326), Usage §3.1 (not observed: no claude.ai account) | n.a. — claude.ai subscription windows; Craft has no equivalent account. Craft equivalent: provider rate-limit headers, see below | — | P3 |
| Limit messages and warnings (`You've hit your session limit · resets 3:45pm`, `You've used 85% of your session limit`, Opus, Sonnet, weekly, spend-limit variants) | Doc(errors), Doc(changelog 2.1.6, 2.1.312) | n.a. — account specific wording. The Craft counterpart is the provider error shown for a 429 | — | P3 |
| Provider rate-limit headers surfaced as usage warnings (`anthropic-ratelimit-*`, `x-ratelimit-*`, `retry-after`); throttle told apart from a quota limit | Doc(errors, statusline rate_limits), Usage §3.5 | missing — the provider layer only parses `retry-after` (`craft-provider/src/adapters/common.rs`); no quota header is read and no client receives a rate-limit event | Daemon: parse headers into a `provider.rate_limit` event; TUI warning at 70 percent and above (when a provider reports it) | P2 · Craft equivalent of the plan bars |
| Usage-limit wait and auto-continue (`Continuing automatically at 3:45pm · Esc to cancel`, three tries, `autoContinueAtUsageLimit`) | Doc(interactive-mode), Doc(changelog 2.1.234), Usage §3.5 | n.a. — subscription limit reset. Craft equivalent: the row below | — | P3 |
| Retry and backoff state visible to the user (provider 429 or overload: reason, countdown, cancel), kept by the daemon across client exit | Doc(errors, headless api_retry), Usage §3.5 | missing — the runtime emits `provider.retry.scheduled` (reason, attempt, backoff) and records retry reasons, but the TUI renders nothing for it and the headless stream has no `api_retry` event | TUI: transient line `Retrying in 12s (rate limited) · Esc to cancel`; CLI: `system/api_retry` stream line | P2 |
| Overview of all sessions grouped by state; peek and reply without attaching | Doc(agent-view) | partial — `craft agents` / `←←` hub (design §15): groups `Needs you` / `Running` / `Failed` / `Idle` driven by the daemon's per-principal attention, live through `feed.subscribe` (no polling; tests `a_live_hub_polls_nothing_and_stops_the_feed_when_hidden`, `replay_then_live_entries_move_rows_between_groups`); peek with approve/reject (number-then-Enter, `digits_in_the_hub_peek_only_focus_and_enter_decides`); no reply input in the peek | Daemon: answering `waiting_for_input`; TUI: reply input | P1 |
| Pins and manual order shared across clients (`Shift+↑/↓`) | Doc(agent-view) | has — `hub.preferences.*` with compare-and-set (`a_pin_is_saved_and_a_conflict_replays_it_on_the_newer_revision`, `a_preferences_entry_from_another_client_is_applied`, `shift_arrows_save_a_manual_order`); directory grouping (`Alt+g`) not implemented | TUI: directory view | P2 |
| Unseen completions and failures, identical counts in every client | Doc(agent-view) | has — `Session.attention` + `session.mark_seen` on open (`opening_a_session_marks_it_seen`, `attention_decides_the_group_instead_of_local_seen_markers`) | — | P1 |
| Terminal title `N awaiting input`, footer `← N agents` | Observed (research §7) | has — `the_terminal_title_and_the_footer_count_follow_attention` | — | P2 |
| Row activity line, cost/token column, readable titles | Doc(agent-view) | has — daemon activity line, usage column at ≥100 columns, suggested titles italic and renameable (`snapshot_hub_attention_and_usage`) | — | P2 |
| Hub scoped to a directory | Doc(agent-view) | has — `craft agents --workspace <path>` (`the_workspace_scope_matches_whole_path_components`, CLI `agents_opens_the_terminal_ui_on_the_hub`) | — | P3 |
| Worktree isolation for background sessions | Doc(agent-view) | partial — `GitWorktree` workspaces and fork into a worktree exist | Daemon + TUI options | P2 |
| Resume dialog or warning showing usage estimate for long sessions | Doc(sessions), Doc(changelog 2.1.304), Usage §3.4 | missing — Claude Code warns on resume when it would use a noticeable share of the 5-hour limit (subscribers) | TUI: estimate from last context size and cache age | P3 |
| Idle-return hint (`new task? /clear to save N tokens` after 75 minutes) and resume re-cache estimate | Doc(changelog 2.1.84, 2.1.92, 2.1.251), Usage §3.4 | missing | TUI; needs the cache-expiry metadata of the prompt-cache row | P3 |
| Idle compaction (200K tokens or more, idle about 54 minutes, before the cache expires; `/config` row) | Doc(changelog 2.1.299, 2.1.302), Usage §3.4 | missing — automatic compaction runs at the threshold only | Daemon: idle trigger in the scheduler | P3 |
| Remote Control, cloud sessions, teleport, desktop, mobile | Doc(remote-control) | n.a. — the multi-client protocol is the equivalent; no hosted relay | — | P3 |
| Session export to text | T-EDIT-01 | partial | see `/export` | P2 |
| `Prompt cache (main)` hit ratio (`18 requests · 93% of input tokens from cache`) | T-MISC-01, Doc(costs), Usage §3.1 | partial — cached input tokens and their share are in `/usage` per model; the status segment and `session.usage` have no request count or session hit ratio line | TUI: one line over `session.usage` | P2 |
| `Prompt cache (main)` misses with likely cause, expected rebuilds, warm or cold with TTL (`5m`, `1h`) | Doc(costs, statusline prompt_cache), Doc(changelog 2.1.251, 2.1.260), Usage §3.1 | missing | Daemon: provider cache metadata (TTL, write tokens) and miss classification | P3 |
| Session name and colour in the prompt rule | T-MISC-01 | missing | TUI | P3 |

### 2.8 Background work, Monitor, scheduling

| Feature | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| Model starts a background shell (`run_in_background`) | T-BG-01 | has — `shell_run` `run_in_background: true` (WP5, `background-work.md`), plus `shell_bg_start/logs/stop`; `process_output`, `process_stop` tools; evidence `crates/craft-daemon/tests/e2e_background.rs` | — | P0 |
| Footer counter of running shells/monitors; focus with Down | T-BG-01, T-MON-02 | partial — `processes` status segment, Ctrl+T overlay | TUI footer focus | P1 |
| List and detail view with live output; stop with `x` | T-MON-02 | partial — daemon done: durable paged `process.logs` (bounded on-disk ring per process), `process.stop`, `monitor.list/stop`; another session's process is `not_found` (`crates/craft-daemon/tests/e2e_background.rs`, `crates/craft-daemon/tests/background_work.rs`); TUI overlay still read-only | TUI stop key and output view | P0 |
| Completion notice becomes an agent turn | T-BG-01 | has (daemon) — durable notice outbox; a task's end and its notice settle in one transaction; one wake turn per batch when idle, exactly once across crashes (`services_background.rs`, `crates/craft-daemon/tests/e2e_background.rs`, `background_work.rs`) | TUI: render `<background-notices>` input as a system row | P1 · long-task workflow |
| Move a running foreground command to the background (Ctrl+B) | T-BG-02 | partial — daemon done: `tool.background` (fenced, idempotent, refused for non-shell tools; `crates/craft-daemon/tests/e2e_background.rs`) | TUI: Ctrl+B binding | P1 |
| Auto-background on timeout | Doc(interactive-mode) | missing | Daemon | P2 |
| Output cap and memory-pressure reaping | Doc(interactive-mode) | partial — execution limits exist | Daemon policy | P2 |
| Background process survives the turn and the client | T-BG-03 | has — daemon-owned, stronger than Claude Code (`--continue` loses monitors, T-MON-06) | — | P0 |
| **Monitor**: each output line (batched) wakes the agent | T-MON-01, T-MON-04 | has (daemon) — `monitor` tool; bursts batched (200 ms quiet), 200-line cap with truncation note, one wake turn per idle batch, busy sessions get one turn for everything (`crates/craft-daemon/tests/e2e_background.rs`) | TUI rows | P1 · push instead of poll |
| Monitor deadline with expiry notice | T-MON-03 | has — `timeout_ms` (default 5 min, cap 30 min), Claude Code's expiry wording, `monitor.ended` reason `expired` (`crates/craft-daemon/tests/e2e_background.rs`) | — | P1 |
| Monitor record is durable (owner session, process, description, deadline, state) | T-MON-06 | has — `background_tasks` (migration 0010), `monitor.*` events; a restart marks it `lost` with an event and a notice (never re-adopted, never "completed"; idempotent pass, `background_work.rs`, `e2e_background.rs`) | — | P1 |
| Monitor end states: stream ended / script failed (exit N) / stopped by user / expired | T-MON-01, T-MON-05 | has — `monitor.ended` reasons `exited`, `failed`, `stopped`, `expired`, `lost` with Claude Code's wording | — | P1 |
| Monitor stdout only; stderr not delivered | T-MON-05 | has — stdout only (documented); stderr stays readable in `process.logs` | — | P2 |
| Monitor permission follows shell rules (deny `Bash` removes Monitor) | T-MON-01, Doc(tools-reference) | has — `monitor` asks `ShellExecution` on the canonical command line, exactly like `shell_run` | — | P1 |
| Monitor events do not spam the model when told to stay silent | T-MON-02 | has — regex line `filter`, `wake: false`, per-session notice and wake rates (held batches merge; `crates/craft-daemon/tests/background_work.rs`) | — | P2 · improvement over Claude Code |
| Monitor row in task list, footer count, turn summary "still running" | T-MON-01, T-MON-02 | missing | TUI over the monitor record | P1 |
| Stop a monitor by user (`x`) or by the agent (`TaskStop`) | T-MON-02 | partial — daemon done: `monitor.stop`, `process.stop`, `process_stop` tool | TUI key | P1 |
| Monitor over WebSocket | Doc(tools-reference) | missing | Daemon | P3 |
| Plugin-declared monitors | T-PLUG-05 | missing | with plugins | P3 |
| Events fire a "prompt submitted" hook | T-MON-07 | missing | with hooks | P3 |
| Scheduled and recurring prompts (`/loop`, `CronCreate`) | T-LOOP-01 | missing — `ExecutionMode::Scheduled` is an enum value only | Daemon: scheduler with persisted jobs, expiry (30 days), cancel | P2 |
| Self-paced loop (`ScheduleWakeup`) | Doc(tools-reference) | missing | with scheduler | P3 |
| Cloud scheduled tasks | Doc(scheduled-tasks) | n.a. | — | P3 |
| `/goal`: evaluator checks a condition after every turn | T-GOAL-01 | missing | Daemon: goal condition evaluated between turns by a small model; result item | P2 |
| Subagents: foreground and background, switcher, child transcript | T-AGENT-01, B12, B13, B15 | has — daemon: model-facing `delegate` tool and `agent.delegate`, foreground and background children, result reported to the parent once, per-delegation timeout (`timed_out`), `[agent.delegation]` limits, usage roll-up (`activity.tree_*`, `session.usage { include_children }`, `SessionSummary.child_count`); children are equivalent sessions (never narrowed against the parent); evidence `crates/craft-application/tests/services_orchestration_{flow,parity,report}.rs`, `crates/craft-daemon/tests/e2e_children.rs`, `docs/architecture/orchestration.md`. TUI: Enter on a panel row shows the child's transcript with the panel kept (viewed row `●`), composer `Message @<type>…`; a message is queued for a working child (`turn.steer`, else `turn.start` on the child) or resumes a finished one (`agent.delegate { child_session_id, resume_parent }`), a stopped child refuses; detail view `<type> · <elapsed> · <tokens> · <tools> · <model>`, Progress (last 5 tool calls, `›` newest), Prompt, fed by `agent.inspect` every 2 s while open (snapshot `detail_view`; tests `a_message_to_a_*`, `tests/subagents.rs`). `f` makes a background child's session `foreground` and shows it. Forked children (`fork: true`) missing | Daemon: one `agent.message` method returning `queued`/`resumed` (G4); `await`↔`detached` switch of a running delegation (G5) | P1 · owner requirement |
| Subagent file definitions (`.claude/agents/*.md`) | T-AGENT-01 | has — daemon loader for `.claude/agents` / `.agents/agents` (project) and `~/.claude/agents` / `~/.agents/agents` (user), Claude tool-name mapping, project-over-user-over-built-in precedence with the skills trust rule, snapshot onto the child, `agent.definitions.list`; TUI `/agents` lists them; evidence `crates/craft-daemon/src/agent_definitions/`, `tests/e2e_agent_definitions.rs`, `docs/extensions/agents.md` | hub Tab popup over `agent.definitions.list` | P1 |
| Subagent outlives its turn while it waits on a shell | T-BG-04 | partial — children are durable sessions | with delegation | P2 |
| Agent teams | Doc(agent-teams) | missing | Daemon: cross-session messaging | P3 |
| Workflows (`/workflows`, `/batch`, `/deep-research`) | Doc(workflows) | missing — `craft-workflows` absent (Wave 7) | Daemon | P3 |

### 2.9 Customisation and extension mechanisms

| Feature | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| Instruction files: `CLAUDE.md` chain, rules with `paths:`, `@` imports, `AGENTS.md` fallback | T-PLAN-01, Doc(memory) | partial — workspace-root `AGENTS.md`, `CLAUDE.md`, `.craft/instructions.md` with byte caps; no parent walk, user file, imports, path rules | Daemon: discovery chain, per-path rules, listing | P1 · project context |
| Auto memory (Claude-written notes) | T-MEM-01 | missing | Daemon: memory store and tool | P2 |
| User-level `~/.craft` instructions | Doc(memory) | missing | Daemon | P1 |
| Hooks: lifecycle events with command handlers that can block or add context | T-HOOK-01, T-HOOK-02 | missing — only internal runtime collaborators | Daemon: hook runner at session, prompt, tool, permission, stop, compaction points; listing; JSON stdin/stdout; exit-2 blocking | P2 · power users, security surface |
| Hook handler types `http`, `prompt`, `agent`, `mcp_tool` | Doc(hooks) | missing | later | P3 |
| Skills: `SKILL.md`, model-loaded by description, `/name` | T-SKILL-01 | has — `craft-skills` registry and catalog; `/<skill-name> [arguments]` sends a turn with `turn.start` `skills` (queued with the activation while a turn runs), completion lists skills (tests: `src/dispatch/permissions/tests.rs`, `tests/permissions.rs` `a_skill_line_starts_a_turn_that_activates_the_skill`, `a_skill_typed_while_a_turn_runs_is_queued_with_its_activation`, `slash_completion_lists_installed_skills`) | — | P1 |
| Custom slash commands / prompt templates with `$ARGUMENTS` | T-CMD-02 | missing — only compile-time `TuiExtension` | Daemon: template registry shared by every client | P1 |
| Custom subagents (frontmatter files) | T-AGENT-01 | has (daemon) — see the subagent file definitions row | TUI listing | P1 |
| MCP servers: tools, prompts, resources, approval, scopes, OAuth | T-MCP-01…05 | missing — config schema only; `craft-mcp` in flight | Daemon: MCP client, `mcp` tool category in permissions, approval per server; TUI `/mcp` | P1 · ecosystem |
| MCP elicitation, channels, `list_changed`, tool search | Doc(mcp) | missing | with MCP | P3 |
| Output styles | T-STYLE-01 | missing | Daemon: session prompt profile | P2 |
| Status line command fed JSON | T-STATUS-01, Doc(statusline), Usage §3.7 | missing — built-in configurable segments only | TUI: run user command with session JSON, debounce 300 ms, `COLUMNS` and `LINES`, `refreshInterval` | P2 |
| Status line JSON usage fields: `cost` (session cost, API and wall time, lines), `context_window` (tokens, `used_percentage`, `current_usage`), `rate_limits`, `prompt_cache` | Doc(statusline), Usage §3.7 | missing — none of these fields exists in a session payload; most come from `session.usage` and `session.context` once the rows above land | TUI (WP7) over the daemon fields; `rate_limits` maps to provider rate-limit headers | P2 |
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
| Custom status line fields: model, context, cost, vim mode | T-STATUS-01, Usage §3.7 | partial — segments `model context tokens cost mode`; no user status command. Claude Code's built-in footer has **no** cost or token field | TUI: user status command (WP7) | P2 |
| `cost` and `tokens` status segments: session total, hidden when unpriced | Usage §3.7, §5 | partial — `Segment::Cost` and `Segment::Tokens` show the **last turn** (`craft-tui/src/layouts/status.rs`), and cost always reads `$0.0000` | TUI: session totals from `session.usage`; hide cost when unpriced | P1 · wrong data |
| IDE integration (`/ide`, selection context, diagnostics) | Doc(vs-code) | missing | Protocol is the path: IDE client | P3 |
| Chrome integration | Doc(chrome) | n.a. | — | P3 |
| LSP code intelligence | Doc(tools-reference) | missing | Daemon: LSP tool | P3 |

### 2.10 Headless, SDK, platform surfaces

| Feature | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| One-shot prompt `claude -p "…"` with text / json / stream-json output | T-HEAD-01 | has — `craft -p` (WP8): autostarts the daemon, registers the cwd workspace, creates a session, streams, exits with documented codes (0/10/11/12/130); `--output-format text\|json\|stream-json`, stdin prompt, `--input-format stream-json`, `--model`, `--max-turns`; `docs/getting-started/headless.md`; tests in `craft-cli/tests/headless.rs` (`text_output_registers_the_directory_and_prints_only_the_answer`, `json_output_is_one_result_object`, `stream_json_is_a_stable_ndjson_event_stream`, `piped_stdin_is_the_prompt_or_precedes_it`, `max_turns_interrupts_the_next_model_call`, `ctrl_c_interrupts_the_turn_through_the_protocol`) | — | P0 · scripting and CI |
| Resume or continue in headless runs | Doc(headless) | has — `craft -p -c`, `craft -p -r <id>` (with `--model` switching the session's model) (tests `continue_picks_the_latest_session_of_the_workspace`, `resume_by_id_switches_the_model_and_runs_there`) | — | P1 |
| Structured output (`--json-schema`) | Doc(headless) | missing | CLI + daemon: validated final answer | P2 |
| Tool allow-list flags (`--allowedTools`, `--disallowedTools`, `--tools`) | Doc(headless) | has — `--allowedTools` (auto-approve), `--disallowedTools` / `--tools` (session `tool_permissions`), Claude tool names mapped | — | P2 |
| `--max-budget-usd` (stops the run when the estimate passes the cap; subagent spend counts; subtype `error_max_budget_usd`) | Doc(cli-reference, agent-sdk), Doc(changelog 2.0.28, 2.1.217), Usage §3.2 | missing — session budgets (`max_cost_micros`, tokens, duration) exist in the domain and protocol but have no CLI or TUI setter and cost is never priced; `docs/getting-started/headless.md` lists the flag as not offered | CLI flag over the session budget; needs the price table | P2 |
| Headless `result` usage fields: `total_cost_usd`, `usage`, `modelUsage` per model, `duration_ms`, `duration_api_ms`, `num_turns`, `terminal_reason`; session-total cost on resume | T-HEAD-01, Doc(headless, agent-sdk typescript), Doc(changelog 1.0.22, 2.1.277, 2.1.285), Usage §3.9 | partial — `craft -p` result has `usage {input, output, cached?, reasoning?}`, `total_cost_usd` (the **turn's** cost, null when unpriced), `cost {currency, micros}`, `duration_ms` (wall), `num_turns` (model round trips), `permission_denials` (`craft-cli/src/commands/headless/schema.rs`). No `modelUsage`, no `duration_api_ms`, no cache-creation tokens, no session total | CLI over `session.usage` (per model, durations, totals) | P2 · SDK and CI parity |
| Stream events for limits and retries (`rate_limit_event`, `system/api_retry`) | Doc(agent-sdk typescript, headless), Doc(changelog 2.1.295), Usage §3.9 | missing | CLI: map `provider.retry.scheduled` and the rate-limit event | P3 |
| Stream events: init, status, hook, partial deltas, result with denials | T-HEAD-01 | has — `stream-json` lines `system/init`, `system/status`, `user`, `assistant`, `tool_use`, `tool_result`, `permission/*`, `stream_event` (`--include-partial-messages`), `result` with `permission_denials`; schema pinned by `stream_json_lines_are_stable`; no hook lines (no hooks in Craft) | — | P1 |
| Permission prompt tool for unattended runs | Doc(headless) | missing | Daemon: delegated approver client | P2 |
| Print mode waits for background work at exit | Doc(headless) | missing | CLI behaviour with monitors | P2 |
| SDK for external clients | Doc(headless) | has — `craft-client` over JSON-RPC (unix socket, WebSocket, HTTP, SSE) | — | P0 |
| Doctor (`claude doctor`) | Help | has — `craft doctor`, `craft diagnostics …` | — | P2 |
| Update / install / auth / purge subcommands | Help | n.a. / partial — `craft daemon install`, `craft config migrate` | — | P3 |
| Shell completions | Help | has — `craft completions` | — | P3 |
| Debug log, `--debug` flags | Help | partial — `--log-level` | — | P3 |
| Multiple model providers / gateway | T-MISC-01 | has — Anthropic and OpenAI-compatible adapters | — | P0 |
| Model aliases, `opusplan`, fallback model | Doc(model-config) | missing | Daemon: model routing policy | P2 |
| Effort levels and `ultrathink` keyword | Doc(model-config) | partial — per-session effort through `session.set_model` (`/model` ←/→); no `ultrathink` keyword | Daemon: per-turn effort | P1 |
| Fast mode | Doc(fast-mode) | n.a. | — | P3 |
| Advisor second model | Doc(advisor) | n.a. | — | P3 |
| Git worktree creation per session | Doc(worktrees) | has — `craft-git` worktrees, fork into worktree | TUI option | P2 |
| PR and CI integration (`/autofix-pr`, GitHub app) | Doc(github-actions) | n.a. | — | P3 |
| Remote and cloud execution of tools | Doc(claude-code-on-the-web) | partial — `craft-execution` remote executor | — | P3 |
| Telemetry opt-out, privacy | Doc(data-usage) | partial — `craft-observability` | doc | P3 |
| Usage metrics and events (`cost.usage`, `token.usage` by type input, output, cacheRead, cacheCreation; model, agent, skill and tool attributes; `api_request` event with cost and durations) | Doc(monitoring-usage), Usage §3.10 | partial — in-process registry and Prometheus text; `craft_provider_tokens_total{direction}` counts input and output only (and is incremented in both `craft-provider/src/router/attempt.rs` and `craft-runtime/src/agent/model.rs`; Inferred double count, needs a test); `craft_provider_estimated_cost_usd_total` is declared and never incremented; no OTLP export | craft-observability: cache token kinds, cost counter fed by the estimator, attributes, fix the double count | P2 |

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
| `/diff` shows nothing for untracked files | T-EDIT-01 | Show new files as additions (done: `workspace.diff` includes untracked files; the overlay badges them) |
| `/plugin` detail omits some component kinds; uninstall leaves a cache copy | T-PLUG-06, T-PLUG-07 | List every component; delete on uninstall |
| `MCP` prompt label differs from the accepted command name | T-MCP-02 | One name everywhere |
| Plan mode needs a server-side classifier for subagent calls | T-PLAN-01 | Enforce plan mode in the application, no model-based gate |
| Auto mode depends on a server-side classifier | T-MODE-01 | Do not build a classifier now |
| Rewind list includes slash commands as rows | T-EDIT-01 | List only turns that changed something or carry a prompt |
| Vim NORMAL mode shows no indicator | T-CFG-01 | Show `NORMAL` |
| Classic renderer duplicates scrollback on resize (Claude Code's reason for fullscreen) | Claim(S16, S17) | Alternate screen only |

## 4. Summary

### 4.1 Counts

Rows in §2 (a row may stand for several commands or keys; the bundled-skill and account-command rows stand for about 80 commands). The numbers below are produced by parsing the §2 tables (status is the first word of the "Craft today" cell, priority is the first `P0`-`P3` of the last cell), not copied from an earlier edition:

| Craft today | Rows | of which P0 | P1 | P2 | P3 |
|---|---|---|---|---|---|
| has | 113 | 43 | 51 | 16 | 3 |
| partial | 73 | 7 | 38 | 20 | 8 |
| missing | 106 | 0 | 21 | 47 | 38 |
| n.a. | 20 | 0 | 0 | 0 | 20 |
| **Total** | **312** | **50** | **110** | **83** | **69** |

Reconciliation notes. (1) The table printed before 2026-12-03 said 278 rows (has 93, partial 71, missing 96, n.a. 18); a parse of the matrix on `14ec5d2` gave **283** rows (has 111, partial 68, missing 86, n.a. 18; P0 50, P1 104, P2 69, P3 60), so that table had gone stale as rows were flipped and added. (2) The usage, cost, limits and context study (`docs/research/tui/claude-code-usage.md`, 2026-12-03) expanded 11 rows into 39 rows, added one new `/insights` row and rewrote 5 more in place, so it added **29** rows net: has +2 (P2 +2), partial +5 (P1 +2, P2 +2, P3 +1), missing +20 (P1 +4, P2 +10, P3 +6), n.a. +2 (P3 +2); the turn-summary row moved from has to partial (it shows `$0.0000`), and the `/usage`, `/context`, plan-limit, usage-limit, prompt-cache, status-line and headless-budget rows were split. Rows touched in place without a count change: exit hint, `/status`, `/autocompact`, `/context` indicator, price table, account commands. Any other branch that changes §2 rows must re-run the parse and add its own delta to these totals instead of editing the table by hand.

Reading: of 50 P0 rows Craft has 43, and 7 are open (all partial). Of 110 P1 rows Craft has 51 and 59 are open. The strongest areas are transcript rendering, approval prompt, queue and steer, palette, themes, animation and durable detach and reattach. The weakest are approval modes and plan mode, context and model control, **cost and usage accounting (no price table, so every cost is zero)**, Monitor-style triggers, customisation (nothing reaches the TUI from a config file) and the whole extension family.

### 4.2 The 7 open P0 rows

| Row | Needed |
|---|---|
| Resume or continue at launch | resume by name (flags by id, `-c` and the picker exist, WP8) |
| Mouse wheel (opt-in today) | on by default or auto-detected |
| ~~`@` file mention (session paths only)~~ | done: `workspace.list_files` wired in the TUI |
| ~~`/model`~~ | done: `session.set_model`, `model.list` wired in the TUI |
| ~~`/plan`, mode cycle key and indicator~~ | done: `session.set_permission_mode` wired in the TUI |
| Permission modes (no `auto`, `dontAsk`), plan mode (no plan file or approval dialog) | daemon: the missing modes and the plan approval item |
| ~~Approve for session or project~~ | done: grant scopes and feedback wired in the TUI |
| `/tasks` view, list with live output and stop | `process.logs`, stop wiring, TUI keys |
| Live tail of a running command | render `tool.execution.output` frames |
| Session picker preview and rename | TUI |

### 4.3 P0 and P1 gaps grouped into work packages

Order is by dependency and user value. "Daemon first" means the TUI row stays `unavailable` with the named reason until the capability exists (Craft's rule against cosmetic toggles).

| Package | Contents (rows) | Side | Priority |
|---|---|---|---|
| **WP1 Approval modes, plan mode, grants** | permission modes; Shift+Tab cycle and footer indicator; "approve and switch mode"; plan mode enforced in the application with a plan item and approval dialog; plan file editable externally; `AskUserQuestion`-style question dialog; grant scopes on approve (`session`, `workspace`, `project`) and refusal reason; "don't ask again" persisted as a rule; read-only rule listing (`/permissions`); protected-path defaults; workspace trust record and dialog | Daemon first, then TUI | P0 |
| **WP2 Workspace services** | `workspace.list_files` for `@`; `workspace.diff/status` for `/diff` and a review panel (include untracked files); `!` user shell command whose output enters context; instruction-file chain (parent walk, user file, path rules, imports) with `/memory` listing and `/init` | Daemon + TUI | P0 (`@`), P1 |
| **WP3 Model, context, usage** | durable model and effort switch (`/model`, `/effort`); manual `session.compact` with focus text; context accounting (model window, **per-category split**) and `/context`; `session.usage` with durations and cache-write tokens; **price table and cost estimator (today every cost is 0)**, unpriced state, cost budget, `/usage` with the child-session roll-up | Daemon + TUI | P0 (`/model`), P1 |
| **WP4 Rewind and branching** | ~~file snapshots and restore; conversation rewind; Esc Esc menu~~ (done, ADR 0021: `session.rewind`, four of the six actions); ranged compaction for "summarize from/up to"; `/branch` with fork point; `/rename`; `/export` | Daemon + TUI | P1 |
| **WP5 Background work and Monitor** | `process.logs` and stop wiring; tasks overlay with live output, stop and signal keys; footer focus; process-exit and output-line triggers that start or queue a turn; durable monitor record with deadline, expiry event, end states; batching with per-event cap; line filter; Monitor permission = shell permission; promote a running tool to the background (Ctrl+B) | Daemon + TUI | P0 (list, output, stop), P1 |
| **WP6 Transcript and composer ergonomics (TUI only)** | **done (2026-12-02):** click to expand; `/copy` with OSC 52; transcript search and prompt jumps; reverse-search scope cycling; per-workspace history with a host store; stash; external editor (Ctrl+G); vim mode; `?` shortcuts panel and state hints; mouse on by default; kill-ring cycle; `(ctrl+o to expand)` hints; detailed-view stamps; queue take-back with Up/Esc. **Open:** live tool-output tail already renders durable `tool.execution.output` (the `stream.notify` channel is daemon work, WP5); drag selection and copy on select; session picker preview and rename (`/rename` needs a `session.update` request in the client runner); resume dialogs; todo checklist (daemon item kind); `!` shell mode (daemon, WP2); `#` memory (n.a.) | TUI | P0 (tail, wheel, picker), P1 |
| **WP7 Customisation wiring** | pass `TuiConfig` from the config file to the TUI (`HOOK(tui-config)`); theme picker and theme files; keybindings file with hot reload and warnings; `/keybindings`; read-write `/config`; custom command files shared through the daemon; user status command | CLI + TUI (+ daemon for commands) | P1 |
| **WP8 Headless and launch flags** | `craft -p` with `--output-format text|json|stream-json`, `--model`, `--permission-mode`, `--resume/--continue`; open the TUI on a session; stream mapping; print mode waits for background work | CLI | P0 (`-p`, resume), P1 |
| **WP9 Agents** | model-facing delegate tool and `agent.delegate`; child result to parent; per-child usage; file-based agent definitions; agent hub screen (see `docs/tui/agent-hub-research.md`); steer honoured by the runner. Daemon side done except forked children; TUI hub remains | Daemon + TUI | P1 |
| **WP10 Ecosystem** | skills registry and `/skills` (`craft-skills`); MCP client and `/mcp` with per-server approval (`craft-mcp`); instruction and plugin trust rules defined before plugins land | Daemon + TUI | P1 (skills, MCP); hooks, output styles, plugins P2 |

### 4.4 Daemon capabilities required

| Capability | Needed by | Status on main |
|---|---|---|
| Session approval mode and plan mode enforcement | WP1 | has (daemon and TUI); no `auto`, `dontAsk` |
| Grant scopes and refusal reason on `permission.approve`; rule listing | WP1 | has (daemon and TUI); revoking needs `permission.update_policy` (not yet on the daemon) |
| Question request and answer (`AskUserQuestion`) | WP1 | missing |
| Workspace trust record | WP1 | missing |
| `workspace.list_files`, `workspace.diff/status` | WP2 | has (daemon and TUI) |
| User shell command into session context | WP2 | missing |
| Instruction-file discovery chain and listing | WP2 | partial |
| Durable model and effort switch, `model.list` | WP3 | has (daemon and TUI) |
| `session.compact` and context accounting | WP3 | `session.compact` has (daemon and TUI); `session.context` has totals, no per-category accounting (the runtime context engine has the split and does not report it) |
| `session.usage`, pricing | WP3 | `session.usage` has (daemon and TUI) for tokens, requests, per-model rows and the child roll-up; **pricing is missing**: no price table or estimator is wired, so cost is always 0; durations and cache-write tokens are not exposed |
| File snapshots and restore; conversation rewind | WP4 | has — `session.rewind`, `session.checkpoints.list`, `files.changed` (ADR 0021); `checkpoint.create` and `workspace.snapshot/restore` stay not yet |
| `process.logs`, `ProcessControl` backend for stop and signal | WP5 | has (daemon) |
| Event-triggered turns (process exit, output line) with batching | WP5 | has (daemon): notice outbox + wake turns (ADR 0024) |
| Durable monitor record with deadline | WP5 | has (daemon) |
| Promote a running tool execution to a managed process | WP5 | has (daemon, in-process workers only): `tool.background` |
| Live tool output to the hub (`stream.notify`) | WP5, WP6 | missing (in flight) |
| Todo item kind and tool | WP6 | missing |
| Prompt-template (custom command) registry | WP7 | missing |
| `agent.delegate`, delegate tool, child result reporting | WP9 | has (daemon): custom definitions, `[agent.delegation]` limits (depth 3, 20 live), usage roll-up (`activity.tree_*`, `session.usage { include_children }`, `SessionSummary.child_count`), ephemeral sequenced `agent.progress`, `timed_out`, steering authors; forked children missing (`docs/architecture/orchestration.md` §0). The TUI renders spawn blocks, reports and the agent panel |
| `agent.message`, structured data on tool results; the TUI panel reading `AgentNode.activity` `tool_call_count` / `last_tool` / `last_activity_text` | WP9 (TUI subagent display) | missing — gaps found by the TUI wiring (2026-12-02); `agent.definitions.list` and the activity fields exist on the daemon |
| Skills registry, `skill.list`; MCP client | WP10 | skills has (daemon and TUI); MCP client missing (in flight) |
| Hook runner; scheduler (`/loop`); goal evaluator; output-style profile | P2 items | missing |
| Image input | P2 | server rejects |

### 4.5 Decisions the study suggests

1. Build WP1 and WP8 first: without modes and plan mode Craft cannot match the default Claude Code workflow, and without `-p` it cannot be scripted. Both are daemon or CLI work that every client then shares.
2. WP5 is where Craft can be better than Claude Code. The daemon already owns processes; adding the monitor record and triggers gives Monitor semantics that survive client exit and daemon restart, which Claude Code's do not (T-MON-06).
3. Do not build an auto-mode classifier; the first version of "auto" can be `accept_edits` plus rules.
4. Wire `TuiConfig` from the CLI before adding customisation features; otherwise WP7 rows are unreachable.
5. Define plugin trust (no auto-approval, undeclared hosts flagged, reversible install) before any plugin loader, using the weaknesses in `claude-code-tui-features.md` §4 and the supply-chain claims (S12 to S14).
