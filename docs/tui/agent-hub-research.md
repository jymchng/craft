# Craft TUI — Agent Hub research (`claude agents`)

- Status: **incomplete — handed off.** Hands-on work stopped on request; sections marked `TODO`
  are unfinished. Continuation notes: `docs/research/tui/handoff/agent-hub-handoff.md`
- Date: 2026-12-01
- Scope: the Claude Code 2.1.333 "agent view" opened by `claude agents`, its relationship to the
  conversation TUI, its features, keymap and animations, and (to be written) a Craft design
- Related: `docs/tui/ux-research.md`, `docs/tui/animation-research.md`

Labels: **[Observed]** seen in this study; **[Documented]** official documentation only;
**[Inferred]** conclusion from observations; **[Recommendation]** proposal for Craft.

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
`--strict-mcp-config`. The command is described as "Manage background agents". Related top-level
commands in `claude --help`: `attach <id|name>`, `logs <id|name>`, `respawn [id]`, `rm <id>`,
`stop|kill <id>`, and the flags `--bg/--background` and `-n/--name`.

### 1.2 Method

- Timed byte-stream recording with `tmux pipe-pane` and replay through the emulator described in
  `animation-research.md` §1.2 (the emulator gained absolute cursor addressing for this study,
  because the hub is a fullscreen application).
- Privacy: the hub lists the user's real background sessions. Captures were taken through a
  masking script that prints a row verbatim only if it contains the marker `craft-ux-probe`;
  every other row has letters and digits replaced. Action keys were sent through a guard that
  refuses unless the selected row carries the marker. Pre-existing entries were never opened,
  messaged, stopped, renamed or removed.
- Own entries: one prompt dispatch, three shell jobs (`!` prefix), and two conversation sessions
  backgrounded with "←". All were removed afterwards with `claude rm`.

### 1.3 The limitation that shaped the study

**[Observed]** Background sessions are run by a per-user supervisor process
(`claude daemon run`, parent PID 1) that was already running for the user. It did not have the
gateway variables in its environment. Every model-backed session handed to it stopped at once
with:

> No LLM gateway: session stopped. Run `claude daemon stop --any --keep-workers` and reopen from a
> shell that sets your gateway's variables: the background service lacks the gateway. […] No model
> request was sent.

Restarting the user's supervisor or editing the user's settings was out of bounds, so **no
model-backed background agent could be run**. Shell jobs do not need a model and ran normally.
Consequences: needs-input and permission handling from the hub, replying to an agent, attaching to
a live agent, subagent drill-down, and "the turn keeps running after ←" are not verified.

---

## 2. What the hub is and how it relates to the conversation TUI

| Topic | Finding |
|---|---|
| What it is | **[Observed]** A fullscreen (alternate-screen, mouse-reporting) list of background sessions grouped by state, with a dispatch input at the bottom. Title: `N awaiting input · claude agents`. |
| Entry 1: direct | **[Observed]** `claude agents` opens the hub without starting a conversation. `Esc` quits to the shell. |
| Entry 2: from a session | **[Observed]** In a conversation, "←" on an **empty** composer first shows the hint `Press ← again to background` for 3.0 s; a later single "←" backgrounded the session and painted the hub about 0.6 s after the key. With text in the composer "←" only moves the cursor, including at column 0. "←" twice also backgrounded a session whose turn was running. |
| After "←" | **[Observed]** The same terminal now shows the hub with a banner: `Your session moved to the background · enter opens it · esc returns to it · ctrl+c twice exits and it keeps running`. The session appears as a row (label `current session` when it had no prompt yet, otherwise its first prompt). The footer of that hub shows the session's permission mode and `enter to return`. |
| Hand-off | **[Observed]** The interactive process hands the session to the supervisor: in `claude agents --json` the entry changed from `kind: interactive` to `kind: background` with a **new** session id. |
| Returning | **[Observed]** `Esc` tried to return and failed with `Session can't start — No LLM gateway…` (limitation §1.3). **[Documented]** `Enter` or `→` attaches; attached sessions always render fullscreen; "←" on an empty prompt, `/exit`, `Ctrl+Z` or double `Ctrl+C` detach. |
| Interactive sessions in the list | **[Observed]** A conversation session that has not been backgrounded is listed by `--json` (`kind: interactive`, `status: idle`) but has no row in the hub. Its footer shows `← N agents`. |
| New-session defaults | **[Observed]** The hub header shows `New sessions: <model> · <effort> · <directory>`. Opened directly with `--model` it showed the requested model; opened via "←" it showed the user's default model, not the session's. |
| Transition | **[Observed]** No animation in either direction: a short `opening… · esc` status, then a clear and one full paint (0.9–2.9 kB) within about 120–200 ms. |
| Nested navigation (hub → agent → subagents → back) | **TODO** — needs a model-backed agent. **[Documented]** `Tab` on empty input browses subagents. |
| Draft and scroll restoration on return | **TODO** — not verifiable here. |

---

## 3. Layout

**[Observed]** (capture `research-captures/62-agent-hub-layout.txt`)

- Header: logo block, product and version, `New sessions: …` line, and a counts line
  (`3 awaiting input · 4 working · 5 completed`).
- Groups in state view, top to bottom: `Pinned` (only when something is pinned), `Needs input`,
  `Working`, `Completed`. **[Documented]** also `Ready for review`.
- Row: selection marker, state glyph, name (fixed 40-column field, cut with `…`), current activity
  (last output line or status text, cut with `…`), right-aligned age. Some pre-existing rows had an
  extra right-aligned field before the age (not inspected).
- Selected row: marker and name in the highlight colour (index 153); other rows dim (246).
- Dispatch input between two rules, placeholder `describe a task for a new session`.
- One footer row of context-dependent key hints.
- Directory view (`Ctrl+S`): groups become directories and each row's activity gains a state word
  (`Done ·`, `Failed ·`). The choice is persisted (`fleetViewGroupMode` in `~/.claude.json`).
- Find (`Ctrl+F`): the input becomes `⌕ n:<text>` and the list filters as you type; the name
  column narrows to the longest visible name.
- Sizes: at 80x24 and 60x20 the header collapses to the counts line; `Completed` folds into
  `… N more`; at 60 columns the name field stays 40 wide and the activity column shrinks to two
  characters; the footer is cut with `…`. At 160x50 the activity column takes the extra width.
- Empty state: **TODO** (the list was never empty).

---

## 4. Feature inventory

| Feature | Behaviour | Key / action | Evidence |
|---|---|---|---|
| Dispatch a prompt | New row appears in `Working` in one frame about 100 ms after Enter, state text `starting…`; selection jumps to it | Type, `Enter` | Observed (the session then stopped, §1.3) |
| Dispatch a shell job | Input switches to shell mode (prompt glyph `!`, footer `! for shell mode`); job runs under the supervisor in the hub's directory; row shows the last output line live | `!` then command, `Enter` | Observed |
| Parallel jobs | Three jobs ran at once, one row each | — | Observed |
| Job failure | Glyph turns into a red dot; activity becomes `exit 3 — <last line>`; row moves to `Completed` | — | Observed |
| Peek | Bordered panel above the footer with recent output and a `reply` field | `Space` (toggle) | Observed |
| Reply from peek | Send a message to the agent | Type in peek, `Enter` | Documented; TODO |
| Open / attach | Finished shell job: full-screen output ending `— done · Ctrl+Z to return —` | `Enter`; back with `Ctrl+Z` | Observed |
| Attach to a live agent | Fullscreen conversation | `Enter` / `→` | Documented; TODO |
| Rename | Name cell becomes an inline field | `Ctrl+R`, text, `Enter` (`Esc` cancels) | Observed |
| Pin | Row moves to a `Pinned` group at the top; toggles | `Ctrl+T` | Observed |
| Find | Live name filter | `Ctrl+F`, `Esc` clears | Observed |
| Switch grouping | State view ↔ directory view | `Ctrl+S` | Observed |
| Stop / remove | First press: row text `ctrl+x again to remove`, footer `ctrl+x to confirm`; second press removes the row in one frame | `Ctrl+X`, `Ctrl+X` | Observed on a finished row; stop of a running agent TODO |
| Remove all in a group | Offered when a group header is selected (`ctrl+x to remove all`) | — | Observed as a hint only; never pressed |
| Collapse a group | Offered on a group header (`enter to collapse`) | `Enter` | Hint only |
| Resume a stopped session | Footer offers `enter to resume` on a stopped row | `Enter` | Hint only |
| Shortcut overlay | Six hints replace the footer | `?` | Observed |
| Mentions, commands | `@` to mention; `/` suggestions | — | Hint / Documented; TODO |
| Permission requests | Cannot be answered by reply; attach to answer | `→` | Documented; TODO |
| Reorder rows, external editor, jump groups, `Alt+1..9` | — | `Shift+↑/↓`, `Ctrl+G`, `Alt+↑/↓` | Documented; TODO |
| Machine-readable list | `claude agents --json [--all]`: keys `cwd`, `id`, `kind`, `name`, `pid`, `sessionId`, `startedAt`, `state` or `status` | CLI | Observed |
| CLI management | `claude rm <id>` removed finished entries; `stop`, `attach`, `logs`, `respawn` exist | CLI | `rm` Observed; rest listed in help |

Documented source for all "Documented" rows: <https://code.claude.com/docs/en/agent-view>
(the page is long; its middle part was read only through a summary).

---

## 5. Keymap

| Key | Context | Effect | Evidence |
|---|---|---|---|
| `Enter` | Input has text | Dispatch a new session | Observed |
| `Enter` | Input empty, row selected | Open / attach (`resume` on a stopped row, `collapse` on a header, `return` after "←") | Observed (finished job); hints |
| `Space` | Row selected | Toggle peek | Observed |
| `↑` / `↓` | List | Move selection | Observed |
| `Esc` | Hub | Close peek, clear input or find; quit the hub; after "←", return to the session | Observed (quit); banner text |
| `?` | Empty input | Toggle shortcut overlay | Observed |
| `!` | Empty input | Shell mode | Observed |
| `Ctrl+F` | Hub | Find by name | Observed |
| `Ctrl+S` | Hub | Switch grouping view | Observed |
| `Ctrl+R` | Row | Rename | Observed |
| `Ctrl+T` | Row | Pin / unpin | Observed |
| `Ctrl+X` twice | Row | Stop, then remove | Observed (remove) |
| `Ctrl+Z` | Attached view | Return to the hub | Observed |
| `Ctrl+C` twice | Hub | Exit | Observed |
| `←` (twice the first time) | Conversation, empty composer | Background the session and show the hub | Observed |
| `→`, `Ctrl+Enter`, `Tab`, `Alt+1..9`, `Alt+↑/↓`, `Shift+↑/↓`, `PgUp/PgDn`, `Home/End`, `Ctrl+G`, `Ctrl+J`, `Shift+Enter`, `Ctrl+Y`, `Ctrl+D` | Hub | Attach, dispatch-and-attach, browse subagents, attach by number, jump groups, reorder, paging, editor, newline, restore input, exit | Documented; TODO |

---

## 6. Status vocabulary

| Where | Values | Evidence |
|---|---|---|
| Group headers | `Pinned`, `Needs input`, `Working`, `Completed` (+ `Ready for review`) | Observed (+ Documented) |
| Directory-view state words | `Done`, `Failed` | Observed |
| `--json`, background entries (`state`) | `working`, `blocked`, `done`, `failed` | Observed |
| `--json`, interactive entries (`status`) | `idle` | Observed |
| Documented states | Working, Needs input, Idle, Completed, Failed, Stopped | Documented |
| Row glyphs | Animated six-glyph cycle while working; `✢` during `starting…`; `✻` on needs-input rows; `∙` when the process has exited (green 114 for success, red 211 for failure) | Observed |
| Counts line | `N awaiting input · N working · N completed` | Observed |

---

## 7. Notifications and attention routing

- **[Observed]** Attention is expressed by grouping (`Needs input` is the first group), by the
  counts line, by the terminal title (`N awaiting input · claude agents`), and in ordinary
  sessions by the footer hint `← N agents`.
- **[Observed]** A finished or failed job moves to `Completed` in a single frame; no flash, bell
  or badge was seen in the byte stream.
- **[Documented]** Terminal notifications when a session needs input, completes or fails; hook
  events `agent_needs_input` and `agent_completed`; the footer hint can read `← N done`.
- **TODO**: unread markers, ordering inside groups, behaviour when an agent starts needing input
  while the hub is open.

---

## 8. Animations

Measured as in `animation-research.md` (same host, same limits: writes fall on a ~100 ms grid and
single intervals carry up to ~100 ms of jitter).

| Animation | Measurement | Evidence |
|---|---|---|
| Working-row glyph | Same six glyphs and ping-pong order as the conversation indicator, in dim grey (246); loop **1.4–1.5 s** (median 1402 ms, n=7; a second estimate 1.5 s), i.e. about 120 ms per step, faster than the 2.0 s loop in a conversation | Observed |
| Rows animate in phase | All working rows show the same glyph at the same time and are updated in one write | Observed |
| Cost at N working rows | One write per ~100 ms tick regardless of N: 46 bytes with one working row, about 81 bytes with four (roughly 12 bytes per extra row); about 6.5 writes per second | Observed |
| Activity text | Replaced when the job prints a new line (only changed cells) | Observed |
| Row age | Updated about every 2 s (median 1998 ms) during the first minute | Observed |
| Row insertion, removal, regrouping, pin | One frame each (insertion 976 bytes); no slide or fade | Observed |
| Peek open / close | One frame (801 bytes) about 100 ms after the key | Observed |
| Open / return | Clear plus one full paint (883 and 2894 bytes) | Observed |
| "←" from a session | Seven writes, 3.0 kB, hub painted 0.6 s after the key; no transition effect | Observed |
| Hints | `Press ← again to background` stays 3.0 s | Observed |
| Idle | Not isolated: one pre-existing working row animated throughout, so "zero writes when nothing is working" is **TODO** | — |
| Selection movement cost, needs-input pulse, shimmer on rows, state-change flash | **TODO** (no shimmer or flash was seen on shell-job rows) | — |

Terminal modes used by the hub: alternate screen (`?1049h`), erase display, absolute cursor
addressing, mouse reporting (`?1000h ?1002h ?1003h ?1006h`), bracketed paste, focus reporting.
No synchronized-output sequences under tmux 3.6.

---

## 9. Persistence and independence from the terminal

| Question | Claude Code | Evidence |
|---|---|---|
| Who runs background work? | A per-user supervisor, `claude daemon run`, parent PID 1, plus `claude bg-pty-host` children that own each job's pseudo-terminal | Observed (process list) |
| Where does state live? | `~/.claude/daemon.status.json` (`supervisorPid`, `supervisorProcStart`, `workers`, `writtenAt`) and one directory per job under `~/.claude/jobs/<id>/` holding `state.json` | Observed |
| Does work survive closing the hub? | Shell jobs kept running and their rows were present in a second hub; entries remained in `--json` after every hub was closed | Observed |
| Do two terminals show the same entries? | Yes: the hub opened directly and the hub reached with "←" in another pane listed the same rows and counts | Observed |
| Is the environment of the launching terminal used? | No: jobs inherit the supervisor's environment, which is why the gateway was missing (§1.3) | Observed |
| Does a turn continue after "←"? | Documented yes; here it stopped for the gateway reason | Documented; not verified |
| Agents needing permission with no UI open | They wait in `Needs input`; permission dialogs need an attach | Documented; TODO |
| Idle reaping, reboot | Idle unattached sessions are stopped after about an hour and resume on attach; after a reboot working sessions show failed, later stopped | Documented (summary-derived) |

Contrast with Craft (for the design section; all **[Recommendation]** / existing Craft guarantees
from `docs/architecture`):

- Craft sessions are daemon resources from creation; there is no hand-off step and no change of
  session identity when a client leaves. Claude Code created a new session id at hand-off.
- Craft's daemon holds provider configuration, so "the client's shell had different variables" is
  not a failure mode.
- Any authorised client can attach, steer and decide approvals; approvals are durable and expire
  rather than depending on an open UI.
- Re-attach replays missed events exactly from a cursor; several hubs on different machines can
  show the same state.

---

## 10. Recommended Craft agent hub

**TODO — not written.** Direction agreed with the project owner, to be designed by the next
researcher:

- `craft` opens straight into a conversation. "←" on an empty composer detaches from the session,
  which keeps running in the daemon, and shows the hub. Selecting an entry attaches to it with
  draft and scroll position preserved. A direct command opens the hub without starting a
  conversation.
- Map onto the protocol: `session.list` (status, execution mode, attached clients) for rows;
  `session.tree` for parent/child agents; `agent.*`, `runtime.*`, `turn.*` events for live state;
  `permission.list` across sessions for the needs-input group; `process.list` for jobs;
  `client.list` for presence; `session.create` + `turn.start` for dispatch;
  `session.attach` / `session.detach`; `turn.steer`; `session.interrupt` / `session.cancel`;
  `session.fork`; `session.archive`.
- Capabilities Craft appears to lack for a hub (verified against `craft-protocol` only where
  stated): a daemon-wide event stream (`session.subscribe` requires a `session_id`, so a hub would
  poll or hold one subscription per session); a cross-session approval subscription; per-session
  unread or last-seen markers; per-session token and cost totals (usage is per turn); a
  client-driven worktree-isolated dispatch (a `git_worktree` workspace kind exists; whether
  `workspace.create` provisions one needs checking).
- Animation: reuse the primitives of `animation-research.md` §8 — one clock, all row spinners in
  phase so N running rows cost one paint per tick, age tickers second-aligned and coarsened for
  old rows, single-frame insertion and regrouping, optional flash on entering "needs input",
  reduced-motion equivalents, and a CPU budget stated per number of active rows.
- Craft's own glyphs and wording, as in `animation-research.md` §8.5.

---

## 11. Not verified

- Everything requiring a model-backed background agent (§1.3): working → needs-input transitions,
  permission prompts, replies, attach to a live agent, subagent drill-down, returning into a
  backgrounded conversation, draft and scroll restoration, completion notifications.
- Exactly when one "←" is enough: the first press showed a confirmation hint; a later single
  press backgrounded at once. Whether the confirmation is once per session or time-based is
  unknown.
- "←" while a permission prompt is open.
- Hub with zero working rows (idle writes), empty state, mouse interaction, reduced-motion
  rendering of the hub, sizes with many rows, group collapse, reorder, `Alt` shortcuts.
- The middle part of the documentation page was not read verbatim.
