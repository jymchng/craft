# Craft TUI — Agent Hub research (`claude agents`) and the Craft agent hub

- Status: **complete.** Sections 1-12 come from two passes without a model-backed agent; the third
  pass (§13) used an isolated hub with a working gateway and verified the items formerly listed
  as unverified (status in §11). Continuation notes:
  `docs/research/tui/handoff/agent-hub-handoff.md`
- Date: 2026-12-01
- Scope: the Claude Code 2.1.333 "agent view" opened by `claude agents`, its relationship to the
  conversation TUI, its features, keymap and animations, and a design for the equivalent in Craft
  (§10)
- Related: `docs/tui/ux-research.md`, `docs/tui/animation-research.md`, `docs/tui/design.md`,
  `docs/tui/keybindings.md`, `docs/api/requests.md`, `docs/api/events.md`

Labels: **[Observed]** seen in this study; **[Documented]** official documentation only
(<https://code.claude.com/docs/en/agent-view>, read in full, plus the pages it links: keybindings,
terminal configuration, remote control, cross-session messaging, sub-agents, worktrees,
accessibility; `claude <command> --help`); **[Inferred]** conclusion from observations;
**[Recommendation]** proposal for Craft.

---

## 1. Environment, exact command, method

### 1.1 Commands

`claude agents --help` shows `--model`, so the hub was opened with:

```bash
ANTHROPIC_BASE_URL=http://127.0.0.1:18765 \
ANTHROPIC_AUTH_TOKEN=unused \
ANTHROPIC_SMALL_FAST_MODEL=gpt-6-luna \
CLAUDE_CODE_AUTO_COMPACT_WINDOW=1050000 \
CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 \
CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK=1 \
claude agents --model gpt-6-luna
```

Conversation sessions used for the "←" flow were started with the PRD 07 §2.1 command unchanged
(`claude --model gpt-6-luna` with the same six variables). Everything ran in panes of a dedicated
tmux 3.6 server (`tmux -L craft-ux`, harness `CLAUDE*` variables scrubbed, 120x40 unless stated),
working directory `/root/.cache/craft-ux-research/sandbox`. The server was killed at the end.

**[Observed]** Options listed by `claude agents --help`: `--add-dir`, `--agent`, `--all` (with
`--json`), `--allow-dangerously-skip-permissions`, `--cwd <path>` (show only sessions started
under a path), `--dangerously-skip-permissions`, `--effort`, `--json` (print active sessions,
interactive and background, as a JSON array and exit), `--mcp-config`, `--model`,
`--permission-mode`, `--plugin-dir`, `--restricted`, `--setting-sources`, `--settings`,
`--strict-mcp-config`. The command is described as "Manage background agents". `--help` of the
sibling commands:

| Command | `--help` text (condensed) |
|---|---|
| `claude attach <id\|name>` | Open the background session in this terminal. "←" returns to agent view, `Ctrl+Z` drops back to the shell. The session keeps running either way. Part of the name works in place of the id |
| `claude logs <id\|name>` | Print the session's recent terminal output |
| `claude stop <id>` | Stop a session; its conversation is kept; `claude attach <id>` resumes it |
| `claude respawn <id>\|--all` | Restart so it picks up the current binary |
| `claude rm <id> [--discard-unpushed …] [--force-remove-worktree …]` | Remove from the list and delete its worktree if safe; the conversation stays available to `claude --resume`; works on exited sessions, unlike `stop` |
| `claude daemon` | `run`, `status`, `logs`, `uninstall`, `stop [--any] [--keep-workers]`. "The daemon runs on demand and exits once no client is connected and no background session is running." Idle background sessions usually stop after about an hour; a session moved to the background with "←" before typing anything usually stops after about five minutes, or at once if agent view is exited |

### 1.2 Method

- Timed byte-stream recording with `tmux pipe-pane` and replay through the emulator described in
  `animation-research.md` §1.2.
- Privacy. The hub lists the user's real background sessions. The first pass used a masking script
  (a row is printed only if it contains the marker `craft-ux-probe`). The second pass used
  `--cwd <sandbox>`, which scopes the hub to sessions started under the study's own directory;
  `claude agents --json --cwd <sandbox>` returned 0 entries before the probes existed and only
  probe entries afterwards, so every visible row was the study's. An empty sibling directory gives
  a hub with zero rows without touching anything else. Pre-existing entries were never opened,
  messaged, stopped, renamed, pinned or removed.
- Own entries: shell jobs dispatched with the `!` prefix. All were stopped and removed with
  `claude stop` / `claude rm` at the end.

### 1.3 The limitation that shaped the study

**[Observed]** Background sessions are run by a per-user supervisor process (`claude daemon run`).
In this environment the supervisor for the study's configuration directory is a *transient* one
(`--origin transient`) that was started by the orchestrating session, which is itself one of its
workers; it did not have the gateway variables in its environment. Every model-backed session
handed to it stopped at once with:

> No LLM gateway: session stopped. Run `claude daemon stop --any --keep-workers` and reopen from a
> shell that sets your gateway's variables: the background service lacks the gateway. […] No model
> request was sent.

Restarting that supervisor would also have affected the orchestrating session, and an isolated
configuration directory (`CLAUDE_CONFIG_DIR`, which **[Documented]** starts a separate supervisor
with its own sessions) was not available to this pass: the project owner's consent was relayed by
the coordinator, but the permission system denied the launch and it was not retried (see §11).
**No model-backed background agent was run**, so the items in §11 remain documentation-only.
Shell jobs do not need a model and ran normally.

---

## 2. What the hub is and how it relates to the conversation TUI

| Topic | Finding |
|---|---|
| What it is | **[Observed]** A fullscreen (alternate screen, mouse reporting) list of background sessions grouped by state with a dispatch input at the bottom. Terminal title: `N awaiting input · claude agents`. **[Documented]** Each row is "a full Claude Code conversation that keeps running without a terminal attached". |
| Entry 1: direct | **[Observed]** `claude agents` opens the hub without starting a conversation; `Esc` quits to the shell. **[Documented]** The `defaultToAgentsView` setting (`/config`: "Open agents view by default") makes plain `claude` open the hub; a prompt argument still starts a conversation. `--cwd` scopes the list. |
| Entry 2: from a session | **[Observed]** In a conversation, "←" on an **empty** composer first showed the hint `Press ← again to background` for 3.0 s; a later single "←" backgrounded the session and painted the hub about 0.6 s after the key. With text in the composer "←" only moves the cursor. **[Documented]** From v2.1.196 a single "←" is enough; a confirmation is asked only within two seconds of deleting the prompt text or moving through history, and the second press must come at least a second later. A "←" inside pasted or scripted input never triggers it. It can be turned off (`leftArrowOpensAgents`). |
| After "←" | **[Observed]** The same terminal shows the hub with a banner: `Your session moved to the background · enter opens it · esc returns to it · ctrl+c twice exits and it keeps running`; the session is a row (selected; **[Documented]** its name stays bold and undimmed when the selection moves so you can tell where you came from). |
| Hand-off | **[Observed]** The interactive process hands the session to the supervisor: in `claude agents --json` the entry changed from `kind: interactive` to `kind: background` with a **new** session id. **[Documented]** The task list, `/color`, queued messages, background shell commands, backgrounded subagents and `/loop` schedules move with it; monitors and workflow subagents do not (a `Background this session?` dialog asks first); the session keeps editing where it was (no worktree move). |
| In-flight work at "←" | **[Documented]** If a tool is running, Claude Code waits for it (up to about ten seconds) and the turn continues in the background; a second "←" backgrounds at once. It keeps waiting while foreground subagents run, or a permission prompt or question is open ("Still backgrounding after the current tool — a question is waiting for your answer"). Typing into the prompt cancels the switch ("you have unsent text in the input"). Stopping the turn cancels it. A queued message that cannot move cancels it. |
| Returning | **[Observed]** `Esc` tried to return and failed with `Session can't start — No LLM gateway…` (§1.3). **[Documented]** `Enter` reopens the conversation, `Esc` undoes the switch and returns (a `Still starting — try again in a moment` notice means wait), double `Ctrl+C` exits to the shell; if the conversation cannot be reopened Claude Code exits and prints a `claude --resume` command. A hub opened by `claude agents` instead: `Esc` exits. |
| Detaching from an attached session | **[Documented]** "←" on an empty prompt, `/exit`, or double `Ctrl+C` / `Ctrl+D` return to the hub (or `claude attach` goes back to the hub); `Ctrl+Z` returns to where you started (hub or shell) and works when a dialog has the focus. `Ctrl+C` once interrupts. Detaching never stops the session. Attached sessions always render fullscreen. |
| Interactive sessions in the list | **[Observed]** A conversation that has not been backgrounded appears in `--json` (`kind: interactive`, `status: idle`) but has no row. Its footer shows `← N agents`. **[Documented]** "Interactive sessions you have open in other terminals don't appear until you background them." |
| New-session defaults | **[Observed]** Header line `New sessions: <model> · <effort> · <directory>`. Opened directly with `--model` it showed the requested model; opened via "←" it showed the user's default, not the session's. **[Documented]** `/model`, `/effort`, `/fast` typed in the dispatch input change the defaults for the next dispatches (per window, not persisted). Permission mode of a dispatched session depends on how the hub was opened (a hub opened with "←" inherits the source session's mode unless the target directory's `defaultMode` says otherwise and is not more permissive). |
| Transition | **[Observed]** No animation either way: a short `opening… · esc` status, then clear and one full paint (0.9–2.9 kB) within about 120–200 ms. |
| Draft and scroll on return | **[Observed] (§13.5, §13.8)** In the hub's attach, an unsent draft and the scrolled position both survived `Ctrl+Z` to the hub and `Enter` back (they live in the session process). **[Documented]** Unsent text in the composer *cancels* the switch from a conversation to the background, so a draft is never carried by that path; the conversation's task list moves with it; on attach "Claude posts a short recap of what happened while you were away" (a `※ recap:` line was seen under a finished turn, §13.4). |

---

## 3. Layout

**[Observed]** (captures `62-agent-hub-layout.txt`, `63-agent-hub-empty-state.txt`,
`64-agent-hub-rows-four-sizes.txt`)

- Header (120 columns): logo block, product and version, `New sessions: …` line, and a counts line
  (`2 working · 7 completed`; with sessions waiting, `3 awaiting input · …`). The counts line says
  `nothing running` when there are no sessions at all.
- Groups in state view, top to bottom: `Pinned` (only when something is pinned), `Needs input`,
  `Working`, `Completed`. **[Documented]** also `Ready for review` (an open pull request that needs
  review or has failing checks). A group header is a selectable line. **Stopped sessions are
  counted and listed under `Completed`** (the counts line said `7 completed` for seven stopped
  jobs), as documented ("`Completed` collects finished, failed, and stopped sessions together").
- Row: selection marker, state glyph, name (fixed field, cut with `…`; 27 characters of text at
  every width observed, with the activity column starting two spaces after it), current activity
  (last output line or status text, cut with `…` at the right edge), right-aligned age. A stopped
  or exited shell job shows `stopped` as its activity. **[Documented]** an optional `#N`/`!N` pull
  request label before the age, coloured by pull-request state.
- Selected row: marker and name in the highlight colour; other rows dim. The name is tinted with
  the session's `/color` **[Documented]**.
- Dispatch input between two rules, placeholder `describe a task for a new session`; one footer row
  of context-dependent key hints, the first item being the model.
- Collapse: `Enter` on a header folds the group to `Completed 7` (a count after the title) and the
  footer changes to `enter to expand · ctrl+x to remove all`. **[Observed]**
- `Alt+↓` / `Alt+↑` jump to the next or previous group header (stopping at the first and last).
  **[Observed]**
- `Ctrl+T` on a row moved it to a `Pinned` group above everything else; the selection stayed on
  the moved row. A second press unpins. **[Observed]**
- Directory view (`Ctrl+S`): groups become directories and each row's activity gains a state word
  (`Done ·`, `Failed ·`). The choice persists (`fleetViewGroupMode` in `~/.claude.json`).
- Find (`Ctrl+F`): the input becomes `⌕ n:<text>` and the list filters as you type.
- `Tab` on an empty input opens a popup above the input listing **agent definitions** (two-line
  entries: `@plugin:agent-name`, source and description, selection marker on the first). It is the
  picker for "run this session as that agent", **not** a list of running subagents; `Esc` closes
  it. **[Observed]** This corrects the first-pass note that `Tab` browses subagents of a session:
  **[Documented]** "Subagents and teammates a session spawns aren't listed as separate rows".
- Empty state **[Observed]**: header with `nothing running`; the three section headers
  `Needs input`, `Working`, `Completed`, each with a one-line description under it
  (`Sessions that have a question or need your decision land here`, `Sessions at work, even after
  you exit. New ones default to a git worktree`, `Finished sessions wait here for you to review`);
  a two-line paragraph near the bottom explaining the hub; the input and footer
  (`<model> · ? for shortcuts`). `Pinned` and `Ready for review` are absent when empty. At 60x20
  the `Working` description and the `Completed` section are dropped and the paragraph is
  reflowed; at 80x24 the header gains a fourth line because the directory moves to its own line.
- Sizes with rows **[Observed]**: at 80x24 and 60x20 the logo is gone (the counts line leads), the
  path moves to its own line (80x24) or the header becomes plain text lines (60x20), the activity
  column shrinks (60 columns: 25 characters; the age column stays), `Completed` rows are cut to
  what fits (the `… N more` row, previously seen with more rows), and the footer is cut with `…`
  (the `ctrl+x to remove` hint goes first). At 160x50 the activity column takes the extra width.
- **[Documented]** Short terminals: the header compacts to a single summary line so working and
  waiting rows stay visible; the `Completed` group fills the vertical space that is left.
- **[Documented]** Mouse: hovering highlights a row without changing the dispatch target;
  selecting by arrow keys or click changes the target directory in directory view.
  (Not exercised.)

---

## 4. Feature inventory

| Feature | Behaviour | Key / action | Evidence |
|---|---|---|---|
| Dispatch a prompt | New session row in `Working` about 100 ms after Enter, `starting…`; selection jumps to it. Prompts under four characters are rejected (`Too short`). Pasted text over 800 characters or three lines collapses to `[Pasted text #N]`; images can be pasted | Type, `Enter` | Observed (the session then stopped, §1.3); rest Documented |
| Dispatch grammar | First word naming a custom agent, or `@agent`, runs that agent as the main agent; `@repo` runs in a repository under the launch directory or a registered worktree (typing `@` lists targets); `/skill` suggestions; `#123` or a pull-request URL selects the session already working on it; `!cmd` runs a shell job; `/model /effort /fast` set defaults; `/resume` opens a picker of past sessions (including deleted rows); `/login`, `/exit` run in the hub | in the input | Documented; `!` Observed |
| Dispatch isolation | A dispatched session starts in the working directory and moves into its own git worktree under `.claude/worktrees/` before its first edit (skipped for sessions backgrounded with "←", inside an existing linked worktree, non-git directories without a creation hook, or when `worktree.bgIsolation` is `none`). Sessions commit, push their own branch (never main) and may open a draft pull request when done; deleting the row removes the worktree it created (uncommitted changes lost; refused for unpushed commits unless forced) | automatic | Documented |
| Dispatch a shell job | Input switches to shell mode (`!` prefix, footer `! for shell mode`); runs under the supervisor in the hub's directory; row shows the last output line live; output kept in memory only; row and output are cleaned up about five minutes after exit; never restarted automatically | `!` then command, `Enter` | Observed; cleanup Documented |
| Parallel jobs | Many jobs at once, one row each | — | Observed (nine at once) |
| Job failure | Glyph becomes a coloured dot; activity `exit 3 — <last line>`; row moves to `Completed` | — | Observed |
| Peek | Bordered panel above the footer: the sentence the row truncates (the exact question for a waiting session, the result for a finished one, the full status for a working one), linked pull requests, `waiting 3m` for a blocked session, and a reply input. `↑`/`↓` peek at adjacent rows; `→` attaches | `Space` (toggle) | Observed (layout); content rules Documented |
| Reply from peek | A reply to a working session joins its message queue (`/model /effort /rename /usage` run at once; other commands wait for the turn end); `/stop` alone stops it; `!`-prefixed text runs a shell command; a reply to a shell job goes to its terminal as typed input; an undeliverable reply is saved and sent as the next prompt unless it starts with `!` or `/` | type, `Enter` | **Observed (§13.1, §13.2, §13.7)**: running agent: the reply is steering and joins the turn; finished agent: starts a new turn in the same row; fork waiting for a first prompt: starts it; `/stop` ends the session process (`∙ stopped`) |
| Answer from peek | A question with choices lists numbered choices (press the number with an empty input, then `Enter`) or accepts free text; a question without choices accepts text and offers a suggested reply (`Tab` fills it); **a permission prompt or other dialog (sandbox, MCP input request, `/install-github-app`) cannot be answered by reply: attach with `→`** | — | **Observed (§13.2, §13.3)**: numbered choices work from the peek (the number fills the input, `Enter` sends); the permission prompt shows `enter to open and answer`; suggested replies not seen |
| Open / attach | Finished shell job: full-screen output ending `— done · Ctrl+Z to return —`. **[Documented]** a model session opens as a full interactive session with a recap | `Enter`, `→`; back with `Ctrl+Z` or "←" | Shell job Observed |
| Rename | Name cell becomes an inline field; the name persists across supervisor restarts | `Ctrl+R`, text, `Enter` (`Esc` cancels) | Observed |
| Pin | Row moves to `Pinned`; **[Documented]** a pinned session's process is also kept running while idle (others are stopped after about an hour unattached and resume on attach) | `Ctrl+T` | Observed |
| Reorder | Moves the selected row within its group | `Shift+↑` / `Shift+↓` | Documented (rows were indistinguishable; not verified) |
| Find / filter | Live filter on the input: `n:` name or first prompt, `s:` state or group (`s:blocked` is everything waiting on you), `a:` agent, `o:` result text, `#123` or URL; filters combine; collapsed groups expand while a filter is active | `Ctrl+F` or type a token | `n:` Observed; rest Documented |
| Switch grouping | State view ↔ directory view; dispatching with a directory group selected targets that directory | `Ctrl+S` | Observed |
| Jump | Between group headers; `Alt+1`…`Alt+9` attach to session 1–9 of the focused session's directory; `PgUp`, `PgDn`, `Home`, `End` | | Alt+↑/↓, Home/End/PgDn/PgUp Observed to move the selection; `Alt+digit` Documented |
| Stop / remove | First `Ctrl+X`: stop (text `ctrl+x again to remove`, footer `ctrl+x to confirm`); a second press within two seconds removes the row (even if the stop failed); `Esc` dismisses. On a group header: remove all in the group | `Ctrl+X`, `Ctrl+X` | Observed on finished rows; running rows Documented |
| Collapse a group | `Enter` on a header (disabled while a filter is active) | | Observed |
| Resume a stopped row | Footer `enter to resume`; after a long shutdown (over 48 h) a second `Enter` is required (`Press enter again to resume this session (it ended while the background service was off)`); `∙` marks an exited process, restarted from the saved conversation on reply or `Enter` | `Enter` | Hint Observed; rest Documented |
| Shortcut overlay | Six hints replace the footer | `?` | Observed |
| Dispatch and attach | Starts the session and opens it at once, in terminals where the `?` overlay lists `ctrl+enter to start and open` | `Ctrl+Enter` | Documented |
| Editor, newline, history | `Ctrl+G` opens the dispatch prompt in `$VISUAL`/`$EDITOR`; `Shift+Enter` or `Ctrl+J` newline; `Ctrl+Y` restores the last cleared text; `Esc` twice clears a prompt; vim mode honoured | | Documented |
| Voice | Hold-to-talk dictation works in the peek reply and the dispatch input | | Documented |
| Row summaries | One-line summary per row from a small model: while working the text updates at most every 15 s from the session's own recent output (no model call), the model writes a fresh summary at turn end and rewrites it every few minutes during a long turn; billed through the normal provider | | Documented |
| Pull-request status | `#N` / `!N` label from `gh` / `glab` output, colour = state (yellow waiting or failing checks, green passed, purple merged, grey draft or closed); `3 PRs` when several | | Documented |
| Remote surfaces | Agent view runs sessions on this machine and is local; Remote Control (`claude remote-control`, `--remote-control`) connects claude.ai/code or the mobile app to a *foreground* local session and is unavailable with a custom `ANTHROPIC_BASE_URL` gateway; cloud "projects" run on the provider's infrastructure; cross-session messaging lets one session message another (never answering approvals) | | Documented |
| Machine-readable list | `claude agents --json [--all] [--cwd]`: keys `cwd`, `id`, `kind`, `name`, `pid`, `sessionId`, `startedAt`, `state`, `status`, `waitingFor` (values `permission prompt`, `input needed`, `sandbox request`, `worker request`, `dialog open`). `~/.claude/jobs/*` is not a stable interface | CLI | Observed (keys); values Documented |
| Management CLI | `attach`, `logs`, `stop`, `respawn [--all]`, `rm`, `daemon status\|logs\|stop` | CLI | `rm`, `stop` Observed; rest `--help` and Documented |
| Settings | `disableAgentView` / `CLAUDE_CODE_DISABLE_AGENT_VIEW` turn the feature off; `defaultToAgentsView`; `leftArrowOpensAgents`; `prefersReducedMotion`; `preferredNotifChannel` | | Documented |

---

## 5. Keymap

| Key | Context | Effect | Evidence |
|---|---|---|---|
| `Enter` | Input has text | Dispatch a new session (a filter token instead filters) | Observed |
| `Enter` | Input empty, row selected | Open / attach (`resume` on a stopped row, `collapse`/`expand` on a header, `return` after "←") | Observed (finished job, header); hints |
| `Space` | Row selected | Toggle peek | Observed |
| `↑` / `↓`, `PgUp` / `PgDn`, `Home` / `End` | List | Move selection | Observed |
| `Alt+↑` / `Alt+↓` | List | Previous / next group header | Observed |
| `Esc` | Hub | Close peek, close popup, clear input or find; at the root quit, or after "←" return to the session | Observed (quit, popup); banner text |
| `?` | Empty input | Toggle shortcut overlay | Observed |
| `!` | Empty input | Shell mode | Observed |
| `Tab` | Empty input | Agent-definition picker; otherwise accept the highlighted suggestion | Observed |
| `Ctrl+F` | Hub | Find by name | Observed |
| `Ctrl+S` | Hub | Switch grouping view (persisted) | Observed |
| `Ctrl+R` | Row | Rename | Observed |
| `Ctrl+T` | Row | Pin / unpin | Observed |
| `Ctrl+X` twice | Row | Stop, then remove | Observed (remove) |
| `Ctrl+Z` | Attached view | Return to the hub | Observed (shell job) |
| `Ctrl+C` twice | Hub | Exit | Observed |
| `←` | Conversation, empty composer | Background the session and show the hub | Observed |
| `→`, `Ctrl+Enter`, `Alt+1..9`, `Shift+↑/↓`, `Ctrl+G`, `Ctrl+J`, `Shift+Enter`, `Ctrl+Y`, `Ctrl+D` twice | Hub | Attach, dispatch-and-attach, attach by number, reorder, editor, newline, restore input, exit | Documented |

**[Documented]** `Ctrl+S`, `Ctrl+T`, `Ctrl+F`, `Ctrl+R`, `Alt+↑/↓` can be rebound in the `Agents`
keybinding context (`agents:switchView`, `agents:togglePin`, `agents:find`, `agents:rename`,
`agents:previousGroup`, `agents:nextGroup`); in that context they override `Chat` and `Global`
bindings on the same key. Craft's equivalent is the `screen:agents` scope (§10.6).

---

## 6. Status vocabulary

| Where | Values | Evidence |
|---|---|---|
| Group headers | `Pinned`, `Needs input`, `Working`, `Completed` (+ `Ready for review`) | Observed (+ Documented) |
| Directory-view state words | `Done`, `Failed` | Observed |
| `--json`, background entries (`state`) | `working`, `blocked`, `done`, `failed`, `stopped` | Observed (+ Documented) |
| `--json`, live process `status` | `busy`, `waiting`, `idle` (+ `waitingFor`) | Documented |
| Documented states | Working, Needs input, Idle (dimmed), Completed (green), Failed (red), Stopped (grey) | Documented |
| Row glyphs | Animated six-glyph cycle while working; a static glyph for a working row with no recent output; `✢` during `starting…`; `✻` on needs-input rows; `∙` when the process has exited (colour: success, failure, stopped) | Observed |
| Glyph shape vs state | **[Documented]** shape says whether the process runs; colour and animation say the state; a sleeping `/loop` has its own shape | Documented |
| Counts line | `N awaiting input · N working · N completed`; `nothing running` | Observed |
| What "blocked" means | **[Documented]** the session needs something only the user can give before it can continue: a question, a permission or sandbox decision, an error only the user can clear (expired login), or its first prompt if it was started without one. A session that finished its turn and waits for the next instruction is `done`, never `blocked` | Documented |

---

## 7. Notifications and attention routing

- **[Observed]** Attention is expressed by grouping (`Needs input` first), the counts line, the
  terminal title (`N awaiting input · claude agents`), and in ordinary conversations by the footer
  hint `← N agents`. A finished or failed job moves to `Completed` in a single frame; no flash,
  bell or badge was seen in the byte stream (jobs run without a model; the documented
  notification is for model sessions).
- **[Documented]** Footer in a conversation: `← for agents` for ten seconds after start; then the
  count of background sessions waiting on the user (`← 2 agents`, `← 99+ agents`) refreshed about
  every ten seconds while the terminal is focused and immediately on focus return; a brief
  `← 2 done` when sessions finish successfully and none wait. The count changes colour briefly;
  with `prefersReducedMotion` neither the colour change nor the `done` count appears; in screen
  reader mode the hint is hidden.
- **[Documented]** While agent view is open Claude Code sends a notification through
  `preferredNotifChannel` (terminal bell, or a desktop notification in Ghostty, Kitty, iTerm2; in
  tmux needs `allow-passthrough`) when a local background session starts needing input,
  finishes, or fails; scheduled (`/loop`) sessions notify only when they need input. The
  `Notification` hook fires with `agent_needs_input` or `agent_completed`.
- **[Documented]** A cross-session message waiting for approval shows `approve message from …`
  on a `Needs input` row; MCP elicitation, sandbox network prompts and commands needing a terminal
  (`/mcp`, `/install-github-app`) also land in `Needs input`.
- **[Documented]** After a shutdown, a session that was waiting on the user stays under
  `Needs input`; others show failed (within 48 h) or stopped (older).
- Observed in the third pass (§13.5): with the default configuration no bell or desktop
  notification is emitted when an agent starts needing input or finishes while the hub is open;
  the group, counts line and terminal title carry the signal. Unread markers: none seen.

---

## 8. Animations

Measured as in `animation-research.md` (same host, same limits: writes fall on a ~100 ms grid and
single intervals carry up to ~100 ms of jitter; load average 12–15). Raw recordings are in
`/root/.cache/craft-ux-research/anim/` (outside the repository).

| Animation | Measurement | Evidence |
|---|---|---|
| Working-row glyph | The six glyphs and ping-pong order of the conversation indicator, in dim grey; loop 1.4–1.5 s (median 1402 ms, n=7), about 120 ms per step | Observed |
| **Which rows animate** | **Only rows with recent output animate.** A shell job that printed a line every second animated continuously; a job that printed every 20 s animated for roughly 1–3 s after each line and then showed a static `✻`; a job that printed once and then slept never animated beyond its first seconds. All three had `state: working` in `--json`. Selection did not matter. | Observed (shell jobs); model sessions not tested |
| Shared phase | Rows that animate at the same instant show the same glyph (five rows sampled together), and one write carries all of them | Observed |
| Write rate and cost | 3 rows: 6.4 writes/s, median 45 B per write, 350 B/s. 7 rows (5 animating): 6.5 writes/s, median 104 B per write, 745 B/s. So **writes per second stay at about one per ~120 ms tick; bytes per write grow by about 15–20 B per animating row** (cursor move + colour + glyph per row, no full-row repaint) | Observed |
| Row age | Under a minute: an update about every 2 s (median 1991 ms, reduced-motion run); from one minute on, the text becomes `1m`, `2m`, … and updates once per minute; finished rows freeze at the run duration | Observed |
| Activity text | Replaced in place when the job prints (the changed cells only); refreshed about every 2 s in the reduced-motion run although the job printed every second | Observed |
| Row order | **Rows inside `Working` are not in a stable order**: with two animating rows the order swapped several times in 50 s (rows were identified by their text), apparently by recent activity. Selection followed the row. | Observed |
| Idle: nothing at all | Hub scoped to an empty directory: **0 bytes in 15 s**. A key press (`?`) then produced one write of 956 B | Observed |
| Idle: rows present, nothing working | Seven stopped rows: **0 bytes in 20 s** (ages frozen, no ticker). With one silent working row the only writes were the age text and the first glyph steps | Observed |
| Selection movement | One write per move of about 200–410 B on top of the animation writes (about 105 B each): the two rows' marker and colour cells; first paint 0–110 ms after the key (the ~100 ms grid); `Home`/`End`/`PgUp`/`PgDn` the same (the `End` jump 409 B) | Observed |
| Reduced motion | Started with an inline `--settings '{"prefersReducedMotion":true}'` (no file edited): working rows with output show a **static solid dot** instead of the cycling glyph; no animation writes; remaining writes at a 2 s cadence (age and activity cells, 44 B each; 7 writes in 12 s). **[Documented]** that setting also removes the colour change of the footer count and the `← N done` hint | Observed |
| Row insertion, removal, regrouping, pin, collapse | One frame each (insertion 976 B); no slide or fade | Observed |
| Peek open / close | One frame (801 B) about 100 ms after the key | Observed |
| Open / return | Clear plus one full paint (883 and 2894 bytes) | Observed |
| "←" from a session | Seven writes, 3.0 kB, hub painted 0.6 s after the key; no transition effect | Observed |
| Hints | `Press ← again to background` stays 3.0 s | Observed |
| Needs-input pulse, shimmer, state-change flash | None on shell-job rows; none on model-backed rows either (static `✻` in colour 220, one write at arrival) | Observed (§13.6) |

Terminal modes used by the hub: alternate screen (`?1049h`), erase display, absolute cursor
addressing, mouse reporting (`?1000h ?1002h ?1003h ?1006h`), bracketed paste, focus reporting.
No synchronized-output sequences under tmux 3.6.

---

## 9. Persistence and independence from the terminal

| Question | Claude Code | Evidence |
|---|---|---|
| Who runs background work? | A per-user supervisor, `claude daemon run`, parent PID 1, plus `claude bg-pty-host` children that own each job's pseudo-terminal. It is started on demand and exits when no client is connected and nothing runs | Observed (process list, `--help`) |
| Where does state live? | `~/.claude/daemon.status.json`, `daemon/roster.json`, and one directory per job under `~/.claude/jobs/<id>/` (`state.json`, `tmp/`); with `CLAUDE_CONFIG_DIR` the supervisor uses that directory and is a separate instance | Observed / Documented |
| Does work survive closing the hub? | Shell jobs kept running and their rows were present in a second hub; entries remained in `--json` after every hub was closed | Observed |
| Do two terminals show the same entries? | Yes: the hub opened directly and the hub reached with "←" in another pane listed the same rows and counts | Observed |
| Is the environment of the launching terminal used? | No for the supervisor: jobs inherit the supervisor's environment, which is why the gateway was missing (§1.3). **[Documented]** `PATH` and a gateway base URL are forwarded from the dispatching shell only in narrow cases, never persisted | Observed / Documented |
| Does a turn continue after "←"? | Yes: a running turn kept running while the hub was shown and was still running on re-attach | Observed (§13.8) |
| Agents needing permission with no UI open | They wait in `Needs input` and keep their process; the dialog needs an attach | Documented |
| Idle reaping, reboot, sleep | Idle unattached finished sessions are stopped after about an hour and resume on attach (pin to prevent); sleep is survived; shutdown stops sessions (failed within 48 h, stopped after); the supervisor's own death stops sessions about a minute later unless `claude agents` is run | Documented |
| Single owner of a conversation | Only one process may have a stopped session's conversation open (`Can't open — this session is running in another terminal`) | Documented |

Contrast with Craft: §10.2.

---

## 10. Recommended Craft agent hub

Everything in this section is **[Recommendation]** unless it cites existing Craft documents.
Craft keeps its own identity: glyphs, words and colours below are Craft's (`animation-research.md`
§8.5), not the reference interface's.

### 10.1 Flow

```mermaid
stateDiagram-v2
    [*] --> Conversation: craft
    [*] --> Hub: craft agents
    Conversation --> Conversation: Left on empty composer (hint, 3 s)
    Conversation --> Hub: Left again (detach; session keeps running)
    Hub --> Conversation: Enter / Right on a row (attach, replay, parked draft and scroll)
    Hub --> Conversation: Esc when the hub was reached from a conversation
    Hub --> [*]: Esc at the root of craft agents, Ctrl+Q, double Ctrl+C
    Conversation --> [*]: Ctrl+Q, double Ctrl+C (detach, nothing stops)
```

1. **`craft`** opens straight into a conversation (today's behaviour; a new session or the
   restored one).
2. **Leaving to the hub.** On an empty composer (empty draft, no queued input being edited, no
   popup, transcript not focused) the first `Left` shows the hint `press ← again for the agent
   list` for 3 s (the window observed in the reference interface; longer than the 800 ms
   double-press window used for `Ctrl+C` because the key is a cursor key and an accidental press
   is common). A second `Left` within the window detaches. Any other key or text in the composer
   cancels the hint. `Left` with text in the composer stays a cursor movement. A paste or
   scripted input never counts (bracketed paste, burst detection: three or more key events in one
   millisecond window). The behaviour is a configuration choice (`tui.left_opens_hub`), default on.
3. **Detach means detach.** The TUI sends `session.unsubscribe` (final `event.ack`) and
   `session.detach`; the session, its runtime, its turn and its approvals are untouched
   (`requests.md`: "Never stops the session or its runtime"). There is **no hand-off step**, no
   new session id, no waiting for the current tool (the reference interface waits up to ten
   seconds for in-flight work to move, and cancels the switch when a question is open):
   in Craft the hub appears in the same frame budget as any screen change (§10.10), even in the
   middle of a turn or while an approval is pending. A pending approval simply shows in the hub
   as a `needs you` row that can be answered from there (§10.7).
4. **The hub** is a fullscreen screen (route `agents`, already reserved in `navigation::routes`;
   the second `Presentation::Primary` screen next to `conversation`, because it replaces the
   conversation rather than overlaying it). The row of the session just left is selected and
   marked `came from` (kept bold when the selection moves); a one-line banner states
   `left <title> — still running · Enter returns · Esc returns · Ctrl+Q leaves craft`.
5. **Selecting an entry attaches back.** `Enter` or `Right` on a row opens the conversation using
   the existing open path: `session.attach`, `event.snapshot`, answer, then
   `session.subscribe(after_sequence = snapshot.last_event_sequence)` (`tui.md` "Client
   integration"). Draft, cursor, scroll, expansions and collapsed pastes come from the parked
   `UiState` of that session, which the TUI already restores when a session is opened again
   (`tui.md` "Navigation"). **Limits to state plainly:** parked state lives in the TUI process;
   after a TUI restart or on another machine the transcript, cursor and any pending approvals are
   exact (daemon) but the *draft* is not (client state). A hub-to-hub round trip inside one TUI
   process therefore preserves everything; across processes the replay is exact and the draft is
   lost unless a client-side draft file is added (out of scope here).
6. **`Esc`** in the hub: close peek or popup, then clear the input or filter, then (if the hub
   was reached from a conversation) return to that conversation, otherwise quit the TUI (sessions
   keep running).
7. **`craft agents`** opens the hub as the first screen without starting or opening a
   conversation: a `TuiOptions::with_restore` route of `agents`, plus a CLI subcommand that starts
   the TUI with it. `Esc` at its root quits; `Enter` on a row opens the conversation, and `Esc`
   from that conversation returns to the hub (the stack remembers the origin, as `/back` does for
   child sessions). A hub opened this way takes `--workspace <path>` and `--project <id>` to scope
   the list (the equivalent of `--cwd`); the machine-readable list is already served by
   `craft session list --json` (`docs/api/cli-output.md`).
8. **Two clients, one state.** Because attachments are not ownership, the same session can be open
   in this hub's conversation on one machine and listed in another client's hub; both see the
   same status and decisions. Nothing in the hub requires that a client "owns" a row.

### 10.2 Where Craft is structurally ahead, and where it is not yet

| Aspect | Reference interface | Craft |
|---|---|---|
| Where sessions live | Interactive sessions are tied to the terminal until handed to a supervisor; the hand-off creates a **new session id** and can lose the in-flight turn or its monitors | Every session is a daemon resource from `session.create`; foreground vs background is `execution_mode`, a policy; no hand-off, identity never changes |
| Environment split | The supervisor has its own environment; a gateway exported in the launching shell may or may not reach it (the failure that blocked this study) | Provider configuration lives in the daemon; a client's shell cannot make a session unable to start |
| Who can see and act | One machine, one user, one terminal family; remote surfaces attach to foreground sessions only (and not with a custom gateway) | Any authorised client on any machine: `session.list` and `session.attach` are transport-independent; observers, editors and approvers are access levels |
| Approvals | Permission prompts **cannot be answered from the peek panel**; attach is required; they wait while no UI is open | Approvals are durable records (`permission.requested`); any approver client decides them with `permission.approve` / `reject`; atomic, first decision wins, expiry never approves; the hub can answer them without attaching |
| Reattach | Opening a session shows the tail of the transcript while the process starts; a recap is generated | Exact replay from a cursor (`event.replay`, `event.snapshot`, `session.subscribe(after_sequence)`); no summary needed |
| Subagents | Not listed as rows; only inspectable inside the session | Child agents are real sessions (`agent.spawn` creates a child session; `session.tree`); they can be rows or a tree under their parent, with their own approvals |
| One conversation, one process | A conversation open in two processes is refused | Many clients can be attached to one session at once (`attached_clients`), conflicts are resolved by revision, idempotency keys and atomic decisions |
| Restart | Sessions stop when the supervisor or machine stops; recovery is a restart from the transcript | Explicit recovery states (`recovering`, `runtime.restarted`), durable events, fenced runtime generations |
| **Where Craft lags** | One-line row summaries kept current without opening a session; pull-request label; dispatch with automatic worktree isolation; session-less shell jobs as rows; pin, order and grouping persisted across runs; waiting-count footer hint; terminal notifications; `--json` scoped by directory | Needs the daemon capabilities in §10.12 |

### 10.3 Grouping and status vocabulary

The status of a row is derived from three independent facts, never from one flag:

- **Execution state**: `Session.status` (`created`, `queued`, `running`, `waiting_for_approval`,
  `waiting_for_input`, `interrupted`, `recovering`, `completed`, `failed`, `archived`);
- **Attachment**: `Session.attached_clients` (informational), plus whether *this* client has the
  session open (`came from`);
- **Pending decisions**: the pending `ApprovalRequest`s of the session (`permission.list` with
  `status = pending`), and the open `waiting_for_input` question.

| Group (header text) | Rows included | Sort inside the group | Glyph (Unicode / ASCII / reduced) |
|---|---|---|---|
| `Pinned` | Rows the user pinned, whatever their state; shown with their own state glyph | manual order | the row's own glyph |
| `Needs you` | `waiting_for_approval`, `waiting_for_input`; **also** `failed` and `interrupted` sessions not yet seen by this principal (see §10.12 item 3) | oldest wait first (a longer wait is more urgent) | `▲` / `!` / `▲` (steady, warning colour) |
| `Running` | `running`, `queued`, `recovering`, and `created` sessions that were dispatched with a first turn | creation time, then id (stable) | braille spinner / `- \ \| /` / `•`; `recovering` uses the warning colour and the label `recovering`; `queued` is a dim `◇` |
| `Failed` (shown only when not empty) | `failed` sessions already seen | newest first | `✘` / `x` |
| `Idle` | `completed`, `created` without a turn, `interrupted` already seen; the session is ready for a next prompt | last activity, newest first | `○` / `o` |

`archived` sessions are not shown by default (`ArchivedFilter`), reachable with `Ctrl+S` (the
existing sessions browser) or the filter `state:archived`.

Rules:

1. **Order is stable.** Within a group rows are ordered by a key that does not change while the
   user looks at them (manual order, creation time, wait start). Rows never reorder because they
   printed output. (In the reference interface two working rows were seen swapping places several
   times within a minute, so the row under the cursor can move away.) A row moves only when its
   *group* changes, and then in one frame.
2. **Attachment is a separate column, not a state.** `attached_clients > 0` shows a small
   `● n` badge (ASCII `n open`) and, when the open client is this one, the `came from` mark.
   This keeps "running and attached" and "running and detached" distinguishable, as
   `multi-client-architecture.md` requires, without inventing a hub-only state.
3. **Counts line**: `2 need you · 3 running · 1 failed · 12 idle`, omitting zeros, `nothing
   running` when there are no live sessions. The terminal title carries the first number:
   `2 need you · craft agents`.
4. **Words are literal and lower-case** (`animation-research.md` §8.5). A row's activity text
   states what the event stream says (`waiting for approval: run cargo test`, `running cargo
   test`, `responding`, `reasoning`, `recovering runtime`, `failed: provider timeout`, `done: 3
   files changed`), never a mood.
5. **Reason chip for `Needs you`**: `approval ×2`, `question`, `failed`, `stalled`
   (`runtime.stalled`) so the user knows what answer is wanted before opening the peek.
6. **Directory view** (`Alt+G`): groups by workspace (workspace name + branch from `workspace.list`,
   cached); the state word opens the activity text as in the reference interface, because the
   group header no longer names the state.

### 10.4 Row layout and where each column comes from

```
▎ ⠙ fix flaky checkout test            ● 2   running cargo test --workspace         ↳3   $0.42   4m
  ▲ migrate billing schema            ● 0   waiting for approval: run psql …  approval ×2        9m
  ○ release notes draft               ● 0   done: 3 files changed                                  2h
```

| Column | Source (today) | Source (with the additions in §10.12) |
|---|---|---|
| Selection / came-from marker | UI state | same |
| State glyph | `Session.status`, pending approvals | `Session.attention` |
| Title | `Session.title` (editable with `session.update` + `expected_revision`) | same; daemon-suggested title (item 7) |
| Attachment badge | `Session.attached_clients`; this client's own attachment | `client.list` presence for names (`Web — active`) |
| Activity text | **derived by the client**: for the peeked row, the last items of `item.list`; for other rows only a static label from `status` | `Session.activity` kept current by the daemon (item 8): last tool or assistant sentence, no model call |
| Child count `↳n` | `session.tree` per row on demand; `session.list { parent_session_id }` | `Session.child_count` in the list result |
| Cost / tokens | `Turn.token_usage` per turn only | `Session.usage` aggregate (item 9) |
| Workspace chip (wide terminals) | `Session.workspace_id` → `workspace.list` cache | same |
| Age | `Session.created_at` for running rows; `completed_at - created_at` frozen for finished rows; `waiting` since `ApprovalRequest.created_at` for `Needs you` rows; always computed from server timestamps, so two clients agree | same |
| Mode mark | `Session.execution_mode` (`background`, `scheduled` get a small mark) | same |

Truncation: title field is `min(28, 40 % of the width)`, never wider than its longest visible
title; the activity text takes the rest and is cut with `…`; age is right-aligned and never cut;
the peek shows the full sentence (the reference interface does the same). The cost column
shows only above 100 columns.

### 10.5 Data flow: what ships on today's protocol, by polling

| Need | Calls today | Notes |
|---|---|---|
| Rows | `session.list` (`status` filter, sort `last_activity`, `roots_only`, pages) | The result is the full `Session` with `revision`, `last_event_sequence`, `attached_clients`, `last_activity_at`, `current_turn_id`: enough to decide groups and to skip unchanged rows by `revision` |
| Pending approvals | `permission.list { session_id, status: [pending] }` **per session whose status is `waiting_for_approval`** | The handler requires `session_id` (without it `-32003 validation`; verified in `craft-server`), so there is no cross-session query yet; per-row calls are bounded by the number of waiting rows |
| Peek | `item.list` (last N) or `event.snapshot` for the one peeked session; optional live `session.subscribe` while the peek is open | One subscription at a time is the TUI's current rule; the hub has no open conversation, so the peek can use that slot |
| Reply to a running session | `turn.steer` (keyed) | Injects guidance into the active turn |
| Reply to an idle / completed / failed session | `turn.start` (keyed; `queue_if_busy` when racing) | New turn in the same session |
| Reply to `waiting_for_input` | **Unspecified today** (`tui.md` "Protocol and SDK gaps": the TUI offers explicit steering only) | Needs the decision in item 10 |
| Approve / reject from the peek | `permission.approve` / `permission.reject` | Atomic; only `once` is accepted today (`scope != once` is `unsupported`); the answer reports `applied: false` when someone else decided first |
| Stop the turn | `session.interrupt` | Session and runtime stay |
| Stop the session | `session.terminate` (owner; runtime stops, history kept; `stop_processes` explicit) | Confirmed with `y` |
| Remove from the list | `session.archive` (reversible, history kept) | Hard delete (`session.delete`, `confirm: true`, owner) only from the sessions browser, never from the hub's two-key gesture |
| Rename | `session.update { title }` | Conflicts resolved by `expected_revision` |
| Dispatch | `session.create` (title, workspace, `execution_mode: background`, configuration: model, reasoning effort) then `turn.start` with an idempotency key | Two calls; the session exists (persisted) before the turn |
| Dispatch in a worktree | `workspace.create { kind: git_worktree, git_branch }`, then `session.create { workspace_id }`, then `turn.start` | Three non-atomic calls. `session.fork { new_worktree }` and `agent.spawn { new_worktree }` currently return `unsupported` |
| Children | `session.tree`, `agent.list`; `process.list { session_id }` | `process.list` requires a session |
| Pin, order, grouping, collapsed groups | **Client-local** state stored with the TUI configuration/state (restored through `NavigationSnapshot`/`TuiOptions::with_restore`) | Not shared between clients until item 4 |
| Unseen | Client-local map `session_id → last seen sequence`, compared with `Session.last_event_sequence` | Per client, lost on another machine until item 3 |
| Notifications | Diffs between two polls (status entered `Needs you`, `failed`, `completed`) | Idempotent by `(session id, status, revision)`; first poll after start never notifies |

Poll cadence: 2 s while the hub is visible and the terminal focused; 10 s unfocused; none below
the minimum size notice; immediate after any action of this client and after focus return;
exponential back-off to 30 s on errors, with a visible `daemon unreachable` segment (the
connection state already exists). One `session.list` page (100 rows) per poll, plus at most one
`permission.list` per waiting row. At 50 sessions this is about one small request per second.

### 10.6 Keymap

The hub is a screen with its own scope `screen:agents` in front of `component:list` and `global`
(`keybindings.md` scoping). The dispatch input has the focus when the hub opens, as in the
reference interface, so printable keys are text; list commands are non-printing keys, `Alt`
chords, or single keys valid only when the input is empty. Every key is rebindable and appears in
the generated help.

| Key | When | Command | Effect |
|---|---|---|---|
| `↑` / `↓`, `PgUp` / `PgDn`, `Home` / `End` | list | `ui.up` … | Move the selection |
| `Alt+↑` / `Alt+↓` | list | `agents.group_prev` / `group_next` | Jump to the previous / next group header |
| `Enter` | input empty | `agents.open` | Attach to the row (conversation); on a header, collapse or expand it; on a row with `needs you`, attach with the approval prompt focused |
| `Enter` | input has text | `agents.dispatch` | Create a session from the text (§10.8); a leading filter token filters instead |
| `Right` | input empty | `agents.open` | Same as `Enter` on a row |
| `Alt+Enter` (`Ctrl+Enter` where the kitty protocol is on) | input has text | `agents.dispatch_open` | Dispatch and attach at once |
| `Space` | input empty | `agents.peek` | Toggle the peek panel for the row |
| `↑` / `↓` | peek open | | Peek at the adjacent row without closing |
| `Esc` | any | `ui.cancel` | Ladder in §10.1 item 6 |
| `Tab` | row has children | `agents.toggle_children` | Expand or collapse the child sessions (subagents) of the row |
| `Tab` | popup open | `composer.complete` | Accept the highlighted completion |
| `a` / `s` / `r` / `c` | peek on a `needs you` approval, reply input empty | `dialog.approve`, `dialog.approve_session`, `dialog.reject`, `prompt.comment` | Same keys and the same two-step rule for high-risk requests as the approval prompt (`keybindings.md`); digits choose an option |
| `Alt+p` | row | `agents.pin` | Pin or unpin |
| `Alt+r` | row | `agents.rename` | Edit the title in place; `Enter` saves, `Esc` cancels |
| `Shift+↑` / `Shift+↓` | row | `agents.move_up` / `move_down` | Reorder inside the group (pinned or manual order) |
| `Alt+g` | hub | `agents.group_mode` | Switch state view and workspace view |
| `Ctrl+f` | hub | `agents.find` | Focus the filter; typing `state:`, `name:`, `ws:`, `agent:`, `tag:` tokens also filters |
| `Alt+x` | row | `agents.stop` | First press interrupts the turn (`session.interrupt`) and shows `Alt+x again to archive`; a second press within 2 s archives; `Esc` dismisses. On a header: archive all in the group, after a confirmation dialog |
| `Alt+Shift+x` | row, running | `agents.terminate` | Confirmation dialog, then `session.terminate` |
| `Alt+1` … `Alt+9` | list | `agents.open_nth` | Attach to the n-th visible row (the number is drawn when `Alt` is held) |
| `!` | input empty | `agents.shell_mode` | Shell-job dispatch (needs §10.12 item 6; until then the key is unavailable and the help lists it as such, as `design.md` does for `/model`) |
| `Ctrl+s` | hub | `nav.sessions` | The existing sessions browser (history, archived, search) as an overlay |
| `Alt+a` | hub | `nav.approvals` | The existing approvals overlay |
| `Ctrl+l` | hub | `app.refresh` | Poll now |
| `?` / `F1` | input empty / any | `nav.help` | Help generated from the registry |
| `Ctrl+c` | hub | `app.clear_or_quit` | Clear the input, then (double press) leave |
| `Ctrl+q` | any | `app.exit` | Leave the TUI |
| `Left` | conversation, empty composer | `conversation.leave_to_hub` | The flow in §10.1 |

Notes: `Ctrl+t` keeps its global meaning (background tasks) and `Ctrl+r` keeps history search in the
input, so the reference interface's `Ctrl+T` / `Ctrl+R` are deliberately not reused; `Alt+p`,
`Alt+r`, `Alt+g`, `Alt+x` are free in `keybindings.md`.

### 10.7 Peek, reply and approve from the hub

The peek is a bordered panel above the footer, as tall as the content (at most 40 % of the rows;
under 24 rows it replaces the list while open). Its content depends on the group:

| Row state | Panel content | Reply input does |
|---|---|---|
| `Needs you`, approval | The request exactly as the approval prompt shows it: `action_description`, risk level, requested permission categories, the payload summary (command or diff head), expiry countdown from `expires_at`, `waiting 3m`, the other clients attached (`also open in: Web, active`) | Free text is a comment sent with approve or reject; `a` / `s` / `r` / digits decide when the input is empty |
| `Needs you`, question | The question text (last assistant item) | Text answers it (item 10) |
| `Running` | Last three or four items (assistant text tail, running tool and its elapsed time) from the live subscription; `turn` age | Text goes to `turn.steer`; the panel says `steering — the agent reads it at its next step` |
| `Idle` | The result: last assistant message, files changed if available | Text starts a new turn in the same session |
| `Failed` | The error from `turn.failed` (code, message, retryable) | Text starts a new turn; `Alt+x` keeps its meaning |
| Child rows | Parent title and the delegated task | As the row's own state |

Rules for deciding from the hub:

1. **Never approve blind.** The decision keys work only when the panel shows the whole subject
   (no truncated command or path). When the payload is longer than the panel, `a` is replaced by
   `Right` (`attach to inspect`). High-risk requests keep the two-step confirmation.
2. **Offered scopes are shown, not assumed.** Until `ApprovalRequest` has a field for offered
   scopes (`tui.md` gap), `s` appears only when `request_payload_summary.offered_scopes` contains
   `session`; the result line says what was applied (`applied`, or `already decided by <client>`
   when the answer is `applied: false` or `session_conflict`).
3. **The hub reflects decisions made elsewhere** in the next poll or event: the row leaves
   `Needs you`, the peek shows `decided in Web at 10:42`.
4. **Replies are idempotent**: every send carries an idempotency key; a reply that cannot be
   delivered stays in the input (not silently saved and re-sent later, unlike the reference
   interface), with the error from the protocol (`session_conflict`, `unsupported_capability`,
   unreachable daemon).
5. A reply that starts with `/` is a hub command (`/interrupt`, `/archive`, `/model <name>` shown
   as unavailable until it exists) and is never delivered to the agent as text.

### 10.8 Dispatch input

- Placeholder `describe a task for a new session`-style text in Craft's own words:
  `start a task — @ for agent or workspace, ! for a shell job`.
- Defaults line under the header: `new: <model> · <effort> · <workspace> · <isolation>`. `/model`,
  `/effort`, `/mode`, `/isolate worktree|shared|ask` change the defaults for this hub only (not
  persisted); `/new` opens the full new-session form (existing).
- `@` completes agent profiles (`agent_profile` once a catalog exists) and workspaces
  (`workspace.list`, including `git_worktree` workspaces labelled with their branch); the label
  says which kind. An `@workspace` mention targets that workspace, otherwise the hub's.
- A prompt shorter than three characters is not dispatched (the input keeps it with a one-line
  hint). Long pastes collapse to a placeholder (existing composer behaviour).
- On `Enter`: `session.create` with `execution_mode: background` and an idempotency key, then
  `turn.start`; the row appears in `Running` as soon as `session.create` returns, labelled
  `starting`; selection jumps to it. If `turn.start` fails the row stays in `Idle` with the error
  shown and the text restored to the input.
- **Isolation.** When two or more non-idle sessions share one `workspace_id`, each of those rows
  shows a `shared` chip and the footer warns once `2 sessions edit the same workspace`. With the
  worktree capability (item 5) the default for a git workspace is `worktree`, the row shows the
  branch, and archiving a row asks whether to remove the worktree (`workspace.delete` with
  `remove_files`), refusing while commits are unpushed unless confirmed — never silently.
- The `!` shell mode and the jobs it creates are phase 3.

### 10.9 Notifications and attention routing

| Surface | Trigger | Rule |
|---|---|---|
| Counts line, terminal title (`N need you · craft agents`) | Any change of the derived groups | Updated with the row, one frame |
| Conversation footer hint | Poll or feed result | `← for agents` for 10 s after a session opens, then `← 2 need you`, `← 99+ need you` while any wait; `← 2 done` briefly after successful completions when none wait; hidden in screen-reader mode; the colour change is suppressed in reduced motion |
| Row `Flash` | A row enters `Needs you` or `Failed` while the hub is open and focused | 240 ms for needs-you, 400 ms for failure (the existing `Flash`); never during replay or the first poll |
| Terminal notification (bell or OSC desktop notification, user's channel) | A session transitions into `Needs you`, `Failed` or `Idle` after a running turn (`completed`) while this client is **not** attached to it or is unfocused | Deduplicated by `(session id, status, revision)` so two polls or a reconnect cannot repeat it; coalesced to one notification per second naming the count; scheduled sessions notify only for `Needs you`; off for sessions the user is currently typing into |
| Hook / extension event | Same triggers | `agent.needs_you`, `agent.finished`, `agent.failed` extension events (extensions are an existing Craft subsystem) |
| Other clients (web, mobile) | The same events | Not a TUI concern: `events.md` already says push notifications are driven from `permission.requested`, `turn.completed`, `turn.failed`, `agent.completed`; the hub only needs the per-principal feed (item 1) to agree with them |

Routing principle: **attention is a property of the session and the principal, not of a
terminal.** Which clients make noise is decided by what each client can see: a client attached
and focused on a session stays quiet about it; a client not attached notifies. Resolving the
approval in any client clears the attention everywhere (the next poll or feed event).

### 10.10 Animation specification for the hub

Primitives are those of `animation-research.md` §8.3 and the rules of `design.md` §10; nothing
below names a new clock.

| Element | Spec |
|---|---|
| Clock | The one TUI animation clock. The hub adds no timer of its own; it registers demand through `animation::demand` only while at least one **visible** row needs motion |
| Running-row spinner | `Spinner` (Unicode braille, 80 ms per frame in the conversation; in the hub rows use **160 ms per frame**, a five-fold cost reduction at the same perceived liveness, ASCII `- \ \| /` at 240 ms). **One phase for every row**: the glyph is `frames[floor(t / step) mod N]` computed from the shared clock, so all animating rows show the same glyph and one paint updates all of them (the reference interface does the same, §8) |
| Which rows spin | Rows in `running` with **an event or stream update seen in the last 5 s** (from `last_activity_at` on poll, or event arrival when subscribed). A running row with no recent activity shows a steady dim `◐` (ASCII `~`) with the elapsed ticker, so a long silent tool call does not cost paints. This matches what was observed (rows animate only around output) but makes it explicit and testable |
| `Needs you` | Steady `▲`; no spin (nothing executes while a person decides); `Flash` on entry (240 ms) when the hub is open and focused |
| `recovering` | Spinner in the warning colour at the same phase |
| Age tickers | `ElapsedTicker`, but **coalesced**: one deadline for the whole list at the next boundary any visible ticker needs. Under 1 minute: every 2 s aligned to the second; 1 min to 1 h: at the minute; over 1 h: every 5 minutes. Finished rows freeze (no ticker) |
| Activity text updates | Applied when the poll or event brings them, at most once per 2 s per row; in place, no motion |
| Insertion, removal, regroup, pin, collapse, peek open/close, selection move | One frame each; no slide, fade or easing |
| Hub open and close | No transition; the first paint shows cached rows (from the last poll or parked state) immediately; the counts line shows `refreshing` until the first poll returns; one full paint, within the 33 ms paint cap |
| Reduced motion (`animations = reduced`) | Spinner becomes a static `•`/`*` (the reference interface shows a static solid dot); no `Flash`; the footer hint count and `done` count do not change colour; tickers still update at the coarse cadence above |
| `off` | Plain state glyphs; output independent of the clock |
| Unfocused | After 2 s without focus: spinner step 320 ms (static if no row has fresh activity); tickers continue at their coarse cadence; no polls faster than 10 s |
| Idle | **Zero timers and zero paints** when no visible row is `running` with fresh activity and no ticker is due: a hub with only finished rows, or no rows, writes nothing (the reference interface wrote 0 bytes in 15 s and 20 s in those two cases) |
| Slow link | The existing rule: three paints in a row over a tick widen the tick to 160 ms and the hub row spinner to 320 ms |

Cost bound. With `R` rows animating in the visible window and tick `T = 160 ms`, the output is
about `(1000 / T) × (30 + 18·R)` bytes per second (the reference interface measured 15–20 bytes
per animating row per write and about 6.5 writes per second): 12 rows ≈ 1.5 kB/s, and the worst
case at 160x50 (about 38 list rows) ≈ 4.5 kB/s. To stay inside the 1.5 kB/s budget of
`animation-research.md` §8.7 the hub **animates at most 12 rows at once** (the first twelve in
display order; further running rows show the steady `◐`), and the 5 s freshness rule removes
rows that went quiet. Acceptance tests:
a paused-clock test that an empty hub and a hub of finished rows arm no timer; a test that 100
running rows with fresh activity produce one paint per tick and at most `18·visible + 30` changed
cells per paint (`TestBackend` changed-cell count); a test that all animating rows show the same
glyph in one frame; reduced-motion and `off` snapshots for every group; a test that a running row
silent for 5 s stops painting; an ordering test that rows do not move when their activity changes.

### 10.11 Narrow and short terminals

| Size | Rule |
|---|---|
| 160x50 and wider | Header (product line, defaults line, counts line), workspace chip and cost column, full activity text |
| 120x40 | As the reference layout: header three lines, rows with attachment badge and age |
| 80x24 | Header collapses to the counts line plus the defaults line; workspace and cost columns hidden; title field 28; peek replaces the list |
| 60x20 | Counts line only; title field `min(24, 40 %)`; activity cut to what is left (at least 12 characters, else hidden and the peek is the only place to read it); the age and the state glyph never hide; footer keeps `Enter` and `?` and cuts the rest with `…` |
| Under 40x10 | The existing notice replaces the screen; keys keep working |
| Vertical priority | `Needs you` and `Running` rows are always visible before anything else; `Failed` next; `Idle` takes what is left and folds into `… N more` (selecting that row opens the sessions browser filtered to idle); `Pinned` always visible |
| Empty state | Section headers each with a one-line description, a two-line explanation of the hub near the bottom (own wording), dropped in order from the bottom as height shrinks (at 20 rows only the headers `Needs you` and `Running` and the input remain) |
| Colour | Status is always text or a glyph as well as colour (`tui.md` component contract) |

### 10.12 Daemon and protocol additions needed for parity

Each is additive within protocol version 1 (`docs/api/compatibility.md`) unless noted. "Today"
states what the repository has now (checked against `craft-protocol` and the handlers in
`craft-server`).

| # | Capability | Today | Proposed addition | Needed for |
|---|---|---|---|---|
| 1 | **Daemon-wide durable feed** instead of polling | `session.subscribe` needs a `session_id`; `docs/architecture/tui.md` lists "no server-wide notification stream" as a gap | A per-principal feed with its own sequence and replay: `feed.subscribe { after_sequence, filter }`, `feed.replay`, events `feed.session_status_changed`, `feed.approval_requested/decided`, `feed.session_created/archived`, `feed.attention_changed` carrying `(session_id, revision, status)`. Durable like session events (cursor, expiry, snapshot rule), only state transitions, no deltas | Hub freshness without polling; mobile and other clients; notification dedupe |
| 2 | **Cross-session pending approvals** | `permission.list` requires `session_id` (`-32003` otherwise) | Make `session_id` optional: lists approvals of every session the principal can observe, `status` filter, stable sort by `created_at`; plus `feed.approval_requested` | Needs-you group without per-session calls; Alt+a approvals overlay |
| 3 | **Attention and unseen state per principal** | `Attachment.last_acknowledged_sequence` exists per attachment; `Session.last_event_sequence`; nothing aggregates | `Session.attention { kind: none\|approval\|input\|failed\|finished, since, pending_approvals }` computed by the daemon; `session.mark_seen { session_id, sequence }` storing a per-principal `last_seen_sequence`; `session.list` returns `unseen_events` and supports a filter `needs_attention` | Failed-or-finished-unseen routing, counts line, footer hint, identical numbers in every client |
| 4 | **Pin, order and grouping persisted** | None; `Session.tags` and `metadata` are shared and need editor access | Per-principal preferences: `preference.get` / `preference.set` (keys such as `hub.pins`, `hub.order`, `hub.group_mode`), or `session.annotate { pinned, sort_key }` stored per principal; sync through the feed | Pinned group and manual order identical on every client |
| 5 | **Dispatch with worktree isolation in one call** | `workspace.create { kind: git_worktree }` exists (provisioned through the external port); `session.fork { new_worktree }` and `agent.spawn { new_worktree }` return `unsupported` | `session.create { isolation: { kind: git_worktree, branch?, base? } }` that provisions the worktree and the session atomically (compensating cleanup on failure), reports the branch, and defines archive behaviour (`remove_worktree: ask\|never\|if_clean`) | `/isolate worktree`, parallel sessions on one repository, collision-free dispatch |
| 6 | **Managed processes as hub rows** | `process.start`, `process.list`, `process.logs` all need `session_id` | `process.start` in a workspace scope without a session (`workspace_id`), `process.list` across sessions and workspaces, an event `process.*` on the feed, `process.input` for replies to a job's terminal | `!` jobs, the Tasks overlay across sessions |
| 7 | **Session titles** | `session.update { title }` works; the title starts as the creator gives it | Optional daemon-side title suggestion after the first turn (`[sessions] auto_title = off\|model`), recorded as an ordinary `session.updated` event | Readable rows from a dispatch line |
| 8 | **Daemon-kept activity line** | None; clients derive it from items | `Session.activity { kind, text, at }` updated on `turn.started`, tool start/finish, `turn.completed` and `permission.requested` with no model call; optionally a model-written one-line result at turn end (`auto_summary`), billed to the session | Activity column for all rows without opening them; peek header |
| 9 | **Cost and tokens per session** | `Turn.token_usage` per turn; `SessionConfig.max_cost_micros` as a cap | `Session.usage { input_tokens, output_tokens, cached_tokens, cost_micros, turns }` aggregate, updated with `turn.completed` | Cost column, budget warnings |
| 10 | **Replying to `waiting_for_input`** | Unspecified (TUI gap); `input.request` only on bidirectional transports | Define that a `turn.steer` to a session in `waiting_for_input` answers the open question (event `input.answered`), valid from any editor client, idempotent | Reply from the peek on every transport |
| 11 | **Offered approval scopes and grant outcome** | Read from `request_payload_summary.offered_scopes`; `PermissionDecisionResult` has no grant info; only `scope: once` is accepted | `ApprovalRequest.offered_scopes`, `PermissionDecisionResult.grant`, and scope `session` supported | Correct approve-from-peek options |
| 12 | **Session child count** | `session.tree` per root | `Session.child_count` and `session.list` `include: children` | Tree rows without extra calls |
| 13 | **Notification preferences and routing** | `client.update_presence` is informational | Per-client `notify { needs_you, finished, failed }` registration and server-side suppression when the client is attached and active on that session; delivery as feed events | Quiet-when-attached rule, mobile push |
| 14 | **Directory scoping** | `SessionFilter` has `workspace_id` and `project_id` only | `workspace_path_prefix` filter (`craft agents --workspace <path>`) | The `--cwd` equivalent |
| 15 | **Awaitable connection state** | `connection_state()` is sampled each tick (`tui.md` gap) | A watch-style change stream in the SDK | No housekeeping tick on an idle hub |

**Delivery status (daemon side, ADR 0022).** The TUI uses items 1, 2, 3, 4, 7, 8, 9, 14 and 15:
the hub follows `feed.subscribe` while visible and polls nothing (falling back to pulling
`feed.replay`, then to phase 0 polling), attention drives its groups, preferences replace the
client-local pins, and the connection state is awaited; see [`design.md`](design.md) §15.5 and
§15.8.

| # | Status | What shipped |
|---|---|---|
| 1 | **Delivered** | `feed.subscribe` / `feed.unsubscribe` / `feed.replay` and `feed.notify`: durable `hub_feed` projection with a store-wide `feed_sequence`, replay → high-watermark → live, per-entry visibility, `workspace_path_prefix` / `kinds` / `session_ids` filters, `cursor_invalid` / `cursor_expired`, bounded per-subscriber queues. Entry kinds: session created / status / title / archived, turn started / ended, permission requested / decided, agent spawned / completed, activity, attention, preferences ([events.md](../api/events.md#daemon-wide-feed)). |
| 2 | **Delivered** | `permission.list` without `session_id`: every session the caller can observe, default `pending`, `(created_at, id)` keyset pagination. |
| 3 | **Delivered** (differs) | `Session.attention` = `none` / `needs_input` / `needs_approval` / `failed` / `completed_unseen` per calling principal; `session.mark_seen { session_id, sequence? }` with durable, monotonic per-principal markers (`Session.seen_sequence`); `attention` feed entries. Not shipped: `unseen_events`, `pending_approvals` count and a `needs_attention` list filter. |
| 4 | **Delivered** | `hub.preferences.get` / `hub.preferences.set`: `pinned`, `order`, `group_mode`, `collapsed_groups`, validated, compare-and-set on `revision`, synced to the principal's other clients by a `preferences` feed entry. |
| 5 | Not started | Worktree-isolated dispatch in one call (large: compensating provisioning). |
| 6 | Not started | Session-less managed processes (large). |
| 7 | **Delivered** (deterministic) | After the first turn completes, a session created without a title gets one derived from the first user message (`title_source: suggested`, ordinary `session.updated`); a user title is never replaced (compare-and-set on the revision). The model-written variant (`auto_title = model`) is not implemented. |
| 8 | **Delivered** | `Session.activity { kind, text, at }` kept by the daemon from turn, tool, permission and recovery events (no model call, at most 120 characters, control characters stripped). No model-written `auto_summary`. |
| 9 | **Delivered** | `Session.usage { input_tokens, output_tokens, cached_input_tokens, reasoning_tokens, cost_micros, turns }` from `turn.completed`; existing sessions backfilled by the migration. |
| 10 | **Defined** | `turn.steer` on a session in `waiting_for_input` is the reply (durable `user_message` item of the active turn, then delivery); documented in `requests.md`. No separate `input.answered` event yet; no runtime currently enters `waiting_for_input`. |
| 11 | Not in this change | Offered scopes arrive with the approvals work on the integration branch. |
| 12 | Not in this change | `child_count` / `active_children` belong to the subagent-parity work; not on `main` when this shipped. |
| 13 | Not started | Per-client notification routing. |
| 14 | **Delivered for the feed** | `workspace_path_prefix` filter on `feed.*`; `session.list` has no path filter yet. |
| 15 | **Delivered** | SDK `Client::connection_states()` (current state, then every change) and `Client::feed_notifications()`. |

### 10.13 Phased implementation plan

| Phase | Ships | Depends on | Exit criteria |
|---|---|---|---|
| 0 | `agents` route and screen; `craft agents`; `Left` flow with confirm hint; rows from `session.list`; groups and glyphs from `Session.status`; peek via `item.list`; reply via `turn.steer` / `turn.start`; approve/reject from peek via `permission.*` (per waiting session); dispatch via `session.create` + `turn.start`; rename, interrupt, archive; client-local pin, order and unseen; poll cadence and diffs; notifications from poll diffs; animation and cost tests of §10.10; snapshots at four sizes; two-TUI convergence test (approval decided in one, row leaves `Needs you` in the other) | Existing protocol only | Hub works against the in-tree daemon end to end; idle hub paints nothing; no key bound twice; `docs/tui/keybindings.md` regenerated |
| 1 | Activity line, usage, child count, `needs_attention` filter, workspace path filter, `permission.list` without session id, offered scopes | Items 2, 8, 9, 11, 12, 14 | Per-row calls disappear; activity column filled for every row; peek shows real scopes |
| 2 | Feed with replay, per-principal attention and seen markers, server-side pins and order, notification routing | Items 1, 3, 4, 13, 15 | No polling in steady state; counts agree across two clients; reconnect replays feed events exactly; notifications deduplicated across clients |
| 3 | Worktree-isolated dispatch, shell-job rows, `waiting_for_input` replies, daemon titles | Items 5, 6, 7, 10 | `/isolate worktree` default for git workspaces; `!` jobs visible in every client |
| Later | Pull-request label (derive from the workspace's git state, never from model output), cross-machine hub (several daemons) | New design | — |

### 10.14 Risks

- **Per-row calls multiply** until phase 1: the poll rule (one list page, one `permission.list` per
  waiting row) caps this; measure with 200 sessions before phase 1.
- **Approving from a list** is a security-relevant surface: never approve a truncated subject,
  keep the high-risk two-step, show `applied: false` honestly, log the client id with the
  decision (already recorded in `ApprovalDecision.client_id`).
- **Stale rows**: every action sends `expected_revision` where the method has it and re-reads
  after `session_conflict`.
- **Hub vs sessions browser overlap**: the hub is the live board; the sessions browser stays the
  searchable history. Do not grow two copies of the same list logic: both read one session
  projection in `UiState`.
- **Silent long runs** look dead without a spinner: the steady `◐` and the elapsed ticker must be
  tested at 80x24 so they remain legible.

### 10.15 Changes after the model-backed observations (third pass)

What the observations in §13 confirmed, changed or added to the design above. Everything is
**[Recommendation]**.

1. **Questions answered from the peek, permission prompts not: Craft goes further.** The reference
   interface answers a question with numbered choices from the peek (the number fills the input,
   `Enter` sends) but forces an attach for permission prompts (§13.2, §13.3). §10.7 already lets
   the Craft hub decide approvals; keep the number-then-`Enter` gesture for questions and for
   approval options so one habit covers both. The needs-input row text follows the observed
   pattern `approve <Tool>: <subject>` / `answer: <question>` (the subject is the same text the
   peek shows in full), and the wait time on a `Needs you` row counts from the **wait start**, not
   from session creation as in the reference interface (`17m` on a minutes-old wait), as §10.4
   already specifies.
2. **Draft and scroll live with the session in the reference interface and with the TUI process in
   Craft.** Observed: draft and scroll survive hub → conversation round trips because both belong to
   the session's own process (§13.5, §13.8). In Craft the parked `UiState` gives the same result
   inside one TUI process (§10.1 item 5) but not across processes. Add to the limits already stated:
   if cross-client or cross-restart drafts matter, store the draft as a daemon-side client-owned
   record (`session.draft.set/get`, per principal, not part of the event stream); until then say so
   in the help text rather than implying parity.
3. **Subagents (new subsection of the design).** Observed: subagents are not hub rows; the
   conversation shows a task panel under the footer, nested agents collapse into the parent
   entry (`claude (+1)`), a subagent's permission prompt appears in the **parent** session, and
   completion arrives as a transcript line plus a message to the parent (§13.4). Craft's children
   are real sessions, so:
   - the hub shows them as an expandable tree under the parent (`Tab` on a row, `↳n` column, §10.4)
     and **also** gives the conversation a task panel (the existing Tasks overlay `Ctrl+T`, shown
     as two rows under the composer while any child runs) with `↓` to focus, `Enter` to open the
     child's session, `x` to interrupt it;
   - a child's pending approval is a `Needs you` item attributed to the **root session's row**
     (`approval ×1 from <child title>`), because users act on the task they started; the peek names
     the child; the decision is still recorded against the child's approval;
   - elapsed and token counters on a child row update on the coalesced ticker of §10.10 (a changing
     counter must not by itself force a repaint faster than that);
   - nesting depth is shown, not hidden (`↳2`), and the daemon's depth limit, once defined, is
     surfaced as a reason chip on a refused spawn.
4. **Notifications default.** With the default configuration the reference interface emits nothing
   (no bell, no desktop notification) while its own hub is open (§13.5). The routing table in §10.9
   stays, but the terminal-notification channel ships **off by default** (`tui.notify =
   none|bell|osc`), turned on by configuration; the counts line, the title and the footer count are
   always on. The footer count must refresh on the hub poll (2 s), not on a slow timer, because the
   reference's count was absent for 70 s while another session waited.
5. **Fork.** `/fork` in the reference creates a new background row marked `⑂` that is blocked on its
   first prompt and listed under `Needs input`. Craft's `session.fork` (existing method; the resulting
   status was not re-checked here, `created` is assumed) creates a child; the hub shows it under `Idle` with the activity `send a prompt to start`
   and the fork mark, **not** under `Needs you`: nothing is waiting on a decision, and counting it
   as attention would inflate the counts line. Replying from its peek calls `turn.start`.
6. **Stale summaries.** After an answer given in an attached view the reference row kept the
   question text as its activity until the next model-written update (§13.8). Craft derives the
   activity from the event stream (§10.5), so the activity must change on `input.answered` /
   `permission.decided` in the same frame as the status; add a test.
7. **Process-alive glyph.** The reference distinguishes `✻` (process alive) from `∙` (process
   gone, resumes from the saved conversation). Craft's sessions have no per-session OS process, so
   the equivalent is **runtime state** (the daemon has runtime generations and a `recovering` state,
   §10.2; whether a client can read "runtime stopped, history intact" as a separate field was not
   re-checked here and is a daemon question): render such a session with a dim `○` plus the word
   `stopped`, and let `Enter` or a reply start a runtime explicitly (never silently).
8. **Stop semantics.** Observed: `/stop` in the peek ended the session's process and the row read
   `stopped` (§13.9); Ctrl+X on a header removed every row in the group in one action (two presses
   within 2 s). Craft keeps interrupt (turn) and terminate (runtime) as two separate commands (§10.6)
   and keeps the group action behind a confirmation dialog, because "remove all" is the one gesture
   that is destructive for many rows at once.
9. **Animations.** The measurements (§13.6) confirm every rule of §10.10: shared phase, one frame
   for regrouping, no animation on `Needs you`, idle hub silent. Two corrections: the reference's
   row age is irregular (3-9 s jumps) for model rows, so Craft's single coalesced deadline (every 2
   s under a minute) is a deliberate improvement, not parity; and the `Flash` on entering `Needs you`
   is a Craft addition, since the reference interface shows none (a static yellow `✻`). It stays
   off in reduced motion and during replay.
10. **Order.** The reference keeps `Working` rows in an unstable order but honours a manual order
    (`Shift+↑/↓`) once set. Craft keeps §10.3 rule 1 (stable order always) and treats `Shift+↑/↓`
    as manual order inside a group, persisted per principal once item 4 of §10.12 exists.

---

## 11. Verification status

The first two passes had no model-backed agent (§1.3); the third pass (§13) used an isolated hub
the project owner started with its own supervisor and verified everything below marked
**Observed (§13.x)**.

### 11.1 Verified in the third pass (Observed)

| Item that was unverified | Result | Where |
|---|---|---|
| Working → needs-input transition, needs-input rows, how a question surfaces | Row moves to `Needs input` in one write; activity `answer: …` / `approve …`; counts line and terminal title change; question answered **from the peek** with a number or text | §13.2, §13.3 |
| Permission prompt from a background agent | Not answerable from the peek (`❯ enter to open and answer`); attach required; subagent prompts bubble up to the parent | §13.2, §13.4 |
| Reply from the peek to a running agent / to a finished agent / to a fork | Running: joins the turn (steering). Finished: starts a new turn in the same row. Fork waiting for its first prompt: starts it. `/stop` ends the session process (`∙ stopped`) | §13.1, §13.2, §13.7, §13.9 |
| Attach, return, what is restored | `Enter` attaches (3 s redraw), `Ctrl+Z` or `←` returns; draft and scroll position are kept (they live in the session process) | §13.5, §13.8 |
| `←` round trip, turn continuing while detached | Turn kept running while the hub was shown | §13.8 |
| Subagents: rows, browsing | Not rows; task panel under the footer with `↓` / `Enter` / `x`; nested agents collapse into `(+1)`; nesting to depth 2 worked | §13.4 |
| `/fork` | New background row with `⑂`, blocked on its first prompt | §13.7 |
| Notifications and attention routing | No bell and no desktop notification in the stream with the default configuration; title and counts only; footer `← N agents` exists but refreshes slowly | §13.5 |
| Status vocabulary of model-backed rows | Same four groups; `∙` (process gone) vs `✻` (alive); `working`/`blocked` in `state.json` | §13.2, §13.5 |
| Animations of model-backed rows | Same glyph cycle and shared phase as shell rows; cost measured with 1/3/5 rows; row age is irregular; no needs-input animation | §13.6 |
| What persists after the hub is closed | See §13.9 | §13.9 |
| Reorder keys | `Shift+↑` works | §13.7 |
| `Alt+digit` | Attaches the n-th row of the list | §13.8 |

### 11.2 Still not verified, with the reason

- The first-press `Press ← again to background` flow and the hand-off to a new session id for a
  conversation **started outside the hub**: it needs a separate `claude` conversation process, and
  this pass was restricted to the one owner-started hub. The earlier pass observed the hint and
  the hand-off; the return path from that case was therefore observed only through the hub's own
  attach (`Enter`/`Ctrl+Z`/`←`).
- Reopening the hub in the same configuration directory after quitting: the pass was not allowed
  to start a second Claude Code process, so only the supervisor's behaviour after the quit was
  observed (§13.9).
- The documented notification channel (`preferredNotifChannel`, bell or desktop notification) in
  a configuration where it is set; the isolated configuration had no `settings.json`.
- Pull-request labels and `Ready for review` (no repository remote in the sandbox), row summaries
  at turn end beyond what `state.json` shows, the `Background this session?` dialog, `Ctrl+Enter`
  dispatch-and-open, mouse interaction, the 48-hour `Enter`-twice rule, `/resume` picker,
  `defaultToAgentsView`, `Ctrl+S` directory view with model rows, `x` (stop) in the task panel.
- A failing subagent beyond the refused-in-auto-mode case (`Error: Auto mode is unavailable …`) and
  deeper nesting than depth 2.
- Gateway constraints that shaped the study: `auto` mode cannot run (its check does not pass the
  gateway), so permission prompts needed `manual` or `accept edits` mode set inside an attached
  session; text arrives in blocks; `/compact` fails.
- Platform: Linux, tmux 3.6, `tmux-256color`, a 65x30 window in the third pass (120x40 earlier);
  host load average 12-15, so single intervals carry up to a second of jitter.
- Configuration state (earlier passes): `~/.claude/settings.json` sha256 `3634f3e2…` at start and
  end; a hash taken once mid-pass showed an extra `editorMode` key and had reverted. The third pass
  did not touch `~/.claude` at all.

---

## 12. Sources

- Claude Code documentation read in full: agent view
  (<https://code.claude.com/docs/en/agent-view>, including its version history), keybindings
  (`Agents` context), terminal configuration (bell and notification channel, tmux passthrough),
  Run agents in parallel, remote control, cross-session messaging, sessions, worktrees,
  accessibility, sub-agents ("observe and steer running forks").
- `claude agents|attach|logs|stop|respawn|rm|daemon --help` (Claude Code 2.1.333).
- Craft: `docs/api/requests.md`, `docs/api/events.md`, `docs/architecture/{multi-client-architecture,
  application-services,daemon,tui}.md`, `docs/tui/{design,keybindings}.md` (as on `main`), and the
  source of `craft-protocol` (`dto/session.rs`, `methods/session.rs`, `methods/permission.rs`,
  `methods/process.rs`) and `craft-server` (`permission` handler, `mapping/session.rs`) as on
  `main`.

---

## 13. Third pass: model-backed agents in an isolated hub

Environment of this pass **[Observed]**: a hub opened by the project owner in a dedicated tmux
server (window 65x30, `tmux-256color`), `claude agents --model gpt-6-luna` with the six gateway
variables and an isolated `CLAUDE_CONFIG_DIR`. The hub started its own supervisor
(`claude daemon run --origin transient`, parent = that `claude agents`), so unlike §1.3 the gateway
variables reached the sessions and **model-backed background agents ran**. The hub showed only
sessions created inside it. Gateway limits: no auto-mode classifier, `/compact` fails, text
arrives in blocks. Probes are named `craft-ux-probe: …`. Captures: `70-…`, `71-…`, `72-…` and the
later numbers cited below.

### 13.1 Dispatch, row life cycle, peek, reply to a finished agent

- **[Observed]** Dispatch of `craft-ux-probe: list the files in this directory`: the row appears in
  `Working` with the typed text as name and activity and age `2s` (`72-hub-dispatch-first-probe.txt`).
  The counts line reads `1 working`; the footer hint becomes `enter to open · space to reply ·
  ? for shortcuts`.
- **[Observed]** At the end of the turn the row moves to `Completed` in one step. Two things change
  that shell jobs never showed: the **name is rewritten by the model** (`craft-ux-probe directory
  listing`; later `note.txt text file`) and the **activity column becomes the agent's result
  sentence** (`Current directory con…`). While a turn runs the activity column goes through the
  typed prompt, then model-written progress phrases (`I’ll isolate the chan…`, `Verifying the note
  fi…`). A finished row's glyph is a static `✻`; the age freezes at the run time.
- **[Observed]** Peek (`Space`) on a finished row shows the whole result sentence in a bordered
  box with a `❯ reply` input; the footer reads `enter to open · space to close · ctrl+x to
  remove` (`70-hub-peek-finished-agent.txt`).
- **[Observed] Reply to a finished agent.** Typing in that input and pressing `Enter` starts a new
  turn in the same session: the row leaves `Completed`, appears in `Working` with the reply text
  as its activity, runs, and comes back to `Completed` with the answer as activity
  (`71-hub-peek-reply-to-finished.txt`, `72-…`). Same row identity, no new row.
- **[Observed] Worktree isolation.** The `note.txt` probe did not write into the sandbox working
  tree; the agent created a linked worktree `sandbox/.claude/worktrees/add-note-file` on branch
  `worktree-add-note-file` (listed `locked`) and wrote there, finishing with `note.txt is ready on
  branch worktree-add-note-file.` This matches the Documented default isolation. **No permission
  prompt appeared** for creating a file in the worktree, so this probe did not exercise the
  permission path (§13.2 uses a different probe).

### 13.2 Permission prompts from a background agent, needs-input rows, peek, attach

**Why the first probes never prompted [Observed].** Sessions dispatched from this hub run in
`auto` permission mode (`"permissionMode":"auto"` in every session transcript). The auto-mode
safety check does not pass through the gateway, and the session said so: `Fetch(https://example.com)
⎿ Not run · auto mode's check had no usable answer`, followed by a message that "every action that
needs the check is refused" and that another permission mode must be used
(`73-attached-view-finished-agent.txt`). The agent answered from memory and disclosed that the
fetch was blocked. Long foreground `sleep` was refused by shell policy and re-run in the
background by the agent itself (`timeline.jsonl`). A real prompt therefore needed a mode change.

**Reaching `manual` mode [Observed].** `Shift+Tab` in the attached view cycles the mode shown in
the footer; the five presses displayed `auto mode on`, `accept edits on`, `plan mode on`,
`auto mode on`, `manual mode on · ? for shortcuts`. In `manual` the next probe (`write a file
perm-test.txt …`) first got `Write(perm-test.txt) ⎿ Couldn't write file`, then the agent said
"The workspace requires background edits to be isolated", ran `Creating worktree` (switched to
branch `worktree-refactored-churning-pearl` under the sandbox's `.claude/worktrees/`), and the
second `Write` produced the permission dialog (`74-attached-permission-prompt-write.txt`):

```
 Create file / perm-test.txt / 1 hello
 Do you want to create perm-test.txt?
 ❯ 1. Yes
   2. Yes, and switch to accept edits (auto-approve file edits and common file commands) …
   3. No
 Esc to cancel · Tab to amend
```

**Where the prompt appears [Observed].**

| Surface | What it shows | Capture |
|---|---|---|
| Hub, before the supervisor catches up | After `Ctrl+Z` from the attached view the row stayed in `Completed` with its old activity for about 5-8 s, then moved to `Needs input` | — |
| Hub row | Group `Needs input`; counts line `1 awaiting input · 3 completed`; terminal title `1 awaiting input · claude agents`; activity `approve Write: /root/…`; glyph `✻` in colour 256-220 (yellow), name bold, activity grey 246, selection marker colour 153; age is the **time since the session was created** (`17m`), not since the wait began | `75-hub-needs-input-row.txt` |
| Peek on the row | The full subject (`approve Write: <absolute path>`) and `waiting 5m`; **the reply input is replaced by `❯ enter to open and answer`**; footer `enter to open · space to close · ctrl+x to remove` | `76-hub-needs-input-peek-cannot-answer.txt` |
| Job state file (`jobs/<id>/state.json`) | `state: working`, `tempo: blocked`, `detail: Writing perm-test.txt` (the model-written summary) | — |

So a permission prompt **cannot be answered from the peek; attach is required** (confirmed, as
documented). Answering: `Enter` on the row (footer `enter to open`), the attached view paints
`Waiting for session to redraw… Ctrl+Z to detach` for about 3 s, then the transcript with the
dialog focused; `Enter` on `1. Yes` let the turn continue (`Burrowing… (1m 22s · ↓ 410 tokens)`
spinner line), the file was written in the worktree, and the row's activity became
`perm-test.txt is re…`.

**Peek on a running agent [Observed]** (`77-hub-peek-running-agent.txt`): the panel shows the
model-written progress sentence (`sleep command running; awaiting its output`) and the reply
input. **Reply = steering [Observed]:** text sent to a running agent joins the turn: the agent's
final answer contained the extra request (`… current date is December 1, 2026.`). The panel
echoes the sent text in place of the progress sentence until the next update.

**Attached view [Observed]** (`73-…`): ordinary conversation screen, fullscreen, with the earlier
transcript above (`Thought for 16s`, tool lines, `Baked for 1m 17s · done 8:22 PM`), a title rule
carrying the session name (`──── example.com page title ─`), the composer, and the mode footer
`auto mode on (shift+tab to cycle) · ← for agents`. `←` on the empty composer returned to the hub
**with one press** (no hint) in this attached view; the hub footer then offered `enter to return`
on that row.

### 13.3 A question from an agent: needs-input row, answering from the peek

**[Observed]** (`78-hub-needs-input-question-peek.txt`, `79-hub-question-answer-typed-in-peek.txt`)
Probe: an agent told to use `AskUserQuestion` before writing a file.

1. About 15 s after dispatch the row moved from `Working` to `Needs input` (counts line `1 awaiting
   input · 4 completed`, terminal title `1 awaiting input · claude agents`). Activity text:
   `answer: Which filenam…`; glyph `✻`, static. The row name was rewritten by the model
   (`alpha.txt beta.txt choice`) while it waited.
2. Peek shows the exact question and the numbered choices with their descriptions plus
   `waiting 1m`, and an input line `❯ press 1-2 or type your answer`.
3. Pressing `2` with the input empty **fills the input with the choice text** (`❯ beta.txt`) and the
   footer becomes `enter to send · esc to close · ctrl+x to remove`; `Enter` sends it. The row left
   `Needs input` at once, was `Working` (`beta.txt` as activity, spinner back) for about 15 s, then
   `Completed` with `You chose beta.txt.`. **A question can therefore be answered entirely from
   the peek; a permission prompt cannot** (§13.2).
4. Age on a needs-input row advanced in uneven jumps (21 s, 25 s, 34 s, 50 s, 1 m), not every
   2 s.

### 13.4 Subagents (Observed)

Captures: `research-captures/subagents/isolated-hub/01…08`. Probe prompts asked for parallel subagents, a
background subagent and a nested one. Facts come from the screen and from the session's own files
under the isolated config (`projects/<cwd>/<session>/subagents/agent-<id>.meta.json`, internal and
not a stable interface).

**Spawning needs a permission mode other than `auto` here [Observed].** In `auto` mode the first
`Agent` call was refused: `claude(List docs directory) ⎿ Error: Auto mode is unavailable: its safety
check does not run for this session, so Agent was not run.` (`01-…`). The agent fell back to doing
the work itself and said so. After switching the attached session to `accept edits`, the same
request spawned subagents.

**How the spawn renders in the attached session [Observed]:**

- Tool line: `● claude(List docs directory)` (agent type in front, `description` in brackets) with
  the result line `⎿ Backgrounded agent (↓ to manage · ctrl+o to expand)`. Every subagent in these
  probes was `requestShape: background` (the model chose async; the tool result is `Async agent
  launched successfully`), including a second request for "two parallel" agents (two `Agent` calls
  15 s apart, not one parallel batch; this is model behaviour).
- Meta fields: `agentType` (`claude` or `general-purpose`), `description`, `toolUseId`,
  `spawnDepth`, `requestShape`, `model`, `parentAgentId` for nested agents, `finished`.
- While running, a **task panel is drawn under the composer footer** (two rows are visible in the
  captures): `● main` and `◯ claude  Describe requested files  14s · ↑ 7.6k tokens`. The row
  carries an elapsed counter and a token counter with an arrow (`↑ 7.6k`, then `↓ 7.6k` after
  the first response), updated about every 5 s in the screen samples. The footer gains `· …`
  (cut) to make room.
- The main spinner line shows its own counters: `Blanching… (24s · ↓ 285 tokens)`, later `(33s ·
  ↓ 292 tokens · thinking)`, `(39s · ↓ 436 tokens · thought for 7s)`; the spinner word changes per
  turn (`Burrowing`, `Mulling`, `Zesting`, `Blanching`, ...), the glyph cycles `✢ ✶ ✻ * · ✽`.
- `↓` on an empty composer moves focus into the panel (`↑/↓ to select`); on a row the hint is
  `enter to view · x to stop`. A nested subagent is **not a separate row**: the parent entry reads
  `claude (+1)  waiting on 1 subagent · Describe requested f…` (`05-…`, `06-…`).
- Completion: a transcript line `● Agent "List docs directory" finished · 12m 12s` followed by
  the agent's result text, then the parent continues (`07-…`). The parent's end line is `✻ Baked
  for 12m 59s · done 9:21 PM`. A task-notification message enters the parent's conversation when a
  subagent finishes.
- Parent turn while waiting: `✻ Waiting for 1 background agent to finish`. The model also
  scheduled a `ScheduleWakeup` (`✻ Claude resuming /loop wakeup (Dec 1 9:33pm)`) and spawned extra
  helper agents to "wait" (`general-purpose`, `Collect docs agent result`): wasteful model
  behaviour, but it shows these are ordinary agents with their own rows in the panel.
- `ctrl+o` toggles the detailed transcript (adds model name and time stamps per message,
  `Showing detailed transcript · ctrl+o to toggle`).

**Nested spawning [Observed].** A subagent spawned its own subagent (`Read Makefile only`,
`spawnDepth: 2`, `parentAgentId` = the first agent) and both finished; no limit was reached at
depth 2 (deeper not tried).

**Subagent permission prompts bubble up to the parent [Observed]** (`02-…`, `03-…`, `04-…`). A
subagent's `Bash` call needed approval under `accept edits`. The prompt appeared in the parent
session's attached view with the header `Bash command · from the claude agent` and options
`1. Yes  2. Yes, and switch to auto mode  3. No`. In the hub the parent row first showed `Working`
with the activity `approve Bash: if [ -d…` (spinner still turning), and 8-20 s later moved to
`Needs input` (the same lag as in §13.2). The peek showed the full command and `waiting 5m`
with `enter to open and answer`. The subagent waited 12 minutes for the answer without failing
(`finished · 12m 12s`).

**Subagents are not hub rows [Observed].** In every probe the hub showed exactly one row per
dispatched session; `state.json` has `children: null` and `inFlight { tasks, kinds:
[local_agent, session_cron] }` counting them. The hub shows no child count or tree.

### 13.5 Attention routing, attach, return, draft

**[Observed]**

- **No notification was emitted.** Across nine recordings (about 450 kB: dispatches, a permission
  prompt, a question, subagents, five concurrent agents) the byte stream never contained a bell or
  an OSC 9/777 desktop-notification sequence; tmux's `window_bell_flag` stayed 0. Attention is
  expressed only by the group (`Needs input`), the counts line, and the terminal title
  (`1 awaiting input · claude agents`, set with OSC 0 in the same write as the regrouping). The
  documented notification channel was not configured in this isolated config, so this says what
  the default produces, not what the feature can do (`85-animation-measurements-model-rows.txt`).
- **Attached view while another agent needed input** (`84-…`): for 70 s with another session in
  `Needs input` the attached footer stayed `auto mode on (shift+tab to cycle)`; no `← N agents`
  count and no title change appeared, and the new `Needs input` row was visible only after
  returning (`82-hub-needs-input-above-completed.txt`). The `← for agents` hint was shown for a
  short time after attaching and then dropped. Later, in another attached session, the footer did
  show `← 1 agent` (`87-fork-result-line-and-footer-count.txt`) once a session was waiting, so
  the count exists but it was not refreshed within the 70 s of the first window.
- **Draft survives a round trip [Observed]** (`83-reattach-draft-kept.txt`): text typed into an
  attached session's composer (`draft-keep-me-12345`, not sent) was still there after `Ctrl+Z`
  to the hub and `Enter` back into the same session. The draft lives in the session process the
  hub attaches to, not in a hub-side snapshot. Scroll position was not tested.
- **Attach and return keys [Observed]:** `Enter` on a row attaches (a `Waiting for session to
  redraw… Ctrl+Z to detach` screen for about 3 s, then the transcript); `Ctrl+Z` returns to the
  hub with the row selected and the footer hint `enter to return`; `←` on an empty composer also
  returns, with a single press in this attached context. A turn keeps running while the hub is
  shown (the permission probe finished its write after `←`).
- **Process glyph [Observed]:** after the hub had been left alone for a few minutes the finished
  rows changed from `✻` to `∙` (process exited; they resume from the saved conversation), while
  the most recently attached row stayed `✻`.
- **Not exercised:** the first-press `Press ← again to background` flow from a conversation that
  was started outside the hub, because no conversation could be launched in this pass (the hub is
  the only Claude Code process I may touch). Its behaviour is as in §2 from the earlier pass.

### 13.6 Animations of model-backed rows

Raw table: `85-animation-measurements-model-rows.txt`. Recording a1-multi: idle, then 1, 3, 5
agents.

| Question | Result |
|---|---|
| Glyph cycle | Same six glyphs and ping-pong order as shell jobs; median period 1492 ms (n=37) against 1402 ms for shell jobs; step interval median 197 ms on the host's 100 ms grid |
| Shared phase | **Rows with recent output share the same glyph in one write**: snapshots with all five rows busy showed five identical glyphs (`81-…`). Rows that were quiet (`starting…`, empty activity) showed a static `✻`, so a snapshot mixing glyphs is normal (`80-…`). Same rule as the shell rows |
| Cost with 1 / 3 / 5 working rows | 204 / 364 / 295-443 B/s at 5.0-5.2 writes/s; median write 45 / 68 / 66-92 B. About 11 B per extra animating row per write, smaller than the 15-20 B seen with shell rows because the rows are only partly active |
| Idle | 0 bytes in 17 s with six finished rows; a single silent working row gave a 56.8 s gap with no write |
| Row age | Under a minute the age moved in jumps of 3-9 s (`1s`→`6s`→`15s`→`25s`; median 5.6 s), together with activity-text updates, not a 2 s ticker; from a minute on `1m`, `2m`... |
| Needs-input row | Static `✻` in colour 220, bold name, no pulse, no flash; arrival is one 226 B write plus a 64 B write for the activity |
| Group change | One frame each (355 B Working→Completed; 226 B Working→Needs input; 1 kB when five rows moved) |
| Row order | Working rows were again not in a stable order: the five rows rearranged between consecutive snapshots (`80-…` vs `81-…`) |
| Glyph on idle rows | `✻` while the process is alive, `∙` when it has exited |

Comparison with the shell-job pass: same glyph set, same cycle, same shared phase and same
instant regrouping; the row age is irregular for model rows; the cost per animating row is lower
only because fewer rows were active at any instant.

### 13.7 `/fork`, reorder, subagent counter cadence

- **`/fork` [Observed]** (`86-…` to `89-…`). In an attached session the slash menu lists `/fork
  Copy this conversation into a new background session and keep work…`. After `Enter` the
  composer area showed `Forking…` for about 25 s, then the transcript line `❯ /fork ⎿ session
  waiting · long.txt chunk synopsis · 53f955e6` (name and an 8-character id). The hub gained a
  **new row** with the same name plus a fork mark `⑂`, in `Needs input` with the activity `send a
  prompt to start` (blocked until it receives its first prompt, as documented). The peek offered a
  plain `❯ reply`; a reply typed there started the fork's first turn (row `Working`, then
  `Completed` with `ok`). The original session was untouched and stayed in `Completed`.
- **Reorder [Observed].** `Shift+↑` on a row in `Needs input` swapped it with the row above and the
  selection followed; the order then stayed fixed across later updates (a manual order exists,
  unlike the automatic order of `Working` rows).
- **Subagent counters while a background agent runs [Observed, recording p9-sub3, host loaded].**
  The task-panel row `claude  Summarize long.txt chunks` changed its right-hand text at intervals
  of 1.2-6.8 s (median 4.4 s): elapsed (`0s`, `14s`, `15s`, `20s`, `27s`, `30s`, `32s`), and after
  about 30 s a token counter (`34s · ↓ 7.7k tokens`). The parent's spinner line updated its
  elapsed and token counters at similar steps (`17s`, `23s`, `25s`, `28s`, `29s`, then
  `47s · ↓ 25 tokens`, `50s · ↓ 246 tokens`, `1m 1s · ↓ 302 tokens`); the glyph stepped about every
  100-200 ms when it moved (same six glyphs) but stalled for up to 20 s between writes on the loaded
  host, so cadence figures are upper bounds on regularity, not a design target.

### 13.8 Detach while a turn runs, scroll, `Alt+digit`, question dialog

**[Observed]** (`90-…` to `95-…`)

- **Turn continues after `←`.** In an attached session a new prompt started a turn (footer `auto
  mode on · ← 1 agent · esc to interrupt`: the `← N agents` count exists and counts sessions
  waiting on the user; `90-…`). A single `←` on the empty composer returned to the hub while the turn
  ran. For the next 75 s the hub showed the row in `Working` (`Reading long.txt`, age `13m` = time
  since creation) and the counts line `1 awaiting input · 1 working` (`91-…`); re-attaching
  showed the same turn still running (`Generating… (1m 43s · ↓ 619 tokens)`, `92-…`). Detaching never
  interrupted the turn.
- **Scroll position is kept.** After scrolling the attached transcript up (`PgUp` twice; a `1 new
  message (ctrl+End) ↓` marker appears at the bottom, `93-…`), `Ctrl+Z` to the hub and `Enter` back
  gave the identical scrolled view and marker (`94-…`). Together with the draft (§13.5) the
  conversation view state lives in the session's own process, not in the hub.
- **`Alt+1` [Observed]** in the hub attached directly to the first row of the list (here the
  `Needs input` row), landing on its pending dialog. Inside an attached view `Alt+1` did nothing.
- **A question as a dialog in the attached view** (`95-…`): `☐ Filename` header, the question, the
  choices with their descriptions, `3. Type something.`, `4. Chat about this`, footer `Enter to
  select · ↑/↓ to navigate · Esc to cancel`. After answering in the attached view the hub row
  went to `Working` but kept the question text as its activity (`Should I name the fil…`) for a
  while, a stale summary until the next model-written update.
- **Row summary source [Observed].** Each job's `state.json` carries a model-written `detail`
  (the row activity), `intent` (first prompt), `name` with `nameSource: auto`, `tokens`, `tempo`
  (`idle`, `blocked`), `inFlight` and `timeline.jsonl` entries (`at`, `state`, `detail`, `text`)
  written at working-state changes about every 25-60 s; a finished job keeps `output.result`.

### 13.9 Stop, remove, quit: what persists

**[Observed]** (`96-persistence-after-hub-quit.txt`)

- **`/stop` in the peek** of a running agent ended its session process: the row went to
  `Completed` with the glyph `∙` and the activity `stopped`.
- **Removing a group.** `Ctrl+X` on the `Completed` header, pressed again within 2 s (the first
  press changes the footer to `ctrl+x to confirm`), removed all 13 rows at once; the supervisor log
  shows seven `settled (killed)` lines in 0.5 s, and the counts line read `nothing running`.
  Two presses more than 2 s apart (this host's key latency) did nothing.
- **Closing the hub.** Two `Ctrl+C` presses sent in one command quit the hub; two sent about 6 s apart
  did not. The pane returned to the shell prompt.
- **The supervisor outlives the hub.** The supervisor was started as a child of `claude agents`
  (`--origin transient --spawned-by {"label":"claude agents", …}`); after the quit its parent was
  PID 1 and it kept running with two pre-warmed spare session hosts. 13 minutes later it
  restarted itself because the `claude` binary on disk had been upgraded (2.1.333 → 2.1.334; log
  `shutting down (cause=upgrade …)`, `daemon start … origin=transient`), adopting its sessions
  (`adopted=1`); the new supervisor again had parent PID 1. So the supervisor does not exit as
  soon as the hub quits and is not tied to the hub's life.
- **A running agent keeps running after the hub closes.** The agent that was running at the quit
  finished its turn about 35 s later (its transcript ends with the eight requested sentences),
  but its `state.json` was never updated past `working` and no worker process was listed ten
  minutes later: the record is stale, which a reopened hub would have to reconcile. That job
  record remains in the isolated configuration (see the handoff).
- **Not observed:** reopening the hub in the same configuration (not allowed to start a second
  Claude Code process), so which rows and states a reopened hub shows is **Documented** only:
  background sessions and their names, pins and groups are restored from `jobs/` and
  `daemon/roster`, and a session that was waiting on the user stays under `Needs input`.
