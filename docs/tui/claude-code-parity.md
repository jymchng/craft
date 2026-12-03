# Claude Code ↔ Craft parity matrix

- Status: **complete for this study (2026-12-01); messaging rows (§2.11, WP11) added 2026-12-02.** One row per Claude Code feature found by the study; counts and work packages in §4. Memory and instruction rows were added on 2026-12-02 as §2.12 with work package **WP12** (study: `docs/research/tui/claude-code-memory.md`); they are **not** included in the §4.1 counts.
- Inventory behind the rows: `docs/research/tui/claude-code-tui-features.md`
- Trials: `docs/tui/claude-code-hands-on-journal.md` (ids `T-…`)
- Web survey: `docs/research/tui/handoff/survey-sources.md` (ids `S#`)
- Craft facts: `docs/research/tui/source-notes/craft-status-facts.md` (code read on `main`, 2026-12-01)
- Messaging study (rows `MSG-01`…`MSG-27`, work package WP11): `docs/research/tui/claude-code-messaging.md` (2026-12-02)

## 1. How to read this

**Evidence**: `T-…` = observed in a hands-on trial; `UX §n` / `Anim §n` = `docs/tui/ux-research.md` / `docs/tui/animation-research.md`; `Doc(slug)` = official page `https://code.claude.com/docs/en/<slug>` (digests in `docs/research/tui/handoff/`); `Help` = `claude --help`; `Claim(S#)` = blog or issue only, unverified; `Msg D#` / `Msg O#` = documented finding `D#` / observed finding `O#` in `docs/research/tui/claude-code-messaging.md` (captures in `docs/tui/research-captures/messaging/`); `Keys U#/D#/E#/K#` and `Keys Δn` = cell ID and difference number in `docs/research/tui/claude-code-composer-keys.md` (Up/Down, history and queue study, 2026-12-03).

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
| Exit prints the resume command | T-EXIT-01, UX §13.1 | missing — `/exit` detaches; no resume command is printed | TUI/CLI line on exit | P2 · convenience |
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
| History per workspace, Up/Down | UX §11.3, Doc(interactive-mode), Keys U1–U14, D3–D9 | has (WP6; composer-keys work 2026-12-03) — entries tagged with workspace and session; Up/Down (and Ctrl+P/Ctrl+N, the same commands: Δ7) move by **displayed row** at the composer width with a goal column and reach history only from the first or last row (Δ8, Δ9); the draft is never lost and an edit to a recalled entry stays with it (both property tested, Δ10); the rule reads `History n/m` (Δ11; numbering as the spec expects from probes H1/H2, unverified); a recalled `/command` or `@path` opens no menu until edited (Δ12); Up meets the open session's inputs first, then the workspace's other sessions, each by time (Δ21); kept across runs when the host passes a `PromptHistoryStore` (the CLI does not yet). Still open: the exact recall cursor cell (Δ13, probe M3) | CLI: a store | P0 |
| Reverse history search (Ctrl+R) with scope cycling | T-COMPOSER-01, Doc(interactive-mode), Keys K5 | has (WP6; end keys aligned 2026-12-03, Δ14) — `search prompts (<scope>): <query>`; Ctrl+S cycles this workspace / this session / all sessions; Enter accepts and submits, Tab and Esc accept for editing, Ctrl+C (and Backspace on an empty query) cancels and restores the input. vim NORMAL `/` opens the same search (Δ20). Still open: Up/Down inside the search (unknown, probe S1: they end the search and act normally); the fullscreen search dialog | TUI: decide Up/Down after probe S1 | P1 |
| Stash and restore draft (Ctrl+S) | T-COMPOSER-01 | has (WP6) — Ctrl+S in the composer stashes (with cursor and pastes), restores on an empty composer, swaps when both exist; with neither it still opens the sessions overlay | — | P2 |
| Recover a cleared draft | Doc(interactive-mode), Keys U18, K1, K3 | has (2026-12-03, Δ16) — Ctrl+C and Esc Esc clear the draft and keep it, pasted text included, for Up; the newest ten cleared drafts stay reachable for this run (Up, Down and the Ctrl+R search), also after a send, and none is written to the prompt history store. Sending a cleared draft unchanged makes it an ordinary entry. Unverified: the cursor and the order after a send (probe H5). No images (image input is a separate row) | probe H5 | P3 |
| Esc Esc with text clears the draft and saves it for Up; first Esc shows `esc again to clear` | UX §7, Doc(interactive-mode), Keys K1 | has (2026-12-03, owner direction: match Claude Code; Δ15) — the first Esc shows `esc again to clear` for 800 ms, the second clears the draft and keeps it in the history; a single Esc never discards; Esc Esc on an empty composer still opens rewind. The cleared draft is kept in memory only (see the row above, Δ16) | probe E4 to confirm | P2 |
| Paste collapse to a placeholder; expand | T-COMPOSER-01 | has (WP6) — Claude Code's `[Pasted text #N +L lines]` above 8 lines or 800 bytes, expanded on send, Alt+V expands in place | — | P1 |
| Image paste as chips | Doc(interactive-mode) | missing — the server rejects `artifact_ids` inputs ("not supported yet") | Daemon: image input; TUI | P2 |
| Invisible-character stripping on paste | Doc(interactive-mode) | has — paste is sanitised (design §4) | — | P2 |
| `/` command completion, two columns, descriptions | UX §11.5 | has | — | P0 |
| Unavailable commands shown with the reason | (Craft design) | has — better than Claude Code | — | P0 |
| "Did you mean" for unknown commands | UX §11.5 | has | — | P1 |
| Mid-prompt `/` completion | Doc(interactive-mode) | missing | TUI | P3 |
| Argument hint after Tab | T-MCP-02 | partial — synopsis shown in the list | TUI | P3 |
| `@` file mention | T-COMPOSER-01 | has — fuzzy completion from `workspace.list_files` (prefix, directories, debounce, pages); listed mentions (optional `#L10-20`) are sent as `file_reference` inputs on `turn.start`, and the daemon attaches the file's content or the directory's listing, framed as data, to the user message (tests: `src/dispatch/controls/tests.rs`, `tests/controls.rs`, snapshot `at_completion`; `craft-tui/src/state/controls.rs::listed_mentions_become_file_references`; `craft-application/tests/services_session_controls.rs::{file_references_are_expanded_onto_the_user_item, refused_file_references_write_nothing}`; `craft-daemon/tests/e2e_session_controls.rs::file_references_reach_the_model_and_context_accounting_is_reported`) | TUI: use `case_insensitive` server-side matching (daemon ready) | P0 · daily use |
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
| Queue while busy; list of queued input | UX §11.4, Doc(interactive-mode), Keys E1, E7 | has (2026-12-03) — Enter while busy queues locally; the queued inputs are listed at the end of the conversation, dimmed, oldest first under `❯`, then `⎿  Queued · ctrl+x ctrl+s to send now` (keys from the registry; three inputs shown, the rest counted: Δ18); the empty composer says `Press up to edit queued messages` (Δ3); an input enters prompt history when it is sent or taken back, never at enqueue (Δ17). a queued input keeps its collapsed pastes: the list and a take back show `[Pasted text #N +L lines]`, the full text is sent, and an input that cannot be queued or sent comes back as typed (Δ19; paste numbers are never reused, so nothing is renumbered). Differences that remain: the queue is local to this TUI (design.md §4); a recalled history entry shows the full pasted text (the history stores what was sent); no image chips (image input is missing) | a daemon-owned queue (protocol); image input (daemon) | P0 |
| Take back queued input | UX §11.4, Doc(interactive-mode), Keys U2, U6, U7, E2, E3 | has (WP6; 2026-12-03) — Up from the **first displayed row**, with or without a draft, takes **all** queued inputs back, one per line, ahead of the draft (Δ1, Δ2; Alt+Up is an alias from any row); Enter queues them again as one entry; `/unqueue` drops them; Esc interrupts, leaves the draft alone and the queue is sent next (Δ4); vim INSERT Esc is mode-only; vim NORMAL `k` on the first line is the same Up and `/` opens the history search (Δ20); a child's view never receives its parent's queue (Δ24, tested; opening another session drops the queue with a notice); Left on an empty composer with a queue stays put and says how to empty it (send now, take back, `/unqueue`), since the TUI-local queue cannot move with the session (Δ25; Claude Code backgrounds the session with its queue when it can). Unverified cells: cursor after a take-back with a draft (probe Q2), vim take-back (probe V2). Not done: `!` shell-mode rules (Δ22), which need the `!` shell mode itself (daemon, row `T-BANG-01`) | probes Q1–Q5, E1, V2; `!` shell mode (daemon); Left backgrounding with a queue needs a daemon-owned queue | P1 |
| Send now / steer the running turn | Doc(interactive-mode), Keys E5 | has (2026-12-03, Δ6) — Ctrl+X Ctrl+S (a prefix key and the `composer-prefix` scope), Ctrl+Enter where the terminal reports it, Alt+S and `/steer` send **all** queued messages to the running turn as one `turn.steer` and queue the draft behind them; with nothing queued the draft is steered; the agent runner reads the steer inbox at tool-round boundaries and the final-answer check (in-process and worker processes); agents' messages are attributed `message` items, a person's steer stays user input (WP11 `MSG-01`, `MSG-14`). Not done: send-now does not move a running shell command or subagent to the background, and does not interrupt otherwise: the message is read at the next tool-round boundary | send-now promoting a running tool to the background (`MSG-27`, daemon) | P1 |
| Queue-only submit; mid-turn injection | Doc(keybindings), Keys E6 | has (2026-12-03, Δ5) — when a tool result arrives after an input was queued and no tool call of the turn is open, the queued messages are sent into the running turn as one `turn.steer` (read at that tool-round boundary); what is still queued at turn end goes out as **one** newline-joined `turn.start` in typing order (one message is Inferred: probe E3); queued skill activations run one at a time at turn end. The trigger is observed by the TUI from the event stream, so a message can slip to the following tool round | probe E3; a daemon-owned queue would make the boundary exact | P2 |
| Interrupt (Esc) | UX §7 | has (see Take back queued input for the queue interaction) | — | P0 |
| Interrupt before any output returns the prompt to the composer; Up after an interrupt restores it and rewinds | UX §7, Doc(changelog 2.1.73), Keys E4 | partial (2026-12-03, Δ23) — Esc on a turn that has produced nothing puts its prompt back into an empty composer; the interrupted turn stays in the transcript. Up on an empty composer after this client interrupted a turn gives that turn's prompt back in one step, also when it was sent by another client or as merged queued inputs (once; then Up walks the history). Missing: removing the interrupted turn in the same step. craft's conversation rewind forks into a new session (`session.rewind`, ADR 0021), which a plain Esc or Up must not do | Daemon: an in-place conversation rewind (Δ23) | P2 |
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
| `/status` | T-MISC-01 | has — connection, session, notifications | add model, base URL, MCP count when available | P0 |
| `/model [name]` | T-MISC-01 | has — picker from `model.list` (provider, window, tags, current marked, effort ←/→), `/model [provider/]model [effort]`, `session.set_model` with structured errors, "applies from the next turn" (tests: `src/dispatch/controls/tests.rs`, `tests/controls.rs`, snapshot `model_picker`) | — | P0 · model choice is basic |
| `/effort [level]` | T-MISC-01 | partial — effort is chosen in the `/model` picker (←/→) or `/model <model> <effort>`; no separate `/effort` command or slider | TUI: `/effort` command | P1 |
| `/fast` | Doc(fast-mode) | n.a. — Anthropic pricing mode | — | P3 |
| `/permissions` | T-PERM-01 | has — overlay on `permission.list_policies`: mode and bypass availability on top, rules grouped by source (configured, workspace/project grants, session grants) with effect, target, scope, expiry and reason; `d` revokes a grant through `permission.update_policy` when the server lists it (today's daemon does not) (tests: `src/dispatch/permissions/tests.rs`, `tests/permissions.rs` `slash_permissions_groups_rules_by_source_and_revokes_grants`, `a_session_grant_is_created_listed_and_revoked`; snapshot `permissions_overlay`) | — | P1 |
| `/plan [text]` | T-PLAN-01 | has — toggles `plan` and `default` through `session.set_permission_mode`; with a text, enters plan mode and sends the text once the server confirms; banner while planning (tests: `src/dispatch/permissions/tests.rs`, `tests/permissions.rs` `slash_plan_toggles_and_sends_its_description_once_planning`, `a_refused_plan_puts_the_description_back`, `the_plan_banner_and_indicator_follow_the_event_stream`) | — | P0 · core workflow |
| `/compact [focus]` | UX §1.6 | has — `session.compact` with an idempotency key and focus text; busy (`-32005`) explained; request and `✻ Conversation compacted · before → after` lines from typed `compaction_request` / `compaction_summary` items (legacy markers still read); a skipped compaction is a durable `status_update` (`phase: "compaction_skipped"`) that survives a reopen (tests: `src/dispatch/controls/tests.rs`, `tests/controls.rs`, snapshot `compaction_lines`; `craft-runtime/tests/context_manual_compaction.rs::{nothing_to_compact_completes_with_a_durable_skip_record, a_legacy_marker_request_still_compacts}`) | — | P1 |
| `/autocompact` | Doc(commands) | missing | Daemon: compaction threshold setting | P2 |
| `/context [all]` | T-MEM-01 | partial — `/context` tab from `session.context` (window, last request share, cache, threshold, last summary) and a context-left status segment. The daemon now reports the per-category `breakdown` (system, tools, skills, memory, messages, summary, reserved, free; estimates) and `auto_compact_at_tokens`; the TUI shows neither yet (tests: `src/dispatch/controls/tests.rs`, `tests/controls.rs`, snapshot `context_indicator`; `craft-application/tests/services_session_controls.rs::context_reports_the_last_requests_breakdown_and_threshold`; `craft-runtime/src/context/engine.rs` tests `accounting_splits_the_prompt_and_sums_to_the_window`, `auto_compact_at_is_the_engines_own_threshold`) | TUI: category grid from `breakdown`; "N% left until auto-compact" from `auto_compact_at_tokens` | P1 |
| `/usage` (`/cost`, `/stats`) | T-MISC-01 | partial — `/usage` and `/cost` from `session.usage` (cost, requests, tokens, cache share, per model); no API vs wall time, lines changed or cache TTL. The daemon now says whether the cost is known (`priced`, `price_source`, `unpriced_requests`); the TUI still infers it from a zero cost. The daemon configures no price table, so live cost is unknown (tests: `src/dispatch/controls/tests.rs`, `tests/controls.rs`; `craft-application/tests/services_session_controls.rs::usage_says_whether_the_cost_is_known`) | Daemon: durations, lines changed, a price table; TUI: read `priced` | P1 · cost visibility |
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
| `/memory`, `/init` | T-MEM-01 | partial — daemon resolves the full instruction chain and serves `instructions.resolve` (WP12-T2); no TUI listing or generator yet | Daemon: instruction-file discovery and listing; TUI `/memory` | P1 |
| `/hooks` | T-HOOK-02 | missing | Daemon: hook mechanism + listing | P2 |
| `/skills`, `/reload-skills` | T-MEM-01 | has — overlay on `skill.list` (rescans on every call; `r` reloads): scope, available/untrusted/unavailable, integrity, argument hint, pre-approved tools, path; tabs Shadowed, Missing, Problems; Enter writes `/name ` into the composer; no token estimates or visibility toggle (tests: `src/dispatch/permissions/tests.rs`, `tests/permissions.rs` `slash_skills_shows_state_integrity_pre_approved_tools_and_the_other_lists`, `skills_are_listed_and_activated_for_a_turn`; snapshots `skills_overlay`, `skills_problems`) | — | P1 |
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
| User message highlight: `❯ ` mark, text on a grey band (256-colour 237), bright text, two-column continuation indent | UX §8.1 | partial — `blocks.rs::user` draws `❯` and a band (`user_band`, dark theme `#2a2d36`, as wide as the widest line); the band is darker than Claude Code's, and it is dropped on terminals detected as 16-colour (`themes/mod.rs::downgrade`, detection in `terminal/mod.rs::detect` needs `COLORTERM` or `256color` in `TERM`), leaving bold text only | TUI: match the band colour and extent from capture `97-user-message-band` (pending, owner-run script); keep a visible highlight at 16 colours | P1 · owner request 2026-12-03 |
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
| Turn summary (duration, tokens, cost) | UX §8.1 | has — cost empty without pricing | Daemon: pricing | P1 |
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
| Automatic compaction, never deletes history | UX §14.10 | has — runtime summariser, `context.compacted` event, typed `compaction_summary` item rendered as `✻ Conversation compacted` with `automatic` | — | P1 |
| Manual compaction with focus text | UX §1.6 | has — `/compact [instructions]` (see the `/compact` row) | — | P1 |
| Context usage grid and breakdown | T-MEM-01 | partial — totals and share of the window in `/context`; the daemon reports per-category accounting (`session.context` `breakdown`, see the `/context` row), the TUI shows no grid or categories yet | TUI: grid from `breakdown` | P1 |
| Usage dialog: cost, time, tokens, cache hit rate | T-MISC-01 | partial — cost, tokens, cache share per model in `/usage`; no time | Daemon: durations | P1 |
| Rate-limit and plan-limit display | Doc(costs) | n.a. — account feature; provider rate-limit retry is separate | — | P3 |
| Usage-limit wait and auto-continue | Doc(interactive-mode) | n.a. | — | P3 |
| Overview of all sessions grouped by state; peek and reply without attaching | Doc(agent-view) | partial — `craft agents` / `←←` hub (design §15): groups `Needs you` / `Running` / `Failed` / `Idle` driven by the daemon's per-principal attention, live through `feed.subscribe` (no polling; tests `a_live_hub_polls_nothing_and_stops_the_feed_when_hidden`, `replay_then_live_entries_move_rows_between_groups`); peek with approve/reject (number-then-Enter, `digits_in_the_hub_peek_only_focus_and_enter_decides`); no reply input in the peek | Daemon: answering `waiting_for_input`; TUI: reply input | P1 |
| Pins and manual order shared across clients (`Shift+↑/↓`) | Doc(agent-view) | has — `hub.preferences.*` with compare-and-set (`a_pin_is_saved_and_a_conflict_replays_it_on_the_newer_revision`, `a_preferences_entry_from_another_client_is_applied`, `shift_arrows_save_a_manual_order`); directory grouping (`Alt+g`) not implemented | TUI: directory view | P2 |
| Unseen completions and failures, identical counts in every client | Doc(agent-view) | has — `Session.attention` + `session.mark_seen` on open (`opening_a_session_marks_it_seen`, `attention_decides_the_group_instead_of_local_seen_markers`) | — | P1 |
| Terminal title `N awaiting input`, footer `← N agents` | Observed (research §7) | has — `the_terminal_title_and_the_footer_count_follow_attention` | — | P2 |
| Row activity line, cost/token column, readable titles | Doc(agent-view) | has — daemon activity line, usage column at ≥100 columns, suggested titles italic and renameable (`snapshot_hub_attention_and_usage`) | — | P2 |
| Hub scoped to a directory | Doc(agent-view) | has — `craft agents --workspace <path>` (`the_workspace_scope_matches_whole_path_components`, CLI `agents_opens_the_terminal_ui_on_the_hub`) | — | P3 |
| Worktree isolation for background sessions | Doc(agent-view) | partial — `GitWorktree` workspaces and fork into a worktree exist | Daemon + TUI options | P2 |
| Resume dialog showing usage estimate for long sessions | Doc(sessions) | missing | TUI | P3 |
| Remote Control, cloud sessions, teleport, desktop, mobile | Doc(remote-control) | n.a. — the multi-client protocol is the equivalent; no hosted relay. Messaging to those sessions is `MSG-22` | — | P3 |
| Session export to text | T-EDIT-01 | partial | see `/export` | P2 |
| Prompt cache indicator (warm/cold, TTL) | T-MISC-01 | missing | Daemon: provider cache metadata | P3 |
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
| Agent teams | Doc(agent-teams) | missing — decomposed into `MSG-09` (mailbox, task list, idle and shutdown protocol) and `MSG-10` (teammate panel); built on WP11 messaging | Daemon: WP11 `message.send` first, then team entity | P3 |
| Workflows (`/workflows`, `/batch`, `/deep-research`) | Doc(workflows) | missing — `craft-workflows` absent (Wave 7) | Daemon | P3 |

### 2.9 Customisation and extension mechanisms

| Feature | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| Instruction files: `CLAUDE.md` chain, rules with `paths:`, `@` imports, `AGENTS.md` fallback | T-PLAN-01, Doc(memory), Obs(memory O1-O5) | daemon done (WP12-T2): `craft-instructions` resolver, root-to-cwd walk, imports, rules, on-demand activation, `instructions.resolve`; TUI listing is WP12-T6 | Daemon: discovery chain, per-path rules, listing — **WP12-T2** | P1 · project context |
| Auto memory (Claude-written notes) | T-MEM-01, Doc(memory), Obs(memory O6-O10) | partial — memory entity, store (T1), service, `memory.*` protocol and events (T3); no model tool or index yet | Daemon: memory store, `memory` tool, index contributor, `memory.*` — **WP12-T1, T3, T4** (study: `docs/research/tui/claude-code-memory.md`) | P1 · raised from P2: it is the persistent half of the parity goal |
| User-level `~/.craft` instructions | Doc(memory), Obs(memory O22) | done (WP12-T2): `~/.claude/CLAUDE.md`, `$XDG_CONFIG_HOME/craft/instructions.md`, user rules and managed files, read through a confined executor | Daemon: user and managed sources in the resolver — **WP12-T2** | P1 |
| Hooks: lifecycle events with command handlers that can block or add context | T-HOOK-01, T-HOOK-02 | missing — only internal runtime collaborators | Daemon: hook runner at session, prompt, tool, permission, stop, compaction points; listing; JSON stdin/stdout; exit-2 blocking | P2 · power users, security surface |
| Hook handler types `http`, `prompt`, `agent`, `mcp_tool` | Doc(hooks) | missing | later | P3 |
| Skills: `SKILL.md`, model-loaded by description, `/name` | T-SKILL-01 | has — `craft-skills` registry and catalog; `/<skill-name> [arguments]` sends a turn with `turn.start` `skills` (queued with the activation while a turn runs), completion lists skills (tests: `src/dispatch/permissions/tests.rs`, `tests/permissions.rs` `a_skill_line_starts_a_turn_that_activates_the_skill`, `a_skill_typed_while_a_turn_runs_is_queued_with_its_activation`, `slash_completion_lists_installed_skills`) | — | P1 |
| Custom slash commands / prompt templates with `$ARGUMENTS` | T-CMD-02 | missing — only compile-time `TuiExtension` | Daemon: template registry shared by every client | P1 |
| Custom subagents (frontmatter files) | T-AGENT-01 | has (daemon) — see the subagent file definitions row | TUI listing | P1 |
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
| Custom status line fields: model, context, cost, vim mode | T-STATUS-01 | partial — segments `model context tokens cost mode`; no user status command | TUI: user status command (WP7) | P2 |
| IDE integration (`/ide`, selection context, diagnostics) | Doc(vs-code) | missing | Protocol is the path: IDE client | P3 |
| Chrome integration | Doc(chrome) | n.a. | — | P3 |
| LSP code intelligence | Doc(tools-reference) | missing | Daemon: LSP tool | P3 |

### 2.10 Headless, SDK, platform surfaces

| Feature | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| One-shot prompt `claude -p "…"` with text / json / stream-json output | T-HEAD-01 | has — `craft -p` (WP8): autostarts the daemon, registers the cwd workspace, creates a session, streams, exits with documented codes (0/10/11/12/130); `--output-format text\|json\|stream-json`, stdin prompt, `--input-format stream-json`, `--model`, `--max-turns`; `docs/getting-started/headless.md`; tests in `craft-cli/tests/headless.rs` (`text_output_registers_the_directory_and_prints_only_the_answer`, `json_output_is_one_result_object`, `stream_json_is_a_stable_ndjson_event_stream`, `piped_stdin_is_the_prompt_or_precedes_it`, `max_turns_interrupts_the_next_model_call`, `ctrl_c_interrupts_the_turn_through_the_protocol`) | — | P0 · scripting and CI |
| Resume or continue in headless runs | Doc(headless) | has — `craft -p -c`, `craft -p -r <id>` (with `--model` switching the session's model) (tests `continue_picks_the_latest_session_of_the_workspace`, `resume_by_id_switches_the_model_and_runs_there`) | — | P1 |
| Structured output (`--json-schema`), budget cap, tool allow-list flags | Doc(headless) | partial — `--allowedTools` (auto-approve), `--disallowedTools` / `--tools` (session `tool_permissions`), Claude tool names mapped; no `--json-schema`, no budget cap | CLI + daemon limits | P2 |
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

### 2.12 Memory and instructions (WP12)

Added 2026-12-02 from `docs/research/tui/claude-code-memory.md` (35 documented rows D1-D35, 22 observed rows O1-O23, captures in `docs/tui/research-captures/memory/`). `Doc(memory)` is `https://code.claude.com/docs/en/memory`; `Obs(memory On)` is a row of the study. The three memory rows in §2.9 point here. 21 rows (13 P1, 4 P2, 4 P3; 4 `partial`, 2 `n.a.`, 15 `missing`). Status of each row on `main` is in its fourth column.

| Feature | Evidence | Craft today | What Craft needs | Pri · reason |
|---|---|---|---|---|
| Walk from the working directory to the repository root, on-demand nested `CLAUDE.md` / `AGENTS.md` with a `Loaded <path>` line | Doc(memory), Obs(O5) | daemon done (WP12-T2): walk from the workspace root to the working directory, nested files and path rules activate when a file tool touches a path below them, durable in `instruction_activations` (migration 0022), `instructions.loaded` event; the `Loaded` line is WP12-T6 | Resolver, durable activation (`instruction_activations`), `instructions.loaded` event — **WP12-T2** | P1 · project context |
| `CLAUDE.local.md` and `.craft/instructions.local.md` (uncommitted) | Doc(memory), Obs(O1) | done (WP12-T2) | Resolver `local` source — **WP12-T2** | P1 |
| `@path` imports: depth four, cycle detection, code-span skipping, external-import trust | Doc(memory), Obs(O3, O4, O22) | done (WP12-T2): external imports from repository files are refused with `external_import_untrusted` (no approval dialog yet); operator files may import any path their confined reader serves | Import expander and trust check (WP1 trust record) — **WP12-T2** | P1 |
| Rules: `.claude/rules/*.md` unscoped at launch, `paths:` globs on demand | Doc(memory), Obs(O1, O5) | done (WP12-T2): `.claude/rules/` and `.craft/rules/`, user rules first | Read `.craft/rules/` and `.claude/rules/` — **WP12-T2** | P1 |
| Instruction size policy, load diagnostics, `claudeMdExcludes` | Doc(memory) | done (WP12-T2): 4 MiB skip, 40,000-character on-demand cap, 192 KiB bundle budget, diagnostics in `instructions.resolve`, `instructions.exclude` | Token budget, diagnostics, `instructions.exclude` — **WP12-T2** | P1 |
| `/memory`: instruction tree (imports, rules, local, user), memory list, auto-memory toggle, open file | Doc(commands), Obs(O12) | missing | TUI dialog over `instructions.resolve` and `memory.*` — **WP12-T6** | P1 |
| `/context` memory-files section with token counts | Obs(O12) | missing (`/context` itself is WP3) | `session.context` categories — **WP12-T5, T6** | P1 |
| `/init` generates `CLAUDE.md` / `AGENTS.md` | Doc(memory) | missing | Prompt template via the command registry — **WP12-T6** (after WP7) | P2 |
| Model-written memory: typed entries, `MEMORY.md`-style index in context, dedupe, delete, links | Doc(memory), Obs(O6-O9) | missing | `memory` tool + store + index contributor — **WP12-T1, T4** | P1 |
| Memory recall on demand and automatic relevant recall | Doc(changelog), Obs(O10, O14) | missing | `memory view/search` and deterministic FTS auto-recall — **WP12-T4** | P1 (tool), P2 (auto-recall) |
| Staleness: verify before recommending, `modified` timestamp | Obs(O6, O16) | missing | Claim checks through the executor, age buckets — **WP12-T4** | P1 |
| Memory size caps (index 200 lines / 25 KiB) and over-limit guidance | Doc(memory) | missing | Index renderer and write-time guidance — **WP12-T1, T4** | P1 |
| Agent-type memory (`memory:` frontmatter, user/project/local) | Doc(sub-agents), Obs(O7, O18, O19) | missing — depends on file-based agent definitions (WP9) | `agent` scope and `AgentProfile.memory` — **WP12-T5** | P2 |
| Subagents, forks, teammates load the same instructions | Doc(sub-agents), Obs(O18) | missing | Equivalence by construction (owner decision: no `omitClaudeMd`) — **WP12-T5** | P1 |
| Instructions and memory survive compaction and resume | Doc(context-window), Obs(O17) | partial — instructions done (WP12-T2: rebuilt per request, durable activations survive compaction and restart); memory pending | Durable activations, `PinnedFacts.memories_changed` — **WP12-T5** | P1 |
| Pre-compaction memory flush | Doc(memory-tool, compaction) | missing | Optional extra turn, default off — **WP12-T5** | P3 |
| `#` quick-add | Obs(O11), Claim(S50) | n.a. — does not exist upstream | `/remember` instead — **WP12-T6** | P3 |
| Memory viewer, hub row "wrote N memories", transcript lines | Obs(O10) | partial — daemon side done: `memory.list/get/revisions/changes` and metadata-only `memory.*` session events (T3); no TUI yet | Viewer and transcript lines over them — **WP12-T6** | P2 |
| Memory export and import (Claude Code layout) | Doc(managed-agents memory) pattern | partial — `memory.export` / `memory.import` in the daemon and SDK (T3; files travel in the request and response); no CLI command yet | `craft memory export/import` — **WP12-T6** | P2 |
| Auto-extraction sidecar (a background pass that writes memories) | Doc(changelog) only | missing | not planned; the model writes through the tool | P3 · mechanism Unverified |
| Team or shared memory stores across machines | Doc(changelog) | n.a. — daemon storage is shared by all clients of one daemon | none | P3 |

### 2.11 Agent and session messaging (WP11)

Evidence: `docs/research/tui/claude-code-messaging.md` (`Msg D#` documented, `Msg O#` observed in the isolated hub). **Owner decisions applied:** every session is equivalent (no row narrows one session's tools or permissions against another, and none adds a per-session inbound gate); nothing taken from other projects. "Daemon" means the daemon and protocol, shared by every client.

| ID | Feature | Evidence | Craft today | What Craft needs (protocol / runtime / TUI) | Pri · reason |
|---|---|---|---|---|---|
| MSG-01 | Message to a **running** subagent is queued and read at its next tool round; the sender gets "queued … at its next tool round" and the child row shows `N queued` | Msg D2, D12, D13, O1, O2 | has — a working recipient gets a `message` item in its executing turn, read at the next tool round or the final-answer check (`agent/steer.rs`; in-process and worker-process paths); `send_message` / `session.message.send` answer `queued … at its next tool round` with `queue_depth`; tests `agent_messages.rs`, `supervisor_messaging.rs` (also with `CRAFT_TEST_REMOTE_WORKERS=1`), `services_messaging.rs`. The `N queued` row suffix is `MSG-08` | Runtime: runner reads the inbox at every tool-round boundary and injects queued messages in order (closes the `run_with_inbox` gap). Protocol: `message.send` returning `outcome: queued`. Model tool `send_message` | P1 · basic delegation loop |
| MSG-02 | Message to a **finished, failed or turn-limited** subagent resumes it in the background with full history; the result says "resumed"; it shows as running again | Msg D2, D4, O3, O4 | has — a parent's message to an idle, finished or failed child starts a new `wake_parent` delegation whose input is the message (history kept, report returns to the parent); outcome `resumed` (`services_messaging.rs` `a_parent_message_resumes_an_idle_child_under_a_new_delegation`) | Protocol + runtime: implement `agent.delegate` on `message.send { kind: task }`; new turn on the same child session, delegation back to `running`, `run` counter | P1 · follow-up work on a child |
| MSG-03 | A child **stopped by a user** refuses agent messages ("cancelled; only start a new agent if the user asks"); one stopped by an agent is resumed by the next message; a human typing into the child resumes it | Msg D3, O5, O6 | partial — a session a person stopped (`interrupted`) or cancelled refuses messages (`target_stopped`, `target_cancelled`); a person's `turn.start` resumes it and messages deliver again. No agent stop tool exists, so no agent-stopped case; no TUI banner | Protocol: `stopped_by: user \| agent` on the delegation; `message.send` returns `refused: cancelled_by_user`; TUI banner in the child view | P2 · respects the user's stop |
| MSG-04 | **Child to parent** message (and parent to child) while both run; a message to an idle parent starts a new parent turn | Msg D5, D25, O8, O9, O10 | has — `send_message {to: "parent"}` from a child: queued in a working parent, a new turn wakes an idle one (`a_child_message_wakes_its_idle_parent`); parent to child likewise | Protocol: item kind `agent_message`, `message.send`, events `message.queued/delivered/refused`. Runtime: wake a parked or idle parent. Tool `send_message` with `to: parent` | P1 · progress and questions from children |
| MSG-05 | In-conversation line `› Message from @agent (ctrl+o to expand)`, kept in the transcript, full text under the sender in the detail view; a **waiting to be delivered** list for messages not yet read | Msg D29, O8, O24, O36 | partial — daemon side done: `message` items with sender, relation, `delivered_at`, transcript entry `session_message` (never the user role), unread = `delivered_at` null (`item.list kinds=[message]`). TUI collapsed `Message from` line and waiting list not built | TUI: render `agent_message` items collapsed with the first line (cross-session and teammate messages show it, subagent messages did not) and relation; `Ctrl+O` expands; waiting list from `message.list { delivery: queued }` | P1 · the user must see what agents say to each other |
| MSG-06 | **Sibling to sibling** messaging by id or name; siblings listed to a subagent at start | Msg D8, D14, O10, O11, O35 | has — siblings message each other by name or id (`relation: sibling`); `list_agents` returns the live set on every call | Protocol: `session.peers` (relations scope) and `send_message` by handle or id; model-visible roster is the live `list_agents` result | P2 · agent fan-outs that talk |
| MSG-07 | Child result returns as an **automated completion notification** (id, status, summary, result, usage), never as user input; message-shaped tags in the result are neutralised | Msg D10, O12, O13 | has — child results reach the parent in the same `session-message` envelope (`type="result"`, status, delegation), never as user input; forged envelope and harness tags in a result are neutralised (`context/envelope.rs` tests) | Runtime: typed `task_notification` envelope in the context builder, escape forged framing; test with an imitation-tag fixture | P1 · safety and correctness |
| MSG-08 | Agent panel shows `N queued` on a child row while messages wait | Msg O2 | missing — no panel; `/agents` overlay shows status only | TUI: suffix from `queue_depth` (`message.list` count or a field on `AgentNode`) | P2 · feedback |
| MSG-09 | **Agent teams**: named teammates, per-agent mailbox, shared task list with dependency and claim, idle notification to the lead, shutdown request, plan-approval messages, structured messages stay inside a team | Msg D14–D22, O32–O36 | missing | Daemon: `team_id` on sessions, `kind: protocol` messages, durable task list with compare-and-set claim and automatic completion on a teammate's finish event (Observed: teammates left both tasks `pending`), team transcript of all messages for the lead, idle subscription; built on `MSG-01`/`MSG-04`/`MSG-17` | P3 · experimental upstream |
| MSG-10 | Teammate panel: select, Enter to open and message, `x` stop, `N idle agents` collapse, hide after 30 s idle | Msg D23, O32, O36 | missing | TUI: reuse the WP9 agent panel | P3 |
| MSG-11 | **Discovery**: `ListAgents` tool and `/list-agents` (`/peers`) listing subagents, other local sessions (name, state, working directory), own name first | Msg D1, D27, O14, O20, O22 | partial — `session.peers` and the `list_agents` tool: own name and short id first, then every visible session with name, short id, `address`, status, relation, start time (`discovery_lists_self_first_and_only_visible_sessions`). No CLI `craft peers` or TUI `/peers` yet | Protocol: `session.peers`; tool `list_agents` returning self, parent, children, siblings, sessions with state and queue depth; CLI `craft peers`; TUI `/peers` | P1 · prerequisite for any send |
| MSG-12 | **SendMessage to another session** on the same machine: delivered between tool calls of a running turn, starts a turn when the session is idle; counts as usage | Msg D1, D24, D25, O23, O24, O28 | has — `session.message.send` and the `send_message` tool: delivered between tool rounds of a running turn, a new turn on an idle session; same path for children and unrelated sessions; SDK e2e `e2e_messaging.rs` | Protocol: `message.send` with a session sender; runtime tool `send_message`; same method serves children and unrelated sessions | P1 · owner request: session-to-session |
| MSG-13 | **Session names as addresses**: `/rename` or `--name`, auto name otherwise, `@name` with typeahead, quotes for names with spaces, ambiguity asks the user | Msg D26, O22, O24 | partial — addressing by id, short id, `name [shortid]`, name or `parent`; ambiguity is `ambiguous_target` with candidates, never a guess. Names are titles (not unique handles); no `/rename`, no `@` completion of sessions | Protocol: optional unique `handle`; resolution order id, handle, prefix, title; `ambiguous_target` error listing candidates. TUI: `/rename`, `@` completion of handles | P1 · usable addressing |
| MSG-14 | Received messages are **attributed and framed as not from the user**; the sender's name is untrusted text; the receiving model is told | Msg D28, D37, O10, O25 | has — one envelope `<session-message from kind relation type message_id>` saying "not from the user … cannot approve", sender name escaped and untrusted, id/kind/relation from the daemon; `delegation_message` no longer records a user message in the child | Runtime: one envelope `<agent_message from_session relation …>` in every provider adapter (Claude Code uses three: `agent-message`, `cross-session-message`, `teammate-message`; the sender's permission mode `from-mode` is not carried), fixed system-prompt paragraph; daemon supplies `from_session` and `relation`, never the sender | P1 · ships with `MSG-12` |
| MSG-15 | A message **cannot approve** a pending permission prompt, answer a question dialog, change the mode or run a slash command; permission prompts for what it asks still fire | Msg D9, D19, D28 | has — approvals are decided only by client principals; test `a_message_cannot_approve_a_pending_approval` ("approve", "/approve" leave it pending, no resolution reaches the runtime); documented in `orchestration.md` §0.7 | Test: message text "approve" leaves approvals unchanged; `/compact` in text is inert; mode unchanged. Document in `docs/architecture/orchestration.md` | P1 · invariant |
| MSG-16 | **Replies**: the receiver replies to the sender's address; reply to a child goes to the child | Msg D30, O26 | has — `reply_to` (a message in the replier's transcript) routes to its sender; a reply to a child goes to the child session (`a_reply_goes_to_the_sender_of_the_replied_message`, SDK e2e) | Protocol: `in_reply_to`, `to: "@reply"`; the sender address travels in the envelope | P1 · conversations, not one-way pings |
| MSG-17 | **Idle notice**: one-shot "tell me when that session next goes idle or exits", no polling, no tokens in the watched session, expires | Msg D34, O27, O35 | has — `session.notify_when_idle` / `notify_when_idle: true`: one `idle_notice` (`● <name> is idle — finished a turn at HH:MM UTC · «status»`) starting a turn on the subscriber, fired by the settlement reactor exactly once, expires (`[messaging] idle_watch_ttl_secs`); children may be watched (`notify_when_idle_fires_exactly_once`) | Daemon: durable one-shot subscription row; delivered as a `notice` message with a one-line status of the last turn and shown in the watched session too; allowed for children and teammates (Claude Code refuses them); same trigger machinery as WP5 | P2 · long task hand-off |
| MSG-18 | **Delivery guards**: size cap, burst refusal, duplicate suppression, per-recipient queue cap, loop limit with "continue?" notice | Msg D35 | has — `[messaging]`: body cap, per-sender rate limit, duplicate window, hop limit (`loop_detected`, reset by user input), per-recipient queue cap; equal for every session (`guards_refuse_…`, `the_loop_guard_stops_long_agent_only_exchanges`). The "continue?" notice to the user is not shown | Config `[messaging]`; `message.send` refusals with reasons; `hops` counter reset by any client input; applies equally to every session | P2 · cost and daemon protection |
| MSG-19 | **Hub peek reply**: joins the queue of a working session, starts a turn on a finished one, exactly `/stop` stops it, `!` runs a command, never answers an approval, unsent reply kept | Msg D39–D41, O18 | missing (hub screen queued; the sessions overlay has no reply) | TUI hub: peek reply = `turn.start { queue_if_busy }` (user input, not an agent message); draft kept on failure; peek shows queued messages and `child_count` (richer than Claude Code) | P1 · hub parity |
| MSG-20 | **Hub surfacing**: footer `← N agents` (waiting) and `← N done`, notifications `agent_needs_input` / `agent_completed`, row summary live and per turn, tab title; messages do not move rows | Msg D42, O17, O19, O29 | missing — `agents` status segment only; no hub | TUI hub and footer; daemon: session-state change events already drive it; add `waiting_count` read | P1 · attention routing |
| MSG-21 | Messages are **durable and replayable**: undelivered ones survive a daemon restart; a reconnecting client sees them from history | Msg §3.3 (Claude Code keeps non-team queues in process) | has — every message is an item committed with `item.created` / `message.sent` before the sender hears the outcome, replayed from the transcript after a restart, idempotent (`a_message_survives_a_restart_and_an_idempotent_retry_sends_it_once`); `message.delivered` once | Protocol: `agent_message` item with `delivery` state in the recipient log; `message.list`; replay test | P1 · architecture rule |
| MSG-22 | Messaging to **other machines, cloud and Remote Control sessions**; offline targets queue until reconnect; cloud sessions cannot reply to other machines | Msg D33 | n.a. — Craft's multi-client protocol covers reaching a session from another device; no hosted relay or cross-daemon peer | — (revisit with remote workers) | P3 |
| MSG-23 | Inbound control per session (`accept`/`hold`/`refuse`), permission-class default matrix, approval dialog for held messages, `dialogExpiry` | Msg D31, O25 | n.a. — **not adopted**: owner decision, sessions are equivalent and none is gated against another | — | P3 |
| MSG-24 | Approval before a send leaves the machine (`isolatePeerMachines`) | Msg D33 | n.a. — no cross-machine relay | — | P3 |
| MSG-25 | Hooks that observe, consume or originate messages (`session.receive`, `session.send`, `origin.kind`) | Msg D37 | missing | with the hook mechanism: message events as hook points | P3 |
| MSG-26 | **Channels**: external events (chat, CI) pushed into a session as labelled events with a sender allowlist | Msg D38 | missing | Daemon: `agent_message` `relation: external` fed by an extension; shares the WP5 trigger path | P3 |
| MSG-27 | Typing in a **child's transcript** sends it a user message (resumes it if finished); send-now moves a background-able tool to the background and delivers early | Msg D11, D12 | partial — `Tab` opens the child session; its composer sends ordinary input (`turn.start`, steer); no "resume finished child" path, no send-now | TUI + daemon: child view composer routes to `message.send`/`turn.start` by state; send-now needs WP5 "promote to process" | P1 · steering children |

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
| Queued agent messages live in the running process; only team mailboxes are files | Msg D15, §3.3 | Every message is a durable item in the recipient's log; undelivered ones survive restart and replay to reconnecting clients |
| Subagent names are conversation-scoped, need a name-reuse check and restart caveats; subagent replies to other sessions are routed to the parent | Msg D6, D7, D30 | Stable session ids plus optional handles; a reply to a child goes to the child session |
| Slower agent-to-agent loops run for thousands of messages without a user prompt | Msg D35 | Hop counter reset by client input; stop at a limit and ask the user |
| Collapsed `Message from @agent` line omits the first line in the observed build; a repeating "waiting on its own background work" notice | Msg O8, O17 | Always show the first line; one notice per transition |
| Hub peek of a parent shows nothing about its children or queued messages | Msg O18 | Show child count and queued messages in the peek |

## 4. Summary

### 4.1 Counts

Rows in §2.1 to §2.11 (a row may stand for several commands or keys; the bundled-skill and account-command rows stand for about 80 commands): the 283 rows of the 2026-12-01 study as extended by the work packages since, plus the 27 messaging rows `MSG-01`…`MSG-27` added on 2026-12-02. The memory and instruction rows of §2.12 are not counted here; the three instruction and memory rows of §2.9 are.

| Craft today | Rows | of which P0 | P1 | P2 | P3 |
|---|---|---|---|---|---|
| has | 126 | 43 | 63 | 17 | 3 |
| partial | 72 | 7 | 39 | 19 | 7 |
| missing | 91 | 0 | 18 | 37 | 36 |
| n.a. | 21 | 0 | 0 | 0 | 21 |
| **Total** | **310** | **50** | **120** | **73** | **67** |

The counts are recomputed from §2 after integration wave 2 (2026-12-03), which brought together WP8 (`craft -p` and the launch flags), WP4 (the rewind rows of ADR 0021), the WP2/WP3 TUI wiring (`@`, `/model`, `/compact`, `/diff`, busy-time commands, compaction rows), the WP1/WP10 TUI wiring (mode cycle and indicator, `/plan`, grant scopes and feedback, `/permissions`, `/skills`, `/<skill-name>`), the agent hub (ADR 0022), subagent definitions and their TUI display, background work and Monitor in the daemon (ADR 0024), the daemon side of WP11 (agent and session messaging, ADR 0023), the context protocol additions and the instruction files of WP12 T2. A row whose "Craft today" cell starts with `has`, `done` or `daemon done` counts as `has`; the one P2–P3 row is counted under P2. Reading: of 50 P0 rows Craft has 43, and 7 are open (all partial). Of 120 P1 rows Craft has 63 and 57 are open (39 partial, 18 missing). The strongest areas are transcript rendering, the approval prompt and modes, queue and steer, palette, themes, animation, durable detach and reattach, and the daemon side of background work, messaging and instruction files. The weakest are the TUI surfaces for that daemon work (background tasks, messaging, memory), customisation from configuration files, and the whole extension family.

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
| **WP2 Workspace services** | `workspace.list_files` for `@`; `workspace.diff/status` for `/diff` and a review panel (include untracked files); `!` user shell command whose output enters context; instruction-file chain, `/memory` and `/init` (moved to WP12-T2 and T6) | Daemon + TUI | P0 (`@`), P1 |
| **WP3 Model, context, usage** | durable model and effort switch (`/model`, `/effort`); manual `session.compact` with focus text; context accounting (model window, categories) and `/context`; `session.usage`, pricing for cost, cache stats and `/usage` | Daemon + TUI | P0 (`/model`), P1 |
| **WP4 Rewind and branching** | ~~file snapshots and restore; conversation rewind; Esc Esc menu~~ (done, ADR 0021: `session.rewind`, four of the six actions); ranged compaction for "summarize from/up to"; `/branch` with fork point; `/rename`; `/export` | Daemon + TUI | P1 |
| **WP5 Background work and Monitor** | `process.logs` and stop wiring; tasks overlay with live output, stop and signal keys; footer focus; process-exit and output-line triggers that start or queue a turn; durable monitor record with deadline, expiry event, end states; batching with per-event cap; line filter; Monitor permission = shell permission; promote a running tool to the background (Ctrl+B) | Daemon + TUI | P0 (list, output, stop), P1 |
| **WP6 Transcript and composer ergonomics (TUI only)** | **done (2026-12-02):** click to expand; `/copy` with OSC 52; transcript search and prompt jumps; reverse-search scope cycling; per-workspace history with a host store; stash; external editor (Ctrl+G); vim mode; `?` shortcuts panel and state hints; mouse on by default; kill-ring cycle; `(ctrl+o to expand)` hints; detailed-view stamps; queue take-back with Up/Esc. **Open:** live tool-output tail already renders durable `tool.execution.output` (the `stream.notify` channel is daemon work, WP5); drag selection and copy on select; session picker preview and rename (`/rename` needs a `session.update` request in the client runner); resume dialogs; todo checklist (daemon item kind); `!` shell mode (daemon, WP2); `#` memory (n.a.) | TUI | P0 (tail, wheel, picker), P1 |
| **WP7 Customisation wiring** | pass `TuiConfig` from the config file to the TUI (`HOOK(tui-config)`); theme picker and theme files; keybindings file with hot reload and warnings; `/keybindings`; read-write `/config`; custom command files shared through the daemon; user status command | CLI + TUI (+ daemon for commands) | P1 |
| **WP8 Headless and launch flags** | `craft -p` with `--output-format text|json|stream-json`, `--model`, `--permission-mode`, `--resume/--continue`; open the TUI on a session; stream mapping; print mode waits for background work | CLI | P0 (`-p`, resume), P1 |
| **WP9 Agents** | model-facing delegate tool and `agent.delegate`; child result to parent; per-child usage; file-based agent definitions; agent hub screen (see `docs/tui/agent-hub-research.md`); steer honoured by the runner. Daemon side done except forked children; TUI hub remains | Daemon + TUI | P1 |
| **WP11 Agent and session messaging** | **Daemon side done (2026-12-02, ADR 0023, `docs/architecture/messaging.md`):** `message` item, `session.peers` / `session.message.send` / `session.notify_when_idle`, tools `send_message` / `list_agents`, outcomes `queued` / `resumed` / refused with reasons, one `session-message` envelope with escaping (also for child results), runner delivery at the tool round with a once-only `delivered_at` mark, parent/child/sibling/peer on one path, replies, idle notices, `[messaging]` guards, durable and idempotent. **Open:** TUI (collapsed `Message from` lines, waiting list, `N queued`, child composer, `/peers`, `@` of sessions), CLI `craft peers` / `craft message`, unique session handles, `message.list` / `message.cancel`, hub peek-reply rules and footer counts, teams (rows `MSG-01`…`MSG-27`; design: `docs/research/tui/claude-code-messaging.md` §4) | TUI next; hub rows need the hub screen (`MSG-19`/`MSG-20`) | P1 (15 rows), P2, P3 |
| **WP10 Ecosystem** | skills registry and `/skills` (`craft-skills`); MCP client and `/mcp` with per-server approval (`craft-mcp`); instruction and plugin trust rules defined before plugins land | Daemon + TUI | P1 (skills, MCP); hooks, output styles, plugins P2 |
| **WP12 Memory** | instruction resolver (parent walk, user and managed files, `.local`, imports, rules, on-demand activation, diagnostics); memory core (entities, revisions, `0020_memory`); memory service, `memory.*` protocol and events; model `memory` tool, index and recall, staleness claims (`0021_memory_search`); compaction, agent scope and replay; `/memory`, viewer, CLI. Six tasks T1-T6, waves A (T1, T2) / B (T3, T4) / C (T5, T6): `docs/research/tui/claude-code-memory.md` §5 | Daemon first, then TUI and CLI | P1 (P2 for agent scope, auto-recall, flush) |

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
| `session.compact` and context accounting | WP3 | has (daemon and TUI); per-category accounting and the auto-compact point in tokens in the daemon only (2026-12-02) |
| `session.usage`, pricing | WP3 | `session.usage` has (daemon and TUI), with an explicit priced or unpriced state (daemon only); no price table is configured, so live usage is unpriced |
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
| `message` item, `session.message.send`, events `message.sent` / `message.delivered`, durable and idempotent delivery | WP11 | has (daemon, ADR 0023); `message.list` / `message.cancel` open |
| Runner delivers queued messages at tool-round boundaries, with a once-only `delivered_at` mark | WP11, WP9 | has (daemon) |
| Sender attribution, "not from the user" `session-message` envelope and tag escaping in the context builder | WP11 | has (daemon) |
| `session.peers`, model tools `list_agents` and `send_message`; delegation follow-ups (`delegation_message`) on the message path | WP11, WP9 | has (daemon); unique session handles open |
| Delivery guards (`[messaging]`) and one-shot idle subscription (`session.notify_when_idle`) | WP11 | has (daemon) |
| Instruction resolver, `instructions.resolve`, `instructions.loaded` event, durable activations | WP12-T2 | done (`context.instructions_resolved` per-turn event not built) |
| Memory aggregate, revisions, change feed, `0020_memory` | WP12-T1 | done: domain model, `craft-memory`, repository port, both stores |
| `memory.*` protocol, events, export/import, settings | WP12-T3 | done (daemon): memory service, 11 `memory.*` methods, 7 events, export and import; client surfaces are WP12-T6 |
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
6. Build WP11 after WP9's delegate tool and child results and before the hub screen is finished: the steer-inbox fix, the `agent_message` item and the attribution envelope are small, daemon-side and shared by every client, and they make child steering real (`MSG-01`, `MSG-04`, `MSG-14`). Ship the attribution and the consent test (`MSG-14`, `MSG-15`) in the same change as the first model-facing send tool, never after it; `turn.steer` must stop recording agent text as user input at that point.
7. Cross-session messaging and agent teams were observed on 2026-12-02 after the isolated hub was fixed and relaunched (`docs/research/tui/claude-code-messaging.md` §2.5, §2.6). Remaining unverified: `@name` typeahead, held-message dialog, guards, task claiming and shutdown/plan protocol (§5.1, U1 and U2); check those before finalising the wire shapes of `message.send` and the team entity.
