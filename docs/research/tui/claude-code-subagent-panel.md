# Claude Code subagent panel: `main`, agent rows, navigation and attach

- Status: **complete** for the owner's question (how `main` and general-purpose agents are shown below
  the prompt, how Down and Enter work, whether the panel stays while attached, how to get back to
  `main` and between agents). Not observed: nested `(+N)` rows, a failed agent, `f`, foreground
  agents (section 6).
- Date: 2026-12-03
- Subject: Claude Code **2.1.335**, model `claude-sonnet-5` through the local gateway
  (`ANTHROPIC_BASE_URL=http://127.0.0.1:18765`). No fallback model was needed.
- Related: `claude-code-subagents.md` (rows A22 to A27, B6 to B14), `../../tui/claude-code-parity.md`
  (§2.5, §2.8, WP11), `../../tui/agent-hub-research.md`.
- Evidence labels follow `docs/research/README.md`: **Observed** (capture name, `panel-NN` under
  `captures/subagents/`, each with `.txt` plain and `.ansi` colour), **Documented**, **Inferred**.

## 1. Method and isolation

Everything ran in one private area, `$HOME/.cache/craft-ux-panel`: its own `CLAUDE_CONFIG_DIR`, a
throwaway git repository as the only trusted path, a pre-approval of `Bash(sleep *)` and
`Bash(echo *)` only, its own tmux socket (`tmux -S <area>/tmux.sock`, never the default server), and
`CLAUDE_CODE_TMPDIR` inside the area. The process environment was rebuilt with `env -i` (`HOME`,
`PATH`, `USER`, `LANG`, `TERM=xterm-256color`, `COLORTERM=truecolor` plus the five gateway
variables); no `CLAUDE*` variable of the research harness leaked in. No permission-skipping flag was
used. The launch was not refused by the classifier. The session started in auto mode; it was
switched to manual with Shift+Tab (auto mode does not work through the gateway, see
`docs/development/lessons-learned.md` §4.2). No existing Claude Code session, hub or tmux server was
touched; the private tmux server was killed at the end.

Run 1: 120x40, prompt `craft-ux-probe: spawn 3 general-purpose agents in the background, in
parallel. Each one must run the Bash command "sleep 240" and then reply DONE...` (captures 00 to 29).
Run 2: the same prompt at 80x24 in the same session (captures 30 to 43), used for `x` (stop),
`Ctrl+X Ctrl+K` and the stopped rows.

## 2. The panel (idle and focused)

### 2.1 Layout (Observed: `panel-03-idle-panel`, 120 columns)

```text
│ ● Agent(Sleep then reply DONE)  ...                (transcript above)
│ ✻ Waiting for 3 background agents to finish
────────────────────────────────────────────────────────────────────  (rule, colour 244)
❯ <composer>
────────────────────────────────────────────────────────────────────  (rule, colour 244)
  ⏸ manual mode on · 5 background tasks · ↓ to manage                 (footer line)
                                                                      (blank line)
  ● main
  ◯ general-purpose  Waiting for sleep command                36s · ↓ 11.1k tokens
  ◯ general-purpose  Sleep then reply DONE                    29s · ↓ 11.2k tokens
  ◯ general-purpose  Sleep then reply DONE                    20s · ↓ 9.9k tokens
```

- **Observed** (03): the panel is the last block of the screen, below the lower rule of the
  composer. It is a footer line, one blank line, a `main` row, then one row per agent. There is no
  heading and no border.
- **Observed** (02): the panel appears as soon as the first agent starts, while the main turn is
  still running (footer then reads `manual mode on · esc to interrupt · ↓ to manage`, a single row
  `◯ general-purpose  Sleep then reply DONE   5s`, no tokens yet). It appeared before the other two
  agents were launched and grew row by row.
- **Observed** (03): the footer line **is** the mode line: `⏸ manual mode on · <N background tasks> ·
  ↓ to manage`. The `N background tasks` segment is cyan (colour 44); the rest is grey 246. There is
  no `← N agents` segment, because it is the hub hint (sessions needing attention) and no other
  session needed attention here. (Matches B9.)
- **Observed** (03): `5 background tasks` for 3 agents is 3 agents plus 2 shells (each agent ran a
  `sleep`). Later the label names the kinds when no agent runs: `3 shells, 1 monitor` (19),
  `1 monitor` (20-1). With agents running it is the plain total.
- **Observed** (03): row order is spawn order, oldest first; the order did not change when the
  activity text changed (04 to 11).

### 2.2 Row format (Observed: 03, 04, 31)

```text
  ◯ <type>  <activity text, left>                              <elapsed> · ↓ <tokens> tokens
  ◯ <type>  waiting on 1 shell · <description> · since 6:29 AM
  ◯ <type>  waiting on 1 shell, 1 monitor · <description> · since 6:29 AM
```

- Two spaces indent, glyph, space, type, two spaces, activity. Counters are right-aligned to the
  last column (`36s · ↓ 11.1k tokens`, `1m 0s · ↓ 15.0k tokens`, `4m 52s`). The type column is
  padded to the longest type. Elapsed uses `Xs`, `Xm Ys` (no zero padding: `1m 0s`).
- The activity cell starts as the delegation **description** (`Sleep then reply DONE`) and becomes a
  model-written present-participle line once the agent has done something (`Waiting for sleep
  command`, `Running sleep command`) (03, 04). When the agent's turn ended and it still owns
  background work, the cell becomes the structured text `waiting on <n> shell(s)[, <m> monitor(s)] ·
  <description> · since <clock time>` and the counters are **not** shown (04, 06). `since` is the
  wall-clock time the wait began, in 12-hour local format.
- **Observed** (30): at 80 columns the activity is cut with `…` (`... · since 6:39…`) and the counters
  of working rows still align right. The footer drops hints that do not fit (`enter to view · x to
  stop` without the `ctrl+x ctrl+k` part, 31).
- **Observed** (all): a finished agent contributes no `done` word and no result text to its row
  (see 4).

### 2.3 Colours (Observed: ANSI of 03, 05, 06, 11, 35)

| Element | SGR |
|---|---|
| Rules above and below the composer, detached view | `38;5;244` |
| Footer line text | `38;5;246` |
| `N background tasks` | `38;5;44` (cyan); `7` (reverse) while it is the focused pill (04) |
| `main` row, idle | bold (`1`), default foreground; glyph `●` |
| Agent row, idle | all spans `38;5;246` except the counters, which are 246 too (03) |
| Selected row marker `❯` | `38;5;153` (light blue) |
| Selected `main` row | `❯`, glyph and text all bold 153 (05) |
| Selected agent row | `❯`, glyph, type and activity 153; the right-hand counters keep the default colour (06) |
| Viewed row, not selected | bold, default foreground (16, after Esc); **not green** in 2.1.335 |
| Viewed row, selected | bold 153 for glyph, type and activity (11) |
| `main` while an agent is viewed | `◯ main`, 246 |
| Stopped row glyph | `◯` in `38;5;211` (pink); text 246, or 153 when selected (35) |

(B8 recorded the viewed marker as green 114 in an earlier build or theme; here it is bold default.)

### 2.4 Glyphs

`●` U+25CF (viewed or `main` while viewing it), `◯` U+25EF (every other row, including a stopped
one, which only changes colour), `❯` U+276F (selection), `⏸` U+23F8 (manual mode), `↓` U+2193,
`·` U+00B7, `…`. No spinner and no animation in the rows; only the digits change (B6 to B8).

## 3. Keys on the panel

### 3.1 Down from the prompt, and Up (Observed: 04 to 09)

With `N background tasks` present, the sequence from the empty composer was:

| Press | Focus | Footer line text |
|---|---|---|
| Down 1 (04) | the `N background tasks` pill (reverse video) | `... · 5 background tasks · enter to view tasks` |
| Down 2 (05) | `❯ ● main` | `↑/↓ to select` |
| Down 3 (06) | `❯ ◯ <agent 1>` | `enter to view · x to stop · ctrl+x ctrl+k to stop all agents` |
| Down 4, 5 (07, 08) | agent 2, agent 3 | same |
| Down 6 (09) | stays on agent 3; **no wrap** | same |

- **Observed** (06): while a row is focused the footer line is **replaced** by the hint (the mode
  text and the task count disappear); the rows move up by nothing, the blank line stays.
- **Observed** (10 and 12): Up walks back the same way. From `main`, Up goes to the pill.
- **Observed** (21, 22, 23): when no task is running (only a viewed finished row remains) there is
  no pill; Down goes straight to `main` (hint `↑/↓ to select · enter to view`) and Down again to
  the viewed row (hint `↑/↓ to select`).
- **Observed** (05): the hint on `main` while `main` is viewed is `↑/↓ to select`; while an agent is
  viewed it is `↑/↓ to select · enter to view` (12).
- **Observed** (16): `Esc` with the panel focused returns the focus to the composer without
  leaving the viewed agent.

### 3.2 Enter on an agent row (Observed: 10, 11)

```text
 ... (the agent's transcript replaces the main transcript) ...
› From main
❯ Run the Bash command sleep 240, then reply exactly DONE. Do not perform any other work.

  Thought for 1m 0s, ran 2 shell commands · 1 failed

● Monitor(Wait for requested command to finish)
  ⎿  Monitor started · task bm1v6k8gh · timeout 5m
● DONE
                                                                       (blank rows)
──────────────────────────────────────────────────────────  Sleep then reply DONE ─
❯ Message @general-purpose…
────────────────────────────────────────────────────────────────────────────────────
  ↑/↓ to select · ctrl+x ctrl+k to stop all agents

  ◯ main
❯ ● general-purpose  waiting on 1 shell, 1 monitor · Sleep then reply DONE · since 6:29 AM
  ◯ general-purpose  waiting on 1 shell · Sleep then reply DONE · since 6:29 AM
  ◯ general-purpose  waiting on 1 shell · Sleep then reply DONE · since 6:29 AM
```

- **Observed** (11): **the panel stays at the bottom**, unchanged in structure. `main` becomes a
  grey `◯ main`; the viewed agent gets `●` and bold; the focus **stays on the panel** on the row
  just opened (`❯`).
- **Observed** (11): the viewed agent's header is in the **upper rule of the composer**: the rule
  turns teal (`38;5;37`, both rules) and carries a right-aligned chip, black text (`38;5;16`) on a
  teal background (`48;5;37`), ` <description> `, then one `─`. There is no breadcrumb and no
  "back" hint. The composer placeholder is `Message @general-purpose…` (dim).
- **Observed** (11): the transcript starts with `› From main` and the delegation prompt (the
  `›` marks text that came from another agent), then the agent's own tool groups and replies.
- **Observed** (16): the footer shows `esc to stop` (not `esc to interrupt`) while an agent runs in
  the viewed transcript (`⏸ manual mode on · 3 shells, 1 monitor · esc to stop · ↓ to manage`).
  Documented (A24): `Esc` in the agent's transcript, with the prompt focused, interrupts that
  agent's turn. Not pressed here (it would have stopped the agent).

### 3.3 Back to `main` (Observed: 12, 13, 42, 43)

1. From the attached view with the panel focused, **Up** moves to `main` (`❯ ◯ main`, hint
   `↑/↓ to select · enter to view`).
2. **Enter** on `main` shows the main transcript again. The panel stays and the focus **stays on
   `❯ ● main`** (13). The hint is `↑/↓ to select`.
3. If the panel does not have focus: Down from the composer first enters the panel (pill first when
   tasks exist, 04), as in 3.1.
4. `Esc` with the panel focused returns to the composer and does not change the view (16, 43).
5. **Left** on an empty composer in the attached view does nothing here (25). (It is the hub key on
   `main`; the footer of `main` shows `← for agents` on the very first screen, 00.)
6. `/back` was not tried; no key hint in the footer ever mentions `main` by name.

### 3.4 Agent to agent (Observed: 14, 15)

With the panel focused in agent 1's view, **Down** then **Enter** switches straight to agent 2: no
detour through `main`. The panel stays, the viewed marker moves (`● ` on agent 2, `◯` on agent 1
and `main`), the focus stays on the panel. This is possible because Enter does not move the focus
out of the panel (3.2).

### 3.5 Typing into an agent (Observed: 16 to 19)

After `Esc`, `craft-ux-probe: reply OK` was typed in agent 2's view (the composer title was the
agent's) and sent: the line appears in that agent's transcript as `❯ craft-ux-probe: reply OK`,
the agent answers (`● OK`), its row switches to a working row with counters (`Sleep then reply DONE
4m 17s · ↓ 11.9k tokens`), and a spinner line `✢ Grooving… (1s · ↑ 11.9k tokens)` runs in that
view. The main transcript was not changed. When the agent's own background command ended the agent
woke itself (`● Background command "Wait four minutes" completed (exit code 0)`).

### 3.6 Stop (Observed: 33 to 38, 24)

- `x` on a **running agent row** stops it **at once, with no confirmation** (34). The row stays and
  reads `◯ general-purpose  Sleep then reply DONE   stopped · 1m 57s · ↓ 11.8k tokens`: the
  description, three spaces, then `stopped · <elapsed> · <tokens>` (left-aligned, not right-aligned;
  glyph colour 211). The hint on that row becomes `enter to view · x to clear`.
- `x` on the stopped row clears it; the focus moves to the row above (36).
- `x` on the **viewed** row or on `main` does not stop anything: the letter is typed into the
  composer and the focus returns to it (24; Documented in A24). It was tried on the viewed row only.
- `Ctrl+X Ctrl+K` (stop all) asks first: a line above the lower composer rule reads `Press ctrl+x
  ctrl+k again to stop background agents` (37, centred, grey); the second press stops every agent
  (38: both rows `stopped`). The main transcript then says `● Two background agents were stopped.`
  (42).
- A non-viewed stopped row left the panel **before** the next capture, 20 s later (39); the viewed
  stopped row stayed as long as it was viewed (39 to 41, 60 s). The stop time was not captured to
  the second, so the exact retention (documented 30 s, A25) is not confirmed.
- With only a stopped row left and `main` in view the footer reads `? for shortcuts · ↓ to resume
  subagent` (43): a stopped agent can be resumed by opening it and messaging it.

## 4. Finished agents (Observed: 19 to 23, 29)

- A finished agent's row disappears from the panel within a few seconds (the row was still there,
  showing its last activity `DONE`, in 19 and gone in 20-1, about 10 s later); it is **not**
  replaced by a `done` row. The exception is the viewed agent: its row stays, with frozen counters
  (`Sleep then reply DONE   5m 18s · ↓ 14.2k tokens`), no state word, for as long as it is viewed
  (21: 60 s later it was still there).
- The footer then carries `/tasks to see subagents` after the task count
  (`manual mode on · 1 monitor · /tasks to see subagents · ↓ to manage`, 20-1). It lasted about
  30 s per finish (present at 20-2, absent at 20-3, back after the third agent finished at 20-4,
  gone at 21), and is replaced by `? for shortcuts` when nothing is running.
- Once every agent had finished and `main` was viewed, the panel and the pill were gone entirely;
  only `? for shortcuts` remained (29). The main transcript ends with `● Agent "Sleep then reply
  DONE" finished · 5m 18s` and the parent's summary (29).
- **Observed** (19): the parent prompted the agent from outside the user's view (`› From main`,
  `You have completed the required sleep. Reply exactly DONE now`), visible in the agent's
  transcript only.

## 5. `/tasks` (Observed: 26 to 28)

```text
▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔
  Background

    Completed
  ❯ ✔ Sleep then reply DONE   done · Sonnet 5

      Earlier in this session (2)

  ↑/↓ to navigate · Enter to view · Esc to close
```

The dialog opens in place of the lower screen (a `▔` top border, no side borders). After the agents
finished, finished agents appear under `Completed` as `✔ <description>   done · <model>` and the
older ones under a collapsed `Earlier in this session (N)` (Enter shows it; footer then `Enter to
show`). `Esc` closes it and leaves the attached view as it was (28).

## 6. Not observed, and why

| Item | Why |
|---|---|
| `(+N)` tree and the sibling view of a nested row (A26) | Agents were asked not to spawn agents; none had children. |
| Failed agent row and the 30 s failure retention (A25) | No agent failed; the stop case (3.6) is the closest. |
| `f` (foreground), the foreground agent view | Not pressed; agents were already running in the background. |
| `Esc` inside an agent view with the composer focused | It interrupts the agent (A24); not pressed. |
| `Left` on `main` (hub) | Would background the private session; not pressed. |
| `/back`, `Ctrl+O` on the panel | Not tried. |
| More than five agents (`↓ N more`) | Three agents were spawned (B6 already records five visible). |
| `x` on `main` | Only the viewed-row case was tried (3.6). |

## 7. Comparison with the documented rows

| Row | Documented | Observed here |
|---|---|---|
| A23 | Panel below the prompt, one row for the main session and one per agent | Confirmed; footer line, blank line, then rows (03) |
| A24 | Up/Down move, Enter opens the transcript, `x` stops, Esc returns to the prompt | Confirmed. Added: pill is the first Down stop, no wrap, Enter keeps the focus on the panel, `x` stops at once with no confirmation, `x` on a viewed or `main` row types a letter, `Ctrl+X Ctrl+K` needs a second press |
| A25 | Success: row removed at once, `/tasks to see subagents` for 30 s; failed or stopped: row kept 30 s | Success confirmed (removal within seconds, hint about 30 s). Stopped row: format `stopped · elapsed · tokens`, kept less than 20 s when not viewed |
| A26 | `(+N)` tree with a path back to `main` | Not exercised. The path back to `main` is the `main` row of the always-present panel (3.3) |
| B6 to B8 | Rows and colours | Confirmed; viewed `●` is bold default, not green, in 2.1.335 |

## 8. Comparison with the craft TUI (this branch)

Code: `crates/craft-tui/src/screens/subagents/mod.rs` (rows, pill, keys),
`state/subagents.rs`, `dispatch/subagents.rs`, `commands/subagents.rs`; snapshots
`testing/snapshots/*subagent_snapshots__panel_three_{80x24,120x40}.snap`.

| Aspect | Claude Code 2.1.335 | craft |
|---|---|---|
| Footer line | the mode line itself carries `N background tasks · ↓ to manage` (one line), blank line, rows last | a separate pill line under the composer, rows, then the status row at the very bottom; no blank line (snapshots) |
| Focus hint | replaces the footer line: `enter to view · x to stop · ctrl+x ctrl+k to stop all agents` | the pill line keeps its text and appends `↑/↓ to select · enter to view · x to stop · f to foreground · esc to return` |
| After Enter on a row | the focus **stays** on the panel (`view_child` sets `PanelFocus::None` in craft) | the focus goes back to the composer; switching agents needs Down from the composer again, through the pill |
| `main` row focus | `Enter` returns, focus stays; hint `↑/↓ to select` | `Enter` returns via `ClientAction::Back` and the focus leaves the panel |
| Selection colour | `❯` and the whole row light blue 153 | `❯` accent only |
| Viewed row | bold default | green bold `●` (`theme.ok`) |
| Viewed header | teal rule with a right-aligned black-on-teal chip with the description | text in the composer hint line, rule unchanged |
| `x` on a running agent | stops immediately, row becomes `stopped · elapsed · tokens` | `ConfirmStop` asks first; row `stopped · <title>` with the clock on the right |
| `x` on `main` or the viewed row | types the letter | ignored on `main`; stops the viewed child |
| Stop all | `Ctrl+X Ctrl+K`, second press to confirm | no binding |
| Blocked row | `waiting on N shell(s), M monitor(s) · <description> · since <time>` | `waiting on N agents · <title>` only; no shells, monitors or `since` |
| Finished row | removed after a few seconds, no word; viewed row keeps counters without `done` | removed at once, viewed row shows `done · <title>` |
| Activity text | model-written present participle, starts as the description | always the delegation description (parity doc follow-up) |
| Pill label | names kinds when no agent runs (`3 shells, 1 monitor`) | always `N background tasks` |
| After finish | `/tasks to see subagents` for about 30 s | not present |
| Stopped agent hint | `↓ to resume subagent` | not present |
| Wrap at the last row | none | none (same) |
| `Esc` with the panel focused | back to the composer, view unchanged | same (`subagents:escape`) |
| Hub hint `← N agents` | in the same line when other sessions need attention | same line (`pill_line`) |

## 9. Prioritised gap list for craft

1. **P1, navigation.** Keep the panel focus after Enter on a row (including `main`), so that
   Down+Enter switches agents and Up+Enter returns to `main` without going through the composer
   and the pill. Change `view_child` / the `subagents:open` handlers; add a test that Down, Enter,
   Down, Enter switches twice.
2. **P1, stop semantics.** `x` stops a running agent at once (no confirmation dialog); on `main` or
   the viewed row it types the letter and returns the focus. Add `Ctrl+X Ctrl+K` with the
   `Press ctrl+x ctrl+k again to stop background agents` confirmation. Stopped row format
   `<description>   stopped · <elapsed> · <tokens>`, pink glyph, `x to clear`, `↓ to resume subagent`.
3. **P2, layout.** Put the pill in the mode/status line, add the blank line, replace the footer
   text with the focus hint (without `f`, `esc`), and show `/tasks to see subagents` for 30 s after
   a successful finish.
4. **P2, blocked row text.** `waiting on N shell(s)[, M monitor(s)] · <description> · since <time>`
   (needs processes in `AgentNode`, already a daemon follow-up) and the model-written activity text.
5. **P2, colours.** Selected row 153, viewed row bold default (not green), stopped glyph 211, rule
   and header chip teal 37 / 16 on 37 while an agent is viewed.
6. **P3, details.** Pill kind names (`3 shells, 1 monitor`); finished viewed row without the `done`
   word; `esc to stop` footer in an agent view; `Completed` group in `/tasks`.
7. **Verify later** (not observed here): `(+N)` sibling view and path back to `main`, failed rows,
   `f`.
