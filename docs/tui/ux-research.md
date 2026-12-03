# Craft TUI — UX research (PRD 07, Phase 1)

- Status: research complete for Phase 1; input to the TUI design and to ADR 0013
- Date: 2026-12-01
- Scope: hands-on study of the Claude Code terminal UI through tmux, official documentation
  research, Rust ecosystem evaluation, and a mapping onto what Craft's protocol exposes today
- Related: `prds/07-tui-implementation.md` §2–§5, §8; `prds/06-tui-architecture.md`;
  `docs/adr/0013-tui-ux-dependencies-and-tmux.md`; `docs/api/{protocol,events,sdk}.md`

Every finding carries one of three labels:

| Label | Meaning |
|---|---|
| **[Observed]** | Seen in a tmux pane during this study. Evidence is a file under `docs/tui/research-captures/`. |
| **[Documented]** | Stated by official documentation only (URL given). Not exercised here. |
| **[Recommendation]** | A design proposal for Craft. Not a statement about Claude Code. |

Section 16 lists what could not be verified. Nothing in this document is inferred from screenshots
or from memory of older versions.

The numbering of the sixteen sections below follows PRD 07 §2.4 exactly.

---

## 1. Research environment and exact launch command

### 1.1 Launch command

Claude Code was started with exactly this command, typed into a shell inside a tmux pane (no
variable omitted, no flag added, nothing substituted):

```bash
ANTHROPIC_BASE_URL=http://127.0.0.1:18765 \
ANTHROPIC_AUTH_TOKEN=unused \
ANTHROPIC_SMALL_FAST_MODEL=gpt-6-luna \
CLAUDE_CODE_AUTO_COMPACT_WINDOW=1050000 \
CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 \
CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK=1 \
claude --model gpt-6-luna
```

The endpoint was checked first (`curl http://127.0.0.1:18765/v1/models` returned a model list) and
was never changed. The `/status` dialog confirmed the session used it
(`Anthropic base URL: http://127.0.0.1:18765`, `Model: gpt-6-luna`,
capture `25-status-dialog.txt`).

### 1.2 Isolation

| Concern | What was done |
|---|---|
| tmux | A dedicated server on its own socket: every command was `tmux -L craft-ux ...`. The default server was never addressed. The server was destroyed with `tmux -L craft-ux kill-server` at the end. |
| Working directory | Claude Code only ever ran in `/root/.cache/craft-ux-research/sandbox`, a throwaway git repository (Python and JavaScript files, a README, a Makefile, three commits, branches `main` and `feature/shout`). |
| Parent environment | The tmux server was started with the parent agent harness's `CLAUDE*` variables removed (`env -u ...`), so the process under study saw the environment of an ordinary interactive shell. A first launch that still had those variables was aborted with Ctrl-C at the first onboarding screen before any choice was made. |
| Permissions | No permission-skipping flag. Only sandbox paths were approved. "Always allow" was exercised once, for `make test` inside the sandbox. Destructive stand-in (`rm scratch.txt`, a file the agent had just created) was denied. |

### 1.3 Windows used (PRD 07 §2.3)

| tmux window | Purpose |
|---|---|
| `claude` | Main Claude Code session (120x40, resized to 80x24, 60x20, 160x50) |
| `shell` | Environment checks |
| `render` | Second Claude Code session for size experiments, concurrency and exit/resume |
| `notes` | Scratch shell |

A separate throwaway session `probe` on the same socket was used to verify tmux commands and
format variables (§13.4).

### 1.4 Things that influence what was displayed

**[Observed]** The process loads the user's own Claude Code configuration from `~/.claude`. That
configuration was not edited, but it changes what appears on screen. Stock behaviour and
customisation were separated as follows:

| Seen on screen | Origin |
|---|---|
| Extra text inside the spinner parentheses on some turns (a hook status message with a `1/2` counter) | User customisation: `SessionStart`/`UserPromptSubmit` hooks of an installed plugin. The stock spinner shows only elapsed time and tokens. |
| One extra row above the built-in footer in the second session (capture `50-welcome-80x24.txt`) | User customisation: a `statusLine` command. It printed nothing in the first session, so the footer captured there is stock. |
| Many entries in the `/` list with a `plugin:` prefix or a `(user)` suffix | User-installed skills and plugins. They are elided from saved captures. |
| `← 3 agents` / `← 2 agents` in the footer | Stock indicator, but the count reflects the user's other background sessions. That view was deliberately not opened. |

### 1.5 Side effects of the mandated launch (disclosure)

**[Observed]** The interactive first-run flow persists state. These writes were made by Claude Code
itself, not by the researcher, and could not be avoided with the exact command:

- The theme picker wrote `theme: dark` to `~/.claude/settings.json` (the pre-selected default was
  accepted unchanged) and the onboarding flag was set in `~/.claude.json`.
- Trust for the sandbox directory was recorded in `~/.claude.json`.
- Session transcripts for the sandbox project and one plan file (`~/.claude/plans/<name>.md`) were
  written to Claude Code's own state directory.
- Choosing "don't ask again" wrote `Bash(make test *)` to the sandbox's
  `.claude/settings.local.json` (inside the sandbox).

### 1.6 Endpoint behaviour that limited the study

**[Observed]** Two features depend on server-side support that the local gateway does not provide.
Both were recorded rather than worked around:

- Auto mode's safety classifier: a dialog explained that the check "runs on the server" and "isn't
  getting through" (capture `09-auto-mode-classifier-unavailable.txt`). Auto mode stayed selected
  but every action needing the check produced a manual prompt.
- `/compact`: failed twice with `Error during compaction: summarization produced empty response`
  (capture `49-compact-error.txt`). The successful compaction UI is therefore unverified.

---

## 2. Claude Code version, if discoverable

**[Observed]** `claude --version` printed `2.1.333 (Claude Code)`. The welcome header and the
`/status` dialog show the same version. Binary path: `/root/.local/bin/claude`.

**[Observed]** The session ran the classic (inline) renderer: tmux reported `alternate_on=0` for
the pane at all times. **[Documented]** A fullscreen renderer on the alternate screen exists and is
the default for accounts first seen on or after 2026-05-06
(<https://code.claude.com/docs/en/fullscreen>). It was not exercised (§16).

---

## 3. Terminal emulator and terminal dimensions

**[Observed]** There was no outer terminal emulator. Claude Code ran in tmux panes driven by
`send-keys` and read with `capture-pane`. For almost all of the study no tmux client was attached;
one client was attached through a pseudo-terminal for the detach test (§13.2).

| Property | Value |
|---|---|
| `TERM` inside panes | `tmux-256color` (tmux `default-terminal`) |
| `COLORTERM` | `truecolor` (inherited from the launching shell) |
| `tput colors` | 256 |
| Locale | `C.UTF-8` |
| Colour depth actually emitted | 256-colour SGR (`38;5;N`) plus a few 16-colour codes; no 24-bit sequences were seen |

Sizes exercised with `tmux new-session -x/-y` and `resize-window -x/-y`:

| Size | What was captured |
|---|---|
| 120x40 | Baseline for every component |
| 80x24 | Reflow of an existing conversation, fresh welcome screen |
| 60x20 | Welcome header, `/` list, shortcut panel, edit permission prompt, rejected edit |
| 160x50 | Long assistant message and collapsed tool output |
| 40x12 | Extra probe of the header and footer below the PRD minimum |

---

## 4. tmux version

**[Observed]** `tmux 3.6` at `/usr/bin/tmux`. Server options at start: `mouse off`,
`escape-time 10`, `extended-keys off`, `default-terminal tmux-256color`. `extended-keys` was later
switched to `on` on the research server only, to test Shift+Enter (§11.2).

---

## 5. Screens and components investigated

### 5.1 Coverage of PRD 07 §2.2

| Area | Result | Not verifiable here |
|---|---|---|
| A. Overall layout | Observed: first run, trust dialog, welcome, header, transcript, composer, footer, warnings, resize at five sizes | Fullscreen (alternate-screen) renderer |
| B. Input composer | Observed: single and multi-line, three newline methods, cursor and word movement, kill/yank/undo, history, reverse search, queueing, `/` and `@` completion, paste, stash, growth | Prompt suggestions (ghost text), vim mode, external editor, image paste |
| C. Conversation rendering | Observed: headings, emphasis, inline code, fenced code in five languages, table, lists, blockquote, link, rule, long output, transcript view | Smooth token-by-token streaming (this endpoint delivered text in large blocks), in-app scrolling |
| D. Tool execution | Observed: read, write, edit with diff, shell, search, git, failure, long-running, background, several tools in a turn, collapsed and expanded output | Ctrl+B backgrounding of a running command (hint seen, key not pressed) |
| E. Permissions | Observed: six prompt variants, defaults, arrow and digit keys, amend, always-allow, deny, cancel, mode cycle, plan approval | The classifier-driven auto mode, bypass mode |
| F. Commands and navigation | Observed: `/` list, `/help`, `/model`, `/status`, `/config`, `/permissions`, `/resume`, `/clear`, `/compact` (error), `/agents`, `/tasks`, `/context`, `/diff`, `/theme`, `/btw`, `/exit`, rewind menu | Successful `/compact`, actually resuming or rewinding |
| G. Agents and tasks | Observed: two parallel subagents, agent switcher, agent transcript, subagent permission prompt, background shell, task list and detail, completion notices | Nested subagents, agent teams |
| H. Status and context | Observed: footer in every state, spinner statistics, `/context`, custom status-line row | Context-limit warnings, successful compaction markers |
| I. tmux | Observed: launch inside tmux, resize, two concurrent sessions, attach and detach of a real client, tmux-aware hints, title, extended keys | Mouse (only mode flags could be read), clipboard, focus events |

### 5.2 Capture index

All files are in `docs/tui/research-captures/`. Files ending in `.ansi` contain raw escape
sequences. Provenance: most files were written directly by `tmux capture-pane`; files 03, 19, 23,
24, 25, 27, 29, 35, 49, 50, 51 and 53 were assembled from pane captures recorded during the
session, with `===` separator lines added, because the first save used a wrong line range. Logo
art, user-installed skill rows, session identifiers and generated file names are replaced by
bracketed placeholders.

| File | Shows |
|---|---|
| `01-onboarding-theme-picker.txt` | First-run theme picker with live diff preview |
| `02-trust-dialog.txt` | Workspace trust dialog, safe default |
| `03-welcome-120x40.txt`, `50-welcome-80x24.txt`, `51-welcome-60x20.txt` | Welcome screen at four widths |
| `04-shortcuts-panel.txt`, `42-shortcuts-60x20.txt` | `?` shortcut panel, wide and narrow |
| `05-slash-suggestions.txt`, `41-slash-60x20.txt` | `/` suggestion list, wide and narrow |
| `06-first-exchange.txt` | User message, assistant message, turn summary line |
| `07-markdown-rendering.txt`, `.ansi` | Markdown showcase |
| `08-tool-group-running.txt`, `11-bash-tool-collapsed.txt` | Collapsed activity group, collapsed shell output |
| `12-transcript-view-ctrl-o.txt` | Detailed transcript view |
| `09-auto-mode-classifier-unavailable.txt` | Full-width warning dialog |
| `10`, `13` (`.txt`, `.ansi`), `14`, `15`, `18`, `32`, `33`, `43`, `46` | Permission prompt variants |
| `16-edit-write-bash-results.txt`, `17-bash-failure.txt` | Completed edit, write, shell; failed shell |
| `19-deny-with-comment.txt`, `44-permission-esc-cancel-60x20.txt` | Deny with comment; cancel with Esc |
| `20-bash-long-running.txt` | Live output of a running command |
| `21-queued-input.txt`, `22-interrupt-then-queued-sent.txt` | Queued messages; interrupt |
| `23`–`29`, `35`, `52`, `53` | Dialogs: help, model, status, config, permissions, context, resume, tasks, diff |
| `30`, `31` | Background shell lifecycle and detail view |
| `34`, `36` | Subagent lifecycle and agent transcript view |
| `40-resize-80x24.txt`, `45-long-output-160x50.txt` | Reflow after resize; long output at 160 columns |
| `47-plan-approval-dialog.txt`, `48-rewind-menu.txt`, `49-compact-error.txt` | Plan approval, rewind menu, compaction error |

---

## 6. Observed interaction patterns

These are the structural habits of the interface. Sections 8–13 give the detail.

1. **[Observed]** *One column, bottom-anchored.* The screen is a single transcript column with the
   composer and a one- or two-row footer at the bottom. There is no sidebar and no persistent
   panel. The header is printed once at the top of the transcript and scrolls away.
2. **[Observed]** *The composer region is the only modal surface.* Permission prompts, the model
   picker, settings, help, resume, tasks and the plan approval all replace the composer between
   the same two horizontal rules. The transcript above stays visible. Only `/diff` and `/btw` draw
   an extra block above the composer and leave the composer usable.
3. **[Observed]** *Every dialog states its keys in its last row* (for example
   `←/→ to switch · Esc to close`) and leaves a one-line trace in the transcript when it closes
   (`⎿  Help dialog dismissed`, `⎿  Kept model as gpt-6-luna`, `⎿  Resume cancelled`).
4. **[Observed]** *Progressive disclosure with one key.* Collapsed lines end with
   `(ctrl+o to expand)`. Ctrl+O switches the whole transcript to a detailed view and back; there is
   no per-item expand key in the classic renderer.
5. **[Observed]** *Transient hints share the footer.* Short-lived hints appear right-aligned in the
   footer row or on the row below it (`esc again to clear`, `draft stashed`,
   `ctrl+y to paste deleted text`, `paste again to expand`, `Press Ctrl-C again to exit`).
6. **[Observed]** *Typing never blocks.* While a turn runs the composer accepts input; Enter queues
   the message, Up pulls queued messages back for editing, Esc interrupts.
7. **[Observed]** *Leading characters switch the composer's meaning.* `/` opens commands, `@`
   opens file and agent references, `!` turns the composer into a shell prompt (glyph and rule
   colour change), `?` on an empty composer toggles the shortcut panel.
8. **[Observed]** *Safe defaults differ by risk.* The trust dialog and prompts caused by a missing
   safety check default to "No"; ordinary edit and shell prompts default to "Yes".
9. **[Observed]** *Background work is surfaced in three places:* an inline line in the transcript,
   a counter in the footer (`1 shell`, `/tasks to see subagents`), and a notice when it ends
   (`● Background command "…" completed (exit code 0)`), which also starts a new model turn.

---

## 7. Keyboard shortcuts

"O" means pressed and observed in this study; "D" means documented only
(<https://code.claude.com/docs/en/interactive-mode>) or seen only as an on-screen hint.

| Key | Context | Effect | Evidence |
|---|---|---|---|
| Enter | Composer | Submit; while a turn runs, queue the message | O |
| `\` then Enter | Composer | Insert newline | O |
| Ctrl+J | Composer | Insert newline | O |
| Alt+Enter | Composer | Insert newline | O |
| Shift+Enter | Composer, tmux `extended-keys off` | Submits (indistinguishable from Enter) | O |
| Shift+Enter | Composer, tmux `extended-keys on` | Insert newline | O |
| Left / Right, Home / End | Composer | Character and line movement | O |
| Ctrl+A / Ctrl+E | Composer | Start / end of line | O |
| Alt+B / Alt+F, Ctrl+Left / Ctrl+Right | Composer | Word movement | O |
| Backspace / Delete | Composer | Delete before / under cursor | O |
| Ctrl+W | Composer | Delete previous word (to kill ring) | O |
| Ctrl+K / Ctrl+U | Composer | Kill to end / start of line | O |
| Ctrl+Y | Composer | Yank; consecutive kills were yanked together | O |
| Ctrl+_ | Composer | Undo | O |
| Alt+D | Composer | Delete next word | D (no visible effect at end of line) |
| Up / Down | Composer | Move within a multi-line draft, then walk history; rule shows `History 26/26` | O |
| Up | Composer while messages are queued | Pull queued messages back into the composer | O |
| Ctrl+R | Composer | Reverse history search; footer shows `search prompts: <query>` | O |
| Tab | `/` or `@` list | Accept the highlighted suggestion | O |
| Esc | `/` or `@` list | Close the list, keep the text | O |
| Esc, Esc | Composer with text | Clear the draft; first Esc shows `esc again to clear` | O |
| Esc, Esc | Empty composer | Open the rewind menu | O |
| Esc | Turn running | Interrupt; queued messages are sent next | O |
| Esc | Turn running, nothing produced yet | Interrupt and put the prompt back into the composer | O |
| Esc | Any dialog or permission prompt | Close / cancel (a cancelled prompt stops the turn) | O |
| Ctrl+C | Composer with text | Clear the draft | O |
| Ctrl+C | Empty composer | `Press Ctrl-C again to exit`; second press exits | O (first press) |
| Ctrl+D, Ctrl+D | Empty composer | `Press Ctrl-D again to exit`, then exit | O |
| Shift+Tab | Composer | Cycle permission mode | O |
| Ctrl+O | Anywhere | Toggle detailed transcript; Esc also leaves it | O |
| Ctrl+E | Detailed transcript | Show all | D (hint) |
| Ctrl+S | Composer | Stash the draft (`draft stashed`); again restores it | O |
| Ctrl+T | Composer | Toggle the task checklist | O (no list existed) |
| `?` | Empty composer | Toggle the shortcut panel | O |
| `!` | Empty composer | Shell mode | O |
| Down | Composer, background work exists | Focus the footer counter or the agent switcher | O |
| Enter / `x` / Left | Task list and detail | View / stop / back | O |
| Up / Down, Enter, digits | Permission prompt | Move, confirm, choose by number | O |
| Tab | Permission prompt | Turn the focused Yes/No into a comment field | O |
| Ctrl+X Ctrl+S | Turn running | Send queued messages now | D (hint) |
| Ctrl+B (twice in tmux) | Command running | Move it to the background | D (hint) |
| Ctrl+X Ctrl+K (twice) | Background agents exist | Stop them | D (hint) |
| Ctrl+G | Composer, plan dialog | Open in `$EDITOR` | D (hint) |
| Alt+P, Ctrl+Z, Ctrl+V, Ctrl+L | Composer | Switch model, suspend, paste image, redraw | D |
| PgUp / PgDn | Classic renderer | No visible effect; scrolling is left to the terminal | O |

---

## 8. Conversation rendering behavior

### 8.1 Message layout

- **[Observed]** A user message starts with `❯ ` and its lines carry a background band (256-colour
  237) with bright text; continuation lines are indented two columns. Backticked text in a user
  message is coloured as inline code.
- **[Observed]** An assistant message starts with a bright `● ` bullet; continuation lines are
  indented two columns under the text. There are no boxes, borders or role labels.
- **[Observed]** One blank line separates every block. Text uses the full pane width at every
  size, including 160 columns; there is no maximum measure.
- **[Observed]** Each turn ends with a dim summary line: a decorative glyph, a past-tense verb, the
  duration and wall-clock completion time, for example `✻ Worked for 10s · done 12:58 PM`. When
  background work is still alive it adds `· 1 shell still running`.
- **[Observed]** System notices use the same `● ` bullet with plain text (for example the notice
  that auto mode cannot check actions, and `● Unknown command: /nosuchcommand`).
- **[Observed]** In the detailed transcript each assistant message gets a right-aligned
  `<time> <model>` stamp and reasoning summaries appear as `∴ <summary>` lines.

#### 8.1.1 User-message band: what is not yet known (2026-12-03)

The observation above comes from plain-text captures. None of the raw SGR captures in `research-captures/` (`07-markdown-rendering.ansi`, `13-permission-edit-diff.ansi`) contains a user message, so these details are unverified:

- whether the band spans the full pane width or ends at the text;
- whether the `❯` glyph sits on the band;
- whether a padding row is drawn above and below the message;
- the exact foreground colour, and how inline code is coloured on the band;
- what Claude Code draws on a 16-colour terminal (it is believed to keep a visible band).

`scripts/research/capture-user-message.sh` (run by the owner, isolated config, sandbox and tmux socket) records `research-captures/97-user-message-band.{ansi,txt}` with one short and one wrapping message to settle them.

Comparison with craft at the time of writing: craft draws the `❯` mark and a band as wide as the widest line, in `#2a2d36`, which is darker than 256-colour 237 (about `#3a3a3a`). Craft detects colour depth from `COLORTERM` and `TERM`; when neither indicates 256 or 24-bit colour (for example tmux with `TERM=screen`), it assumes 16 colours and drops subtle background bands, so the user message is shown as bold text only.

### 8.2 Markdown (capture `07-markdown-rendering`)

| Element | Rendering |
|---|---|
| H1 | Bold + italic + underline, no `#` |
| H2, H3 | Bold, no `#`, no size difference between them |
| Bold, italic, bold-italic | SGR bold / italic |
| Strikethrough | Not rendered: `~~text~~` printed literally |
| Inline code | Light-blue foreground (153), no background, no backticks |
| Bullet lists | `-` markers, two extra columns per nesting level |
| Numbered lists | `1.` markers |
| Blockquote | Dim `▎` bar, italic text |
| Link | Link text only, bright blue, wrapped in an OSC 8 hyperlink; the URL is not printed |
| Table | Full box-drawing grid with a separator after every row; header centred |
| Horizontal rule | Printed as `---` |
| Fenced code | No fence, no border, no language label, no background; two-column indent; syntax coloured with the 16 ANSI colours |
| `diff` fence | Whole `-` lines red, `+` lines green |

### 8.3 Streaming, length and scrolling

- **[Observed]** While waiting, a spinner line sits directly above the composer: an animated glyph,
  a randomly chosen gerund and, after a few seconds, statistics in parentheses such as
  `(13s · ↓ 1.3k tokens)`, sometimes with `· thought for 1s` or a note about the effort level. A
  dim `⎿  Tip: …` line may sit under it.
- **[Observed]** Text arrived in multi-line blocks rather than character by character. In one
  sample the first half of a message was on screen at 9 s and the rest at 12 s; a 600-word essay
  arrived all at once after 72 s. Whether this is the renderer or the gateway is unknown (§16).
- **[Observed]** Long messages are never truncated: a 70-item list was printed in full. Older
  content simply scrolls into the terminal's scrollback. PgUp did nothing inside the application.
- **[Observed]** After a resize the visible conversation was re-rendered and re-wrapped at the new
  width. Toggling the detailed transcript and switching to a subagent view also re-printed the
  transcript; the scrollback then contained two copies of the header.
- **[Documented]** In the fullscreen renderer the application owns scrolling (PgUp/PgDn, mouse
  wheel, a "Jump to bottom" pill when not following) and only visible messages are rendered
  (<https://code.claude.com/docs/en/fullscreen>).

### 8.4 Colour vocabulary (dark theme, 256-colour indexes)

**[Observed]** from the `-e` captures:

| Role | Colour |
|---|---|
| Brand accent (logo) | 174 |
| Secondary text, hints, turn summary | 246 |
| Composer rules | 244; 211 in shell mode |
| Dashed rules inside prompts | 239 |
| Assistant bullet | 231 |
| Tool bullet: success / failure | 114 / 211 |
| Error text | 211 |
| Inline code, selected option | 153 |
| Mode indicator: auto / accept edits / plan / manual | 220 / 147 / 73 / 246 |
| Warning row | 220 |
| Diff: added line background, `+` marker | 22, 77 |
| Diff: removed line background, `-` marker | 52, 167 |
| Diff: changed words inside an added line | Brighter background (28) on just those words |
| Cursor | A reverse-video cell; the real terminal cursor is hidden |

---

## 9. Tool execution presentation

### 9.1 Line grammar

**[Observed]** Every tool call is two parts: a header `● Name(argument)` with the name in bold, and
one or more result lines hanging from `⎿`. The bullet colour carries the status.

| Situation | Header | Result lines |
|---|---|---|
| Waiting for approval | `● Bash(make test)` | `⎿  Waiting…` |
| Running | same | `⎿  Running…`, then a live tail |
| Shell success | `● Bash(make test)` (green bullet) | First three output lines, then `… +19 lines (ctrl+o to expand)` |
| Shell failure | red bullet | `⎿  Error: Exit code 2` and the output in the error colour |
| Rejected by user | `● Bash(rm scratch.txt)` | `⎿  Not run · rejected` |
| Interrupted | `● Bash(sleep 20 && …)` | `⎿  Interrupted · What should Claude do instead?` |
| Edit | `● Update(calc.py)` | `⎿  Added 4 lines`, then a numbered diff with three context lines |
| Rejected edit | `● Update(README.md)` | `⎿  Rejected update to README.md`, diff kept |
| Write | `● Write(scratch.txt)` | `⎿  Wrote 3 lines to scratch.txt`, then numbered content |
| Background shell | `● Bash(make slow)` | `⎿  Running in the background (↓ to manage)` |
| Subagent | `● Explore(Inspect long file boundaries)` | `⎿  Backgrounded agent (↓ to manage · ctrl+o to expand)` |
| User shell mode | `! ls -la` | Full output under `⎿`, not truncated |

- **[Observed]** Long commands in the header are cut to two lines with `…`; the permission prompt
  shows the full command.
- **[Observed]** In the edit permission prompt the diff is syntax-highlighted for code files. Added
  lines have a dark green background, removed lines a dark red one, line numbers are dim, and the
  words that changed within a line get a brighter background (word-level emphasis; capture
  `13-permission-edit-diff.ansi`, taken from a one-line README edit).

### 9.2 Grouping of low-value activity

- **[Observed]** Reads, searches and reasoning are folded into one line. While running:
  `● Thinking for 7s, reading 2 files… (ctrl+o to expand)` with the most recent item under it
  (`⎿  README.md`). When finished the line loses its bullet and turns dim:
  `Thought for 25s, read 2 files (ctrl+o to expand)` (capture `08-tool-group-running.txt`).
- **[Observed]** A shell command the application classifies as a read (`cat long.txt`) was folded
  into the same group and its 400 lines of output were not shown at all by default
  (capture `45-long-output-160x50.txt`).
- **[Observed]** The detailed transcript (Ctrl+O) expands the group into individual
  `● Read(/abs/path)` / `⎿  Read 23 lines` entries, shows reasoning summaries, and shows the whole
  shell output (capture `12-transcript-view-ctrl-o.txt`). Its footer reads
  `Showing detailed transcript · ctrl+o to toggle · ctrl+e to show all`.

### 9.3 Long-running and background work

- **[Observed]** A running command shows the last lines of its output live, then
  `… +5 lines (8s · timeout 10m)` and the hint `(ctrl+b ctrl+b (twice) to run in background)`
  (capture `20-bash-long-running.txt`). The doubled key in the hint is tmux-specific.
- **[Observed]** A background shell adds `1 shell` and `↓ to manage` to the footer. Down focuses
  the counter (`enter to view tasks`); Enter opens a list; Enter on a row opens a detail view with
  status, runtime, command and a bordered live output box
  (`← to go back · x to stop · Enter/Space to close · Esc to close`, capture `31`).
- **[Observed]** When a background command ends, `● Background command "<description>" completed
  (exit code 0)` is appended and the model is prompted again automatically. A shell stopped by the
  user with `x` produced no immediate notice; `● Task "…" was stopped by the user` appeared at the
  start of the next turn.

### 9.4 Subagents

- **[Observed]** Two subagents launched in one turn appeared as two `● Explore(...)` entries and an
  agent switcher under the footer: `● main` plus one `◯ Explore  <description>  <elapsed>` row per
  agent, elapsed time right-aligned. The main turn ended with
  `✻ Waiting for 2 background agents to finish`; each completion printed
  `● Agent "<description>" finished · 15s` and triggered a new main-agent turn (capture `34`).
- **[Observed]** Selecting an agent replaces the transcript with that agent's own conversation. It
  opens with `› From main` and the delegated prompt; the composer's top rule carries the agent's
  title and the placeholder becomes `Message @Explore…` (capture `36`).
- **[Observed]** A subagent's permission request appears in the main view with the title
  `Bash command · from the Explore agent` (capture `33`).
- **[Observed]** `/tasks` lists finished agents under `Earlier in this session (2)` with
  `Explore · started 2m ago · last active 1m ago`.

---

## 10. Permission interaction patterns

### 10.1 Anatomy

**[Observed]** A permission prompt replaces the composer and has a fixed order
(capture `15-permission-bash-manual.txt`):

1. Title: `Bash command`, `Edit file`, `Create file`, or `Tool use`; with `· from the <name> agent`
   when a subagent asks.
2. Optional tip line, then a one-line description of intent supplied with the tool call
   (`Run project tests`).
3. A dashed rule, the exact subject (full command with a `│` gutter when it wraps, or the diff, or
   the new file's numbered content), a dashed rule.
4. A reason line: `This command requires approval`, `A variable in this command can't be checked
   before it runs`, or `Auto mode can't check actions in this session, so this one needs your
   approval`.
5. The question (`Do you want to proceed?`, `Do you want to make this edit to calc.py?`).
6. Options, the focused one marked `❯` and coloured.
7. Key hints: `Esc to cancel · Tab to amend`.

### 10.2 Options offered

| Prompt | Options (in order) | Default |
|---|---|---|
| Shell command, manual mode | `1. Yes` / `2. Yes, and don't ask again for: make test *` / `3. Yes, and switch to auto mode …` / `4. No` | Yes |
| Shell command with an unverifiable variable | Yes / Yes, and switch to auto mode / No (no "don't ask again") | Yes |
| Shell `rm` on a sandbox file | Yes / `Yes, and always allow access to <directory> from this project` / switch to auto / No | Yes |
| Edit or create file | `1. Yes` / `2. Yes, and switch to accept edits (auto-approve file edits and common file commands) for this session (shift+tab)` / `3. No` | Yes |
| Action that needs the unavailable safety check (shell, agent launch) | `No` / `Yes`, unnumbered | **No** |
| Workspace trust | `No, exit` / `Yes, I trust this folder` | **No, exit** |
| Plan approval | `1. Yes, and use auto mode` / `2. Yes, manually approve edits` / `3. Tell Claude what to change` | 1 |

- **[Observed]** "Don't ask again" for `make test` was stored as the rule `Bash(make test *)` in
  the project's `.claude/settings.local.json` and then listed under `/permissions` → Allow.
- **[Observed]** `rm scratch.txt` produced an ordinary prompt. No additional destructive-action
  warning, colour or wording was shown for it.
- **[Documented]** The scope of "don't ask again" depends on the tool: shell rules are permanent
  per repository and command, file-edit approval lasts until the session ends
  (<https://code.claude.com/docs/en/permissions>).

### 10.3 Keys and outcomes

- **[Observed]** Up/Down move, Enter confirms, a digit chooses directly, Esc cancels.
- **[Observed]** Tab converts the focused option into a text field: `Yes, and tell Claude what to
  do next` or `No, and tell Claude what to do differently`. Tab again reverts it.
- **[Observed]** `No` with a comment marks the tool `Not run · rejected` and the model continues
  using the comment (capture `19`). `No` without a comment, or Esc, stops the turn immediately and
  returns to the idle composer (capture `44`).
- **[Observed]** At 60x20 a prompt with a five-line diff used all 20 rows but stayed complete; long
  option labels wrapped with a hanging indent (capture `43`).

### 10.4 Permission modes

- **[Observed]** Shift+Tab cycled `auto → manual → accept edits → plan → auto`. The footer shows
  the mode with a glyph and a colour: `⏵⏵ auto mode on`, `⏸ manual mode on`,
  `⏵⏵ accept edits on`, `⏸ plan mode on`. The session started in auto mode.
- **[Documented]** Further modes exist (`dontAsk`, `bypassPermissions`); bypass must be enabled at
  launch (<https://code.claude.com/docs/en/permission-modes>). Neither was used.
- **[Observed]** In plan mode the model explored, then presented `Ready to code?` with the plan
  rendered as markdown between dashed rules, three options, and a footer naming the plan file and
  `ctrl+g to edit in Vim` (capture `47`). Esc rejected the plan; the transcript kept the rejected
  plan in a rounded box.
- **[Observed]** `/permissions` is a tabbed dialog: `Recently blocked · Allow · Ask · Deny · Auto
  mode · Workspace`, with a search field and `Add a new rule…` (capture `27`).

---

## 11. Input composer behavior

### 11.1 Layout and growth

- **[Observed]** The composer is the text between two full-width rules, prefixed with `❯ `. Empty
  and idle it is three rows tall including the rules.
- **[Observed]** It grows one row per line of content, with soft wrap at word boundaries and a
  two-column continuation indent. No height limit was found: a 45-line draft in a 40-row pane
  pushed the top of the composer off screen into scrollback, and moving the cursor up did not
  bring it back. A hint appeared instead: `scroll wheel is sending arrow keys · PgUp/PgDn to
  scroll`.
- **[Observed]** As the conversation grows the composer stays on the last rows; nothing else is
  pinned.

### 11.2 Newline versus submit

- **[Observed]** Enter submits. `\` + Enter, Ctrl+J and Alt+Enter insert a newline.
- **[Observed]** Under tmux with `extended-keys off`, Shift+Enter is indistinguishable from Enter
  and submitted the draft. With `extended-keys on` the same key inserted a newline. The shortcut
  panel adapts: it advertised `backslash (\) then enter for newline`.
- **[Documented]** The fix for tmux users is `set -s extended-keys on` plus an `extkeys` terminal
  feature (<https://code.claude.com/docs/en/terminal-config>).

### 11.3 Editing, history, stash

- **[Observed]** Emacs-style editing works as listed in §7, including a kill ring and undo.
- **[Observed]** Up on an empty composer recalls earlier prompts, including slash commands. The top
  rule becomes `─── History 26/26 ───`.
- **[Observed]** Ctrl+R searches history; the footer becomes `search prompts: make` and the match
  is shown in the composer. Ctrl+C cancels the search.
- **[Observed]** Ctrl+S stashes the draft and a second Ctrl+S restores it.

### 11.4 Typing while the agent works

- **[Observed]** Enter during a running turn queues the message. Queued messages are shown under
  the running tool with `⎿  Queued · ctrl+x ctrl+s to send now`; the composer placeholder becomes
  `Press up to edit queued messages` (capture `21`).
- **[Observed]** Up moved both queued messages back into the composer as one multi-line draft and
  removed them from the queue. Enter queued the merged draft again.
- **[Observed]** After an interrupt the queued text was sent as the next user message
  automatically (capture `22`).

### 11.5 Completion

- **[Observed]** `/` opens a two-column list under the composer: command name in a fixed-width
  column, description beside it. The selected row has a `❯` marker and may wrap to two lines; other
  rows are cut with `…`. A `↓ 107 more` line shows the remainder. The list showed 19 rows in a
  40-row pane and 9 rows in a 20-row pane.
- **[Observed]** Typing filters the list: prefix matches first (`/model`, `/mobile` for `/mo`),
  then looser matches. Plugin commands appear as `/plugin:name`. `/model` shows live state in its
  description (`Switch model (currently gpt-6-luna)`).
- **[Observed]** Tab inserts the selected command plus a space. An unknown command shows
  `No commands match "/nosuchcommand"` while typing and `● Unknown command: …` on submit, without
  contacting the model.
- **[Observed]** `@` opens a list of files and directories (marker `+`) and agents (marker `*`,
  with descriptions). Typing narrows it; Tab inserts the path. When few sandbox files matched, the
  list also offered paths outside the working directory.

### 11.6 Paste

- **[Observed]** A bracketed paste of 30 lines was replaced in the composer by the token
  `[Pasted text #1 +30 lines]`, with the hint `paste again to expand`. A two-line paste was
  inserted verbatim, newline included.
- **[Documented]** The collapse threshold is more than 800 characters or more than three lines
  (<https://code.claude.com/docs/en/terminal-config>).

---

## 12. Status-line behavior

### 12.1 What the built-in footer contains

**[Observed]** The footer is one row under the composer, indented two columns, with segments joined
by ` · `. Its content depends on state:

| State | Footer |
|---|---|
| Idle, empty composer | `⏵⏵ auto mode on (shift+tab to cycle) · ← 3 agents` |
| Idle, text in composer | Mode indicator only; hints move to the right edge |
| Turn running | `… · esc to interrupt · …` added |
| Background shell alive | `… · 1 shell · … · ↓ to manage` |
| Subagents alive | `… · /tasks to see subagents · …`, plus the agent switcher rows below |
| Shell mode | `! for shell mode` in the shell colour |
| History search | `search prompts: <query>` prepended |
| Footer counter focused | `1 shell · enter to view tasks` |
| Narrow pane (40 columns) | Mode indicator only; `◉ xhigh · /effort` on the next row |

- **[Observed]** A second row carries warnings and environment hints, cut with `…` when too long:
  the connector warning at start-up, and
  `tmux focus-events off · add 'set -g focus-events on' to ~/.tmux.conf and reattach for focus
  tracking`.
- **[Observed]** The footer does **not** show the model, the working directory, the git branch, or
  token counts. Model, effort, billing type and working directory are only in the header, which
  scrolls away. Output tokens appear only in the spinner while a turn runs. The branch appeared
  only in the `/resume` list.

### 12.2 Context and usage

- **[Observed]** `/context` prints a 20x10 glyph grid and a per-category table: system prompt,
  system tools, custom agents, skills, messages, free space, autocompact buffer, with a headline
  `22.2k/1m tokens (2%)` (capture `28`).
- **[Observed]** `/status` opens a `Settings` dialog with tabs `Status · Config · Usage · Stats`
  (capture `25`).

### 12.3 Custom status line

- **[Observed]** With a user `statusLine` command configured, its output occupied one extra row
  between the composer and the built-in footer (capture `50`). The built-in footer stayed.
- **[Documented]** The command receives JSON on stdin with model, working directory, cost, context
  window, rate limits, session and worktree fields, is re-run on each assistant message with a
  300 ms debounce, and is hidden during help and permission prompts
  (<https://code.claude.com/docs/en/statusline>).

---

## 13. Session and tmux behavior

### 13.1 Sessions

- **[Observed]** `/clear` cleared the screen, re-printed the header and started a new session. The
  old one stayed available in `/resume`.
- **[Observed]** `/exit` (and Ctrl+D twice) restored the shell and printed
  `Resume this session with: claude --model gpt-6-luna --resume <id>`.
- **[Observed]** `/resume` lists sessions of the current project with title, age, branch and size
  (`15 seconds ago · main · 23.1KB`), a search field, and keys for all projects, current branch,
  preview and rename (capture `52`). It also listed the session that was still live in the other
  window. **[Documented]** Opening one session in two terminals makes both write the same
  transcript (<https://code.claude.com/docs/en/sessions>); this was not tried.
- **[Observed]** Esc Esc on an empty composer opens `Rewind`: one row per earlier prompt with a
  code-change note (`No code changes`, `Code changes unknown`, `<file> +13`) and `(current)`
  (capture `48`). Nothing was rewound.
- **[Documented]** Background sessions run under a separate supervisor and are listed with
  `claude agents`; detaching never stops them (<https://code.claude.com/docs/en/agent-view>). Only
  the footer counter for them was seen.

### 13.2 Claude Code inside tmux

| Topic | Finding |
|---|---|
| Start-up | **[Observed]** Starts normally inside a pane; no session, window or pane is created, renamed or closed by Claude Code. It does not manage tmux. |
| Screen buffer | **[Observed]** Normal screen (`alternate_on=0`), so tmux copy mode and scrollback hold the conversation. |
| Mouse | **[Observed]** All tmux mouse flags for the pane stayed 0: the classic renderer does not request mouse reporting. Wheel behaviour itself could not be exercised. |
| Bracketed paste | **[Observed]** `paste-buffer -p` was received as one paste, so the application had enabled it. |
| Title | **[Observed]** Pane title set to `✳ Claude Code`; it did not change during eight one-second samples of a running turn. |
| Resize | **[Observed]** `resize-window` to 80x24, 60x20, 160x50 and 40x12 each produced a clean re-render at the new width with no overlap. |
| Keys | **[Observed]** Shift+Enter depends on tmux `extended-keys` (§11.2). The background hint doubles Ctrl+B because it is the tmux prefix. |
| tmux awareness | **[Observed]** Hints mention tmux explicitly (`focus-events`, doubled Ctrl+B). The application detects tmux but only advises. |
| Two sessions | **[Observed]** Two instances in two windows of one tmux session ran turns at the same time without interference. |
| Persistence | **[Observed]** Both instances ran with no client attached. A client attached through a pseudo-terminal (80x24) and removed with `detach-client` left both processes alive and responsive. This is tmux's guarantee (the server owns the pty), not a Claude Code feature. |
| Nesting | **[Observed]** Inside panes `TMUX` and `TMUX_PANE` are set; nothing else changes. |

**[Documented]** tmux through the 3.6 series lacks synchronized output, so the fullscreen renderer
flickers more there; wheel scrolling in fullscreen needs `set -g mouse on`; and the fullscreen
renderer is incompatible with iTerm2's `tmux -CC` integration
(<https://code.claude.com/docs/en/fullscreen>).

### 13.3 tmux model (documentation)

**[Documented]** (<https://github.com/tmux/tmux/wiki/Getting-Started>, tmux(1)):

- One server process per socket holds all state. `-L name` selects a socket in the per-user
  directory; `-S path` gives a full path. Clients attach to sessions; sessions group windows;
  windows contain panes; a pane is a pseudo-terminal plus a program.
- Sessions, windows and panes have unique IDs (`$n`, `@n`, `%n`) that never change for the life of
  the object in that server. The pane ID is exported to the child as `TMUX_PANE`.
- Targets accept IDs, and `=name` forces an exact session-name match.
- Control mode (`-C`, `-CC`) turns a client into a line protocol: each command returns one
  `%begin … %end|%error` block, and asynchronous notifications (`%output`, `%window-add`,
  `%layout-change`, `%session-changed`, `%exit`, …) arrive in between. `%output` data is
  octal-escaped; a control client needs `refresh-client -C` to affect window size; flow control
  uses `refresh-client -f pause-after=N` (<https://github.com/tmux/tmux/wiki/Control-Mode>).

### 13.4 tmux commands verified for PRD 07 §8.3

**[Observed]** Each row was run against the research server (tmux 3.6) from a script that passed
arguments as an argv array.

| Capability | Command | Notes from the run |
|---|---|---|
| Availability, version | `tmux -V` | `tmux 3.6` |
| Inside tmux? | `TMUX`, `TMUX_PANE` environment | Set in every pane |
| Current IDs | `display-message -p -t <target> '#{session_id} #{window_id} #{pane_id}'` | |
| List sessions | `list-sessions -F '#{session_id}\|#{session_name}\|#{session_attached}\|#{session_windows}\|#{session_created}\|#{@craft-owned}'` | Unset user option formats as empty |
| Filter | `list-sessions -f '#{==:#{@craft-owned},1}' -F …` | Returned only the tagged session |
| Exists? | `has-session -t '=name'` | Exit 0 / 1 |
| Create session | `new-session -d -s <name> -x <w> -y <h> -c <dir> -P -F '#{session_id} #{window_id} #{pane_id}'` | Printed `$1 @4 %4` |
| Create window | `new-window -d -t <session> -n <name> -c <dir> -P -F '#{window_id} #{pane_id}'` | Without `-c` the new pane inherited the caller's directory, not the session's |
| Split | `split-window -d -h -t <target> -c <dir> -P -F '#{pane_id}'` | |
| Rename, resize, select | `rename-window`, `resize-pane -x/-y`, `select-window`, `select-pane` | |
| List windows | `list-windows -t <session> -F '#{window_id}\|#{window_index}\|#{window_name}\|#{window_active}\|#{window_panes}\|#{window_layout}'` | |
| List panes | `list-panes -s -t <session> -F '#{pane_id}\|#{window_id}\|#{pane_index}\|#{pane_active}\|#{pane_width}x#{pane_height}\|#{pane_current_command}\|#{pane_current_path}\|#{pane_pid}\|#{pane_dead}\|#{pane_dead_status}'` | |
| Send text / keys | `send-keys -t %N -l '<text>'`, then `send-keys -t %N Enter` | `-l` prevents key-name interpretation |
| Capture | `capture-pane -p -J -t %N` (`-e` for colours, `-S -N` for history) | |
| Stream output | `pipe-pane -o -t %N '<command>'` | Verified writing to a file |
| Completion signal | `wait-for -S <channel>` from the pane, `wait-for <channel>` outside | Worked once the shell was ready |
| Run as pane process | `new-window -d … '<command>'` with `remain-on-exit on` | Pane reported `dead=1 status=3` afterwards |
| Ownership tag | `set-option [-w\|-p] -t <target> @craft-owned 1`; read with `show-options -qv` | See caveat below |
| Errors | bad target → stderr `can't find pane: %999`, exit 1 | |
| Close | `kill-pane -t %N`, `kill-window -t @N`, `kill-session -t '=name'` | |
| Attach / detach | `attach-session -t`, `switch-client -t`, `detach-client -s <session>` | Detach verified with a real client |
| Control mode | `tmux -C attach-session -t <session>` with a command on stdin | Returned `%begin … %end` blocks, `%session-changed`, `%exit` |

Three caveats found by the probe:

1. **[Observed]** *User options inherit downward.* After tagging only the session with
   `@craft-owned`, every window and pane in it also formatted `#{@craft-owned}` as `1`. A pane
   created by the user inside a Craft-tagged session would therefore read as owned.
2. **[Observed]** *Typing into a fresh pane races the shell.* Keys sent immediately after
   `new-session` were echoed but never executed, and `wait-for` timed out. With a two-second delay
   the same sequence worked.
3. **[Documented]** IDs restart from zero when a server restarts, so an ID is only meaningful
   together with the identity of the server that issued it.

---

## 14. Recommended Craft implementation

Everything in this section is **[Recommendation]**. Protocol names refer to `craft-protocol` as it
exists on `main` at the time of writing. The TUI stays a pure protocol client: it depends only on
`craft-client` and `craft-protocol`, as the crate manifest already requires.

### 14.1 Conversation layout

- One transcript column, composer pinned to the bottom, a one-row status line under it, and a
  single contextual region between the composer rules for approvals and pickers. No sidebar.
- A one-row header (not three): `craft · <workspace name> · <session title>`. Claude Code's header
  scrolls away and its footer omits model and directory; Craft's status line carries them instead
  (§14.4), so the header can be minimal.
- Use the alternate screen with an application-owned scroll view. Reasons: Craft must replay
  history on attach and re-render on resize anyway; the classic approach duplicated content in
  scrollback and let a tall composer leave the screen. Provide `[`-style "dump transcript to
  scrollback" and a pager export later if users ask for native search.
- Dialogs replace the composer region and state their keys in the last row. Each closed dialog
  that changed nothing leaves no transcript entry in Craft, because the transcript is durable
  server state and local UI events do not belong in it. Show a transient status-line message
  instead.

### 14.2 Message, tool and approval presentation

Rendering is driven by items and events, never by parsing text.

| Craft source | Presentation |
|---|---|
| `Item{kind: UserMessage}` | Prefix glyph plus a subtle background band; show `author_id` when it is not the local user, since another client may have sent it |
| `Item{kind: AssistantMessage}`, `item.delta` (`field`, `offset`, `delta`) | Bullet plus markdown; apply deltas through the protocol's `TextAccumulator`; re-parse only the open block |
| `Item{kind: ReasoningSummary}` | Folded into the activity group; shown in the detailed view |
| `ToolCall` + `tool.execution.started/output/completed/failed/cancelled`, `ToolResult` | `● name(args)` header with status-coloured bullet; `⎿` result lines; live tail from `tool.execution.output` chunks; `truncated` flag shown explicitly |
| `CommandExecution` (`command`, `exit_code`, `output_excerpt`, `process_id`) | Shell entry; non-zero exit in the error style; link to the process when `process_id` is set |
| `FileRead` (`path`, `start_line`, `end_line`) | Folded into the group as "read N files"; one line each when expanded |
| `FileChange` (`path`, `change`, `diff`, `additions`, `deletions`) | `Update(path)` / `Create(path)` with `+a −d` and a numbered diff rendered with `similar` |
| `ApprovalRequest` item + `permission.requested` | The approval prompt (below) and an inline `Waiting for approval` result line |
| `ApprovalResponse` (`outcome`, `decided_by`) | `Not run · rejected by <who>` or nothing on approval |
| `AgentDelegation` / `AgentResult`, `agent.*` events | `● agent(task)` entry with `child_session_id`; status from `agent.progress/completed/failed` |
| `Error`, `turn.failed` (`ErrorSummary.kind/message/retryable`) | Error block; show "retryable" only when the flag is set |
| `StatusUpdate`, `session.status.changed`, `runtime.recovering` | Dim system line |
| `turn.completed` with `token_usage`, `cost_usage`, timestamps | Dim turn summary: duration, tokens, cost when present |

Tool states map one-to-one onto PRD 07 §6.3: pending (created, or waiting for approval), running
(`tool.execution.started`), completed, failed, cancelled. No state is invented from text.

Progressive disclosure: keep Claude Code's default density (three output lines, folded reads) but
make expansion per item as well as global. `Ctrl+O` toggles the detailed view; with an item
focused in scroll mode, `Enter` expands only that item. Full output is fetched on demand
(`tool_invocation.get`, `process.logs`, `artifact.read`), never eagerly.

Approval prompt, driven by `ApprovalRequest`:

- Title from `requested_permissions` (for example "Shell command", "File write"); requester from
  `requesting_agent`; body from `action_description` and `request_payload_summary`.
- Options from the protocol, not from a fixed list: Approve once (`scope: once`), Approve for
  session / workspace / project (`ApprovalScope`), Reject, each with an optional comment
  (`permission.approve.comment`, `permission.reject.comment`). The application layer can refuse a
  grant while still applying the decision (`Resolution::grant_error` in
  `docs/architecture/permissions-and-approvals.md`), but `PermissionDecisionResult` carries only
  `approval` and `applied`, so the TUI cannot yet tell the user that a wider scope was refused
  (listed in §14.10).
- Default focus: Approve once for `risk_level` low/medium; **Reject** for high/critical, with a
  warning row. Claude Code showed no extra warning for `rm`; Craft has `risk_level` and should use
  it.
- Show `expires_at` as a countdown. On `permission.expired`, `permission.approved` or
  `permission.rejected` from elsewhere, close the prompt and say who decided.
- If the attachment's `AccessLevel` cannot decide (Observer, Editor), render the request
  read-only with "waiting for an approver".
- Queue several pending approvals; show `1 of N`. The count also appears in the status line.

### 14.3 Composer behaviour and keymap

| Behaviour | Craft design |
|---|---|
| Height | Grows with content up to `max(3, rows/3)` rows, then scrolls internally and keeps the cursor visible (fixes the overflow observed in §11.1) |
| Submit / newline | Enter submits; Ctrl+J, Alt+Enter and `\`+Enter insert a newline; Shift+Enter inserts a newline when the terminal reports it distinctly (crossterm keyboard enhancement), otherwise submits. State the active newline key in the help panel |
| Editing | Emacs keys from §7 (Ctrl+A/E/K/U/W/Y, Alt+B/F/D, undo); Home/End; word movement with Ctrl+arrows |
| History | Up/Down at the first/last line; Ctrl+R search. History is local to the TUI and per workspace |
| Idle submit | `turn.start{session_id, input}` |
| Busy submit | `turn.start{queue_if_busy: true}`; render from `turn.queued`. Queued turns are durable server state, visible to every client |
| Steer now | A distinct key (Ctrl+Enter where distinguishable, else `/steer`) calls `turn.steer{turn_id, text}` |
| Edit / remove queued | `turn.cancel` on the queued turn, then put its text back in the composer. If another client cancels it first, report the conflict |
| Interrupt | Esc → `turn.interrupt`; second Esc within a short window is not needed because the action is non-destructive. Ctrl+C clears the draft, then asks to quit |
| `/` completion | Registry-driven list, two columns, selected row may wrap, `↓ N more` |
| `@` completion | File references. **Missing capability**: no protocol method lists workspace files, and the TUI may run on a different machine from the workspace. Until a `workspace.list_files`-style method exists, complete only from paths already seen in items, and say so |
| `!` shell mode | Offer only if a suitable method exists. `process.start` runs a managed process; whether its output enters the model context is an application decision that does not exist today. Do not fake it |
| Paste | Bracketed paste; collapse to a placeholder above a threshold, expand on demand; large pastes can become artifacts once `file_upload` is negotiated |
| Draft safety | Draft, cursor and scroll position survive overlays, session switches and reconnects (PRD 07 §6.4) |
| Empty input | Enter on an empty composer does nothing |

Other keys: Shift+Tab cycles the approval mode only when that capability exists (§14.10); `?` on
an empty composer opens help; Ctrl+O detailed view; PgUp/PgDn, Ctrl+Home/End scroll; Ctrl+T tasks;
Ctrl+D twice or `/exit` leaves. All bindings go through the keybinding registry (PRD 06 §14).

### 14.4 Status line: only what Craft really has

| Segment | Source | Show when |
|---|---|---|
| Connection | client state: connected / reconnecting / replaying (acked vs `last_event_sequence`) | Always; hide the word when healthy and wide space is short |
| Session status | `Session.status`, `session.status.changed` | Always: idle, queued, running, waiting for approval, waiting for input, interrupted, recovering, failed |
| Running time | `Turn.started_at` | While a turn runs |
| Execution mode | `Session.execution_mode` (foreground / background / scheduled) | When not foreground |
| Model | `SessionConfig.model`, else the last `AssistantMessagePayload.model` | When known |
| Workspace and branch | `Workspace.working_directory`, `Workspace.git_branch` | When the session has a workspace; the branch is a stored field and may lag, so no "dirty" marker |
| Tokens | `Turn.token_usage` of the last completed turn, and the sum over fetched turns | After the first completed turn |
| Context use | last turn `input_tokens` ÷ `ModelInfo.context_window` | Only when both exist; label it "last request" |
| Cost | `Turn.cost_usage` | Only when present |
| Pending approvals | `permission.list{status: pending}` kept current by `permission.*` events | When > 0, highlighted |
| Queue | count of turns with status `queued` | When > 0 |
| Processes | `process.list` for the session, `process.*` events | When > 0 |
| Agents | children from `session.tree`, `agent.*` events | When > 0 |
| Other clients | `Session.attached_clients` − 1 | When > 0 |

Not shown because Craft has no source for them: a per-category context breakdown, rate limits,
an approval-mode indicator (until the capability exists), and lines added/removed for the session.
Segments are configurable and drop from the right as width shrinks (§14.6).

### 14.5 Slash commands (PRD 07 §6.7)

| Command | Maps to | Gap |
|---|---|---|
| `/help` | Local: registry and keymap | — |
| `/status` | `system.info`, `system.version`, `system.health`, `system.capabilities`, `session.get`, `runtime.get`, `client.list` | — |
| `/sessions` | `session.list`, `session.tree`, `session.archive`/`unarchive`, `session.delete`, `session.fork`, `session.clone` | — |
| `/resume` | `session.list` → `session.attach` + `session.subscribe` (replay); `session.resume` for an interrupted session | — |
| `/clear` | `session.create` in the same project/workspace, then attach; the old session stays listed | — |
| `/agents` | `agent.list`, `agent.get`, `agent.inspect`, `agent.cancel`, `session.tree` | — |
| `/tasks` | `process.list`, `process.logs`, `process.stop`/`signal`, `turn.list{status}`, `tool_invocation.list`, `execution.list` | — |
| `/model` | `model.list`, `provider.list`; apply with the `configuration.model` override on `turn.start` | **Missing**: a durable session-level change. `session.update` accepts only title, description, tags and metadata. The TUI can repeat the override per turn, but other clients would not see the choice |
| `/permissions` | `permission.list`, `permission.get`, `permission.update_policy` | **Missing**: a read-only way to list policy rules; the only method returning rules is the mutating `permission.update_policy` |
| `/plan` | — | **Missing**: plan mode enforcement. `ExecutionMode` is foreground/background/scheduled, an execution policy, not a permission mode. A real plan mode needs an application-level session mode that denies write, shell and git-mutation permissions, instructs the agent, stores the plan and gates execution on approval |
| `/compact` | — | **Missing**: a compaction trigger. The runtime's context engine compacts automatically; no protocol method requests it |
| `/config` | Local TUI configuration (theme, keys, status-line segments, tmux) | Server configuration is not writable through the protocol; show it read-only from `system.info` |
| `/theme` | Local | — |
| `/tmux` | Local tmux module (§14.9) | — |
| `/exit` | `session.detach`, `client.bye`; never stops the session | — |

Unavailable commands stay in the list, greyed, with the missing capability as their description,
and are driven by `system.capabilities` (`methods`, `features`) so they light up without a TUI
release. Useful additions that map cleanly: `/approvals` (`permission.list` across sessions),
`/background` and `/foreground` (`session.set_execution_mode`), `/fork` (`session.fork`),
`/interrupt` (`turn.interrupt`), `/checkpoints` (`checkpoint.list`, `checkpoint.create`).

### 14.6 Responsive rules

| Size | Header | Transcript | Composer | Status line | Overlays |
|---|---|---|---|---|---|
| 60x20 | One row, title cut with `…` | Full width; tables fall back to stacked `key: value` rows when they do not fit; diffs drop context to one line | Max 5 rows | State, pending approvals, model; everything else dropped | Full width, single-column lists, description on the selected row only; help in one column |
| 80x24 | One row | Full width | Max 8 rows | Adds branch, queue and process counts | Two-column lists |
| 120x40 | One row | Text measure capped near 100 columns; code and diffs may use full width | Max 13 rows | All configured segments | Two-column lists, three-column help |
| 160x50 | One row | Same cap; no side panels added | Max 16 rows | All segments | Same as 120x40, centred |

General rules: an approval prompt always keeps its question and options visible and scrolls its
subject (command or diff) internally; below 40 columns or 10 rows show a "terminal too small"
notice that still routes Esc and approval keys; never scroll horizontally.

### 14.7 Unicode and ASCII fallbacks

| Role | Unicode | ASCII |
|---|---|---|
| Prompt | `❯` | `>` |
| Assistant / tool bullet | `●` | `*` |
| Result gutter | `⎿` | `` `- `` |
| Rules | `─`, `╌` | `-` |
| Box corners and sides | `╭╮╰╯│` | `+`, `\|` |
| Ellipsis | `…` | `...` |
| Blockquote bar | `▎` | `\|` |
| Spinner | braille or dot cycle | `- \ \| /` |
| Status glyphs | `✓ ✗ ⏸ ↓ ↑` | `ok`, `x`, `\|\|`, `v`, `^` |
| Reasoning marker | `∴` | `~` |

Select ASCII when the locale is not UTF-8 or by configuration. Colour follows `NO_COLOR`,
`COLORTERM` and `TERM`: truecolour theme, 256-colour theme, 16-colour theme, and a monochrome mode
that relies on bold, dim, reverse and the glyphs above. Status never depends on colour alone.

### 14.8 Dependencies

Facts were collected from crates.io and repository metadata on 2026-12-01. Details and
alternatives are in ADR 0013.

| Purpose | Crate | Version | Licence | Maintenance signal | Decision |
|---|---|---|---|---|---|
| TUI framework | `ratatui` | 0.30.2 | MIT | Very active; MSRV 1.88 | Keep (already in the workspace) |
| Terminal backend | `crossterm` | 0.29.0 | MIT | Widely used; no release since 2025-04 | Keep; `event-stream`, bracketed paste, keyboard enhancement query at start-up |
| Multi-line editor | `ratatui-textarea` | 0.9.5 | MIT | ratatui organisation, monthly releases | Adopt behind a small `Composer` wrapper |
| | `tui-textarea` | 0.7.0 | MIT | Stale since 2024; needs ratatui 0.29 | Reject |
| Markdown parser | `pulldown-cmark` | 0.13.6 | MIT | Active | Adopt with default features off; own event-to-`Text` renderer |
| | `tui-markdown` | 0.3.13 | MIT/Apache-2.0 | Active, self-described proof of concept; default features pull an `onig` C dependency | Reference only |
| | `termimad` | 0.35.5 | MIT | Active, own renderer, not ratatui | Reject |
| Highlighting | `syntect` | 5.3.0 | MIT | Active | Adopt with `default-fancy` and default features off (pure Rust regex); load lazily |
| | `two-face` | 0.5.3 | MIT/Apache-2.0 | Active | Defer; adds about 1 MB of syntax data |
| | `tree-sitter-highlight` | 0.27.2 | MIT | Active | Defer; every grammar compiles C |
| ANSI tool output | `ansi-to-tui` | 9.0.0 | MIT | ratatui organisation | Adopt |
| Fuzzy matching | `nucleo-matcher` | 0.3.1 | MPL-2.0 | No release since 2024, repository still active | Adopt if MPL-2.0 is acceptable to the project |
| | `frizbee` | 0.13.0 | MIT | Active | Fallback if MPL-2.0 is not acceptable |
| | `fuzzy-matcher` | 0.3.7 | MIT | Archived | Reject |
| Width, graphemes | `unicode-width` 0.2.3, `unicode-segmentation` 1.13.3 | — | MIT/Apache-2.0 | Already in `Cargo.lock` through ratatui | Use as direct dependencies |
| Background colour | `terminal-colorsaurus` | 1.0.3 | MIT/Apache-2.0 | Maintained | Optional, for automatic light/dark choice |
| Capabilities | hand-written checks + crossterm queries | — | — | — | No crate; `terminfo` is WTFPL, `termini` is stale |
| Snapshots | `insta` | 1.49.0 | Apache-2.0 | Active | Adopt (dev); with ratatui `TestBackend` |
| PTY tests | `portable-pty` 0.9.0, `vt100` 0.18.1 | — | MIT | Maintained | Adopt (dev) for a handful of end-to-end flows |
| Diff | `similar` | 2.7 (workspace) | Apache-2.0 | Active | Keep on 2.x; `insta` depends on the same major |
| tmux | none (`tokio::process`) | — | — | `tmux_interface` 0.4.0 calls itself experimental and is blocking | No crate |

### 14.9 tmux integration

Approach: **plain CLI with format strings**, one tmux invocation per operation through
`tokio::process::Command` with an argv array, a timeout, captured stdout/stderr and exit status.
Control mode is not used initially.

| Option | Assessment |
|---|---|
| Plain CLI + `-F` | Stateless, trivially testable with a fake `tmux` executable, works on every tmux since 3.0, every operation in §13.4 verified on 3.6. Cost: one process per call and no push notifications |
| Control mode (`-C`) | Gives push notifications and pane output, but needs a long-lived attached control client, a parser for the block protocol and octal-escaped output, flow control, and care not to resize the user's windows. More moving parts than Craft's needs justify today |
| Hybrid | CLI for commands, control mode only for live events. The right second step if live pane mirroring is ever required; keep the `TmuxClient` trait narrow so it can be added without touching callers |

Design rules derived from the probe:

- Address everything by ID (`$n`, `@n`, `%n`), never by name or index. Obtain IDs with `-P -F` at
  creation.
- Always pass `-c <dir>` when creating windows and panes.
- Start programs as the pane's command (`new-window … -- <argv>`) and read `pane_dead` /
  `pane_dead_status` with `remain-on-exit on`, instead of typing into a shell. Use `send-keys -l`
  only for explicit user requests to type into an existing pane.
- Fields in `-F` output are separated by a character that cannot occur in IDs; free-text fields
  (names, paths, commands) go last, or are fetched one per call.
- Detection: `tmux -V` (parse `tmux X.Y[a]`), `TMUX` and `TMUX_PANE` for "inside tmux". Minimum
  supported version 3.0 (pane-scoped options); newer conveniences are feature-checked.

Ownership (PRD 07 §8.6):

1. *Managed mode uses a dedicated socket* (`tmux -L craft-<workspace-hash>`). Everything on that
   server was created by Craft, the user's default server is never touched, and tests use the same
   mechanism with a temporary socket.
2. *Every Craft-created object is tagged with its own ID as the value*, in a scope-specific
   option: `@craft-session-id = $n`, `@craft-window-id = @n`, `@craft-pane-id = %n`, plus
   `@craft-workspace`. Ownership holds only when the option equals the object's own ID. This
   defeats the inheritance observed in §13.4: a user-made pane inside a Craft session inherits the
   option but its own ID does not match.
3. *A local registry* in the TUI state directory records socket path, server PID and start time
   with each ID. IDs from a different server instance are discarded, not trusted.
4. *Destructive operations* (`kill-pane`, `kill-window`, `kill-session`) require both registry
   membership and a matching tag, re-read immediately before the call, and a user confirmation. In
   "existing session" mode Craft may only close panes and windows it created; it never kills the
   user's session and never calls `kill-server` outside its own socket.
5. Craft never changes the user's active window or pane unless asked (`-d` on every creation) and
   never writes `~/.tmux.conf`; managed configuration is applied with `set-option` on Craft's own
   server only.

tmux hosts shells, logs and long-running processes the user wants to watch. It is not a
substitute for `process.*`: agent-run processes stay under the daemon's supervision.

### 14.10 Capabilities Craft is missing

| Capability | Needed for | Honest behaviour until it exists |
|---|---|---|
| Plan / read-only session mode enforced by the application | `/plan`, mode indicator, Shift+Tab cycle | Command listed as unavailable; no cosmetic toggle |
| Session approval modes (ask / accept edits / …) as server state | Mode cycle and indicator | Use explicit grants with `ApprovalScope` instead |
| Manual compaction trigger | `/compact` | Unavailable; automatic compaction markers are still rendered |
| Durable session-level model change | `/model` | Per-turn override, labelled "this client only" |
| Read-only policy listing | `/permissions` | Show approvals; rule editing behind a confirmation |
| Grant refusal reason in `PermissionDecisionResult` | "Approve for session/workspace/project" feedback | After approving with a wider scope, state only that the decision was applied; do not claim the grant exists |
| Workspace file listing / search | `@` completion | Complete from paths seen in items |
| User shell command whose output enters context | `!` mode | Not offered |
| Per-category context accounting | `/context` grid | Show totals from `token_usage` and `context_window` only |
| Workspace diff | `/diff` panel | Aggregate `FileChange` items of the session |

---

## 15. Features that should deliberately differ from Claude Code

All **[Recommendation]**.

1. **Own identity.** No mascot, no block-art logo, no borrowed accent colour, no whimsical spinner
   verbs or tips. Craft's activity line states the real state from events ("running `cargo test`",
   "waiting for approval", "recovering runtime"), satisfying PRD 07 §7 ("do not fabricate activity
   indicators").
2. **Detaching is the normal exit.** Claude Code ends its foreground session on exit and prints a
   resume command. In Craft the session is durable and daemon-owned: `/exit` detaches, the status
   line says the session keeps running, and re-attach replays missed events.
3. **Multi-client awareness.** Show other attached clients, mark user messages sent from another
   client, and treat queue edits and approvals as racy shared state with clear conflict messages.
   Claude Code documents that one session in two terminals corrupts the transcript; Craft supports
   it by design.
4. **Approvals from anywhere.** A prompt may be decided by another client or expire. The prompt
   shows requester, risk and expiry, closes itself when decided elsewhere, and a global
   `/approvals` view lists pending requests across sessions, including background ones.
5. **Risk-based defaults and warnings.** Use `risk_level` for default focus and a visible warning.
   Claude Code defaulted to "Yes" for `rm`.
6. **Grant scopes from the protocol.** Offer once / session / workspace / project as the server
   defines them, and show refused grants, instead of pattern strings invented in the client.
7. **Session tree as a first-class view.** Parent, children and forks come from `session.tree`;
   child agents are sessions the user can attach to, not a per-process panel.
8. **Application-owned scrolling and a bounded composer.** Fixes the off-screen composer and
   duplicated scrollback seen in the classic renderer.
9. **Per-item expansion.** Global Ctrl+O is kept, but any single tool result can be expanded.
10. **Informative status line.** Model, workspace, branch, tokens and counts live in the status
    line; Claude Code's default footer shows only the mode.
11. **Narrow layouts are designed, not wrapped.** One-column help and lists below 80 columns; the
    three-column shortcut panel became unreadable at 60.
12. **No client-side settings writes as a side effect.** Approving an action never edits local
    files; grants are server policy. tmux configuration is never written implicitly.
13. **Rendering gaps closed.** Strikethrough rendered, code blocks get a language label and a
    subtle left gutter, long tables degrade to key/value rows.
14. **No local-only transcript entries.** Dialog dismissals are not written into the conversation.

---

## 16. Technical limitations and observations that could not be verified

| Topic | Why | What is known |
|---|---|---|
| Fullscreen (alternate-screen) renderer, in-app scrolling, "Jump to bottom" | The account used the classic renderer; switching requires a setting or an extra environment variable, both outside the mandate | Documented only |
| Mouse: click to expand, wheel, selection, clickable links | tmux can send keys but not realistic mouse input; classic mode requested no mouse reporting | Mode flags observed as 0; behaviour documented only |
| Auto mode with a working classifier; bypass and "don't ask" modes | The gateway does not pass the server-side check; bypass was never enabled | The degraded path was observed |
| Successful compaction and its transcript marker | `/compact` failed twice on this endpoint | Error presentation observed |
| Token-by-token streaming smoothness; interrupt marker in the middle of assistant text | Text arrived in large blocks; three attempts to interrupt mid-text either preceded any output (prompt restored to the composer) or arrived after completion | Interrupt during a tool and before output observed |
| API error and retry presentation, rate-limit and context-limit warnings | Not triggered; forcing them would have meant changing endpoint or model | — |
| Ctrl+B backgrounding, Ctrl+X Ctrl+S "send now", Ctrl+X Ctrl+K, Ctrl+E "show all", Ctrl+G editor, Alt+P, Ctrl+Z | Seen as hints only; not pressed to keep the session and user configuration unchanged | Documented / hinted |
| Prompt suggestions (ghost text), session recap, task checklist content | Never appeared | Documented only |
| Vim mode, custom keybindings, `/color`, saving a model or theme choice | Would persist changes to the user's configuration | Pickers observed, cancelled |
| Image paste, drag and drop, clipboard (OSC 52), focus events, notifications | No graphical terminal or clipboard in the environment | Documented only |
| Actual resume, rewind, fork | Avoided: the only other session was live in another window | Pickers observed |
| Nested subagents, agent teams, the background-session supervisor view | Not triggered; the agents view would have listed the user's real sessions | Footer counter observed |
| True-colour output, hyperlink clickability, behaviour in a real emulator, other platforms | Panes ran under `tmux-256color` without an emulator, on Linux only | 256-colour output and OSC 8 sequences observed |
| Pane title changes during work | Eight samples showed a constant title | Possibly emitted through another channel |
| tmux versions other than 3.6; minimum versions for `-f` filters | Only 3.6 was installed | Pane options from 3.0 per the tmux change log; the rest needs testing on older releases |
| Which stock UI strings change with plugins | The user's plugins, hooks and status line were loaded and could not be disabled without editing configuration | §1.4 lists what was attributed to customisation |

Model behaviour note: the configured model cooperated with every request (tools, background
execution, parallel subagents, plan mode). Thinking time was often 10–70 seconds per step, which
limited how many interactions could be sampled.

---

## Follow-up: animation and motion

This study recorded static screens. Motion was measured separately from timed recordings of the
terminal byte stream and is documented in [`animation-research.md`](animation-research.md):

- frame cadence, the working-indicator glyph loop, the shimmer on the activity word, the pulse and
  colour escalation during long reasoning, counters, and the running-tool blink;
- how prompts, popups, hints, streaming text, resize and focus changes are painted (each discrete
  transition is a single frame);
- the effect of the "Reduce motion" setting;
- a recommended animation system for Craft: one event-loop clock, reusable primitives with exact
  timings, glyph sets and colour-depth variants, and a mapping from Craft events to motion.

Two items in §16 above are refined there: streaming text is appended one complete wrapped line per
frame, and the composer cursor is a non-blinking reverse-video cell that is erased when the
terminal loses focus. Supporting excerpts: `research-captures/60-animation-spinner-frames.txt` and
`research-captures/61-animation-raw-frames.txt`.

---

## Follow-up: agent hub

The agent hub (the screen opened by `claude agents`, also reached from a conversation by pressing
left on an empty composer) was studied separately in [`agent-hub-research.md`](agent-hub-research.md):

- how the hub relates to the conversation (entry points, the hand-off of a session to the background
  supervisor, what the return path restores), its layout at four sizes including the empty state,
  grouping and status vocabulary, the full keymap, peek, reply, dispatch grammar, isolation by
  worktree, and the notification routing described in the official documentation;
- which parts were observed (shell jobs and the hub chrome) and which are documented only, because
  no model-backed background agent could be run (§11 of that document);
- animation measurements of the hub: row glyphs that animate only around output, one write per
  tick whose size grows by about 15 to 20 bytes per animating row, zero bytes when idle, the
  reduced-motion rendering, and the instability of row order;
- a recommended Craft agent hub (§10): the flow from a conversation to the hub and back with
  detach instead of hand-off, derived groups and row columns mapped onto `session.list`,
  `permission.*`, `turn.*` and `session.tree`, a keymap that fits `docs/tui/keybindings.md`, the
  animation specification in the vocabulary of `animation-research.md`, narrow-terminal rules,
  the daemon capabilities that are missing for parity, and a phased plan.

Supporting excerpts: `research-captures/62-agent-hub-layout.txt`,
`research-captures/63-agent-hub-empty-state.txt` and `research-captures/64-agent-hub-rows-four-sizes.txt`.
