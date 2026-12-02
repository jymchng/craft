# Craft TUI design

Status: implements PRD 07 Phase 3 (visual interface) and Phase 4 (interactive
features) on the foundation described in
[`docs/architecture/tui.md`](../architecture/tui.md). The tmux integration
of PRD 07 §8 was descoped and is not part of the TUI.

Sources for every decision: the hands-on study
[`ux-research.md`](ux-research.md) (cited as *research §n*), the animation
study `animation-research.md` (cited as *animation §n*), ADR 0013
(dependencies) and PRD 06/07.

Related: [`keybindings.md`](keybindings.md),
[`configuration.md`](configuration.md).

## 1. Principles

1. **Conversation first.** One transcript column, a one-row header, the
   composer pinned to the bottom, one status row. No sidebar, no boxes around
   messages. Overlays are temporary panels; the approval prompt takes the
   composer's place (research §14.1).
2. **A client, not the application.** The TUI depends on `craft-client` and
   `craft-protocol` only. Everything shown is a projection of server state;
   every change is a protocol call made by the client runner.
3. **Only real data.** No estimated token counts, no context percentage, no
   activity indicator without an event-backed state (PRD 07 §6.5, §7).
4. **Rendering does no work twice and no I/O at all.** Layout is cached per
   block; syntax highlighting runs on a worker; frames are capped.
5. **Own identity.** No borrowed logo, mascot, accent colour, spinner glyphs
   or playful verbs. Labels say what the event stream says.

## 2. Screen layout

```text
craft · <workspace> · <session title>            header, 1 row
<transcript>                                      scrolls, app-owned
<queued inputs, up to 3 rows>
──────────────────────────────────────────────    rule (carries a hint when useful)
❯ <composer, grows to max(3, rows/3)>            or the approval prompt
<notification, 0-2 rows>
<status line>                              F1 help
```

| Region | Module | Notes |
|---|---|---|
| Shell, header, notifications | `layouts` | `shell()` is total for every size; notifications have their own rows and therefore never cover a dialog, a panel or the prompt |
| Status line | `layouts::status` | segments from real data, configurable, dropped from the right |
| Transcript | `screens::conversation::{transcript, blocks}`, `components::transcript` | cached blocks, virtualised drawing |
| Composer, queue | `screens::conversation::composer`, `components::editor` | soft wrap, bounded height, cursor always visible |
| Completion popup | `screens::conversation::completion` | floats over the end of the transcript |
| Approval prompt | `screens::conversation::prompt` | replaces the composer |
| Overlays | `screens::{sessions, new_session, tasks, approvals, palette, info, help}` | panels above the conversation |

The alternate screen is used with application-owned scrolling (research
§14.1): history is replayed on attach and re-laid-out on resize anyway, and a
tall composer can never leave the screen.

## 3. Transcript

### 3.1 What each entry looks like (research §14.2)

Column 0 holds the mark of an entry, the body starts at column 2. Entries are
separated by one blank line. Status is always a glyph **and** a word, never a
colour alone.

| Source | Presentation |
|---|---|
| `UserMessage` | `❯` and the text on a band (`user_band` token); `sent by <author>` when the author is not the session owner |
| `AssistantMessage` + `item.delta` | `●` and Markdown; a caret while it streams |
| `ReasoningSummary` | one dim line `∴ <first line>`; the full text when expanded or in the detailed view |
| `ToolCall` + its `ToolResult` (paired by `tool_call_id`) | one entry: `<glyph> name(args)  <state>  <duration>`, then the output behind `⎿`; live output from `tool.execution.output` while it runs |
| `CommandExecution` | `<glyph> $(command)`, `exit N` in the error style when non-zero, output excerpt |
| consecutive `FileRead` / `SearchResult` | folded: `Read 3 files, ran 1 search`; listed when expanded |
| `FileChange` | `Update(path)  +a −d` and the numbered diff the protocol delivered |
| `ApprovalRequest` | `▲ Waiting for approval: …` while pending; hidden afterwards (detailed view shows it) |
| `ApprovalResponse` | `⊘ Not run · rejected by <who>`; an approval only in the detailed view |
| `AgentDelegation` + `AgentResult` (paired by `delegation_id`) | `<glyph> agent(task)`, the child session id, the child's answer |
| `Error`, a failed turn | `✘ Error · kind`, the message, `(retryable)` only when the flag is set |
| `StatusUpdate` with a compaction request marker (the input of a `session.compact` turn) | `✻ Compaction requested: <instructions>`: a system line, never a user message; `⎿ Compaction skipped: <reason>` under it after `context.compaction_skipped` |
| `StatusUpdate` with a compaction summary marker | `✻ Conversation compacted · 45.2k → 3.1k tokens · N items summarised` (tokens from `context.compacted`, else from the summary); `· automatic` for an automatic compaction |
| `StatusUpdate`, older transcript entries, unknown kinds | dim line with the raw kind and the fallback text (machine markers `<!-- … -->` are never shown) |
| end of a turn | dim summary: duration, tokens and cost when the turn reports them; `turn interrupted` / `turn cancelled` |

Tool states map one to one onto PRD 07 §6.3:

| State | Unicode | ASCII | Label |
|---|---|---|---|
| pending | `◇` | `o` | pending |
| running | `◆` (blinks with `◇`) | `*` (`o`) | running, plus the elapsed time from the item's `created_at` |
| completed | `✔` | `ok` | none |
| failed | `✘` | `x` | failed |
| cancelled | `⊘` | `-` | cancelled |
| waiting for approval | `▲` | `!` | waiting for approval |

### 3.2 Progressive disclosure

* A result shows **three** lines (configurable) and `… +N lines`.
* **Ctrl+O** toggles the detailed view: everything expanded, hidden entries
  shown.
* **Ctrl+Up / Ctrl+Down** (or Alt+K / Alt+J) move a focus over the entries
  that can be expanded; **Enter** expands only the focused one; **Tab** opens
  the child session of a delegation; **Esc** leaves the focus.
* Output is bounded twice: at most 256 KiB of an output is looked at and an
  expanded entry shows at most 400 lines, with a note about the rest.
* Tool output is untrusted: ANSI colours are kept (`ansi-to-tui`), every
  other escape sequence and control character is removed, a carriage return
  keeps the final state of its line.

**Full output on demand is not implemented.** A truncated result
(`ToolResultPayload::truncated`) says so. Fetching the complete output needs
`tool_invocation.get`, which takes a `ToolInvocationId`; items carry a
`ToolExecutionId`, and no method maps one to the other without listing every
invocation of the session. See §12.

### 3.3 Markdown

`components::markdown` renders `pulldown-cmark` events itself: headings,
bold, italic, strikethrough, inline code, fenced code with a language label
and a gutter, nested and numbered lists, task lists, block quotes with a bar
on every line, rules, tables, links as `text (url)`, images as
`[image: alt] (url)`.

* **Tables** render as a grid when they fit and as `header: value` rows per
  record when they do not (research §14.6). Nothing scrolls sideways.
* **Width guarantee**: no rendered line is wider than the viewport (property
  tested for widths from 2 cells, with CJK and emoji).
* **Streaming**: the source is cut at stable boundaries (a blank line outside
  a fence, followed by a line that starts a new top-level block). Everything
  before the last boundary is rendered once and kept; only the open block is
  parsed again per delta. An unterminated fence is code so far and is not
  queued for highlighting until it closes. Link reference definitions that
  appear after the block that uses them are not resolved while streaming; the
  final render (one parse of the whole message) resolves them.

### 3.4 Syntax highlighting

`components::highlight` uses `syntect` (pure Rust features, no C
dependency) for parsing only. Scopes are mapped to seven token classes and
the classes to theme tokens (`syn_keyword`, `syn_string`, …), so highlighting
follows the theme and degrades with the colour depth.

Highlighting never runs on the render path: a render looks a block up; a miss
queues it and draws it plain; the event loop runs the queue on a blocking
worker and asks for a redraw. Bounds: blocks over 64 KiB, 3 000 lines or with
a line over 2 000 bytes are not highlighted; the queue holds 64 jobs, the
cache 256 results or 4 MiB of source.

### 3.5 Virtualisation and scrolling

The transcript is a list of blocks of wrapped lines, each with a signature of
its inputs (`components::transcript`). A rebuild reuses every block whose
signature is unchanged; drawing copies only the visible lines.

* A frame in which nothing changed compares two numbers.
* An event re-renders the block it touches.
* A resize or theme change re-renders every block once.

Scrolling is anchored: `scroll` counts lines up from the newest content and
`scroll_total` remembers the transcript length it refers to, so content
arriving below a scrolled-up view does not move it. At the tail the view
follows. Scrolled up, the bottom-right corner shows `↓ N new (End follows)`.
PgUp/PgDn, Ctrl+Home/End, Home/End on an empty composer and the mouse wheel
scroll.

## 4. Composer (research §14.3)

* **Enter submits.** Ctrl+J, Alt+Enter and a backslash followed by Enter
  insert a new line. Shift+Enter inserts a new line when the terminal
  implements the kitty keyboard protocol (asked at start-up, enabled with
  `DISAMBIGUATE_ESCAPE_CODES`); the help screen states which case applies.
  This replaces the foundation's "Enter is a new line".
* Soft wrap; height grows to `max(3, rows / 3)` (configurable), then the
  field scrolls and keeps the cursor row visible.
* Readline/emacs editing keys, kill and yank, undo, history at the first and
  last line, Ctrl+R history search. See [`keybindings.md`](keybindings.md).
* **Paste** is bracketed and sanitised; a paste longer than eight lines
  (configurable) becomes a placeholder `[paste #n: N lines]` that is expanded
  when the message is sent, or in place with Alt+V.
* **`/` completion**: two columns (name with arguments, description), the
  selected row always shows its description, `↓ N more`. Unavailable commands
  are listed dimmed with the reason. Enter runs an exact or prefix match;
  a misspelt name gets "did you mean …".
* **`@` completion** lists the session's workspace through the daemon
  (`workspace.list_files`, run by the workspace's executor, so it works when
  the TUI is on another machine; sensitive paths such as `.env` are filtered
  by the daemon). The directory part of the token is the `prefix`
  (`@src/ma` lists `src/`, with `include_directories`); the rest is matched
  fuzzily over the path, file names first. The request is debounced by
  150 ms on the state clock and cached per prefix (8 prefixes, 5 000 entries
  each); further pages (`next_cursor`, 500 entries each, at most 10) are
  followed only while the popup has fewer matches than rows. The note says
  where candidates come from (`workspace files (.gitignore applies)` for a
  git listing) and asks to type a directory when the daemon's scan was
  `truncated`. A directory is inserted as `@dir/` and keeps the popup open;
  a file as `@path `. On submit the text is sent as it is: `turn.start` has
  no file-reference input kind (§14). Without the method, or when the
  workspace cannot be listed, the popup falls back to paths seen in the
  session's file reads and changes and says so.
* **Queue**: input submitted while a turn runs is queued, shown above the
  composer, editable (Alt+Up), removable (`/unqueue`) and sent one by one
  when the turn ends. Alt+S or Ctrl+Enter (or `/steer`) sends the composer
  text, or the oldest queued input, to the running turn *now* with
  `turn.steer`.
* **Esc** closes the popup, leaves history search or the focus, then
  interrupts the running turn; it never discards the draft. **Ctrl+C** clears
  the draft (Up brings it back) and, with nothing to clear, asks for a second
  press within 800 ms to leave. Leaving detaches: it never stops a session.
* Draft, cursor, scroll position, expansions and collapsed pastes are parked
  per session and survive overlays, session switches and reconnects.

Deliberate difference from the research: queued input stays **local** to
this TUI instead of using `turn.start{queue_if_busy}`. A local queue can be
edited and removed without a racy cancel of a durable queued turn; the status
line and the queue rows state that these inputs are not sent yet.

## 5. Approval prompt (research §14.2, §15.4 to §15.6)

The prompt replaces the composer while an approval of the open session is
pending (or when one is opened from `/approvals`).

* Title from `requested_permissions`; requester from `requesting_agent`;
  subject from `action_description` and `request_payload_summary`
  (`command`, `path`, `url`, `reason` first); countdown from `expires_at`.
* Options come from the request: *Approve once* always, *Approve for this
  session / workspace / project* only when the server lists the scope under
  `request_payload_summary.offered_scopes`, *Reject*. An optional comment
  (`c`) is sent with either decision.
* Default focus by `risk_level`: approve once for low and medium;
  **Reject** for high, critical and unknown, which also show a warning row.
  For such a request a digit only moves the focus; Enter confirms.
* The prompt closes by itself when the approval is decided elsewhere or
  expires, and a notification says who decided.
* When this client may not decide (the capability is not negotiated, or its
  attachment is an observer or editor) the request is shown read-only.
* `1 of N` when several are pending; the status line carries the count.
* The title, the options and the key hints are always visible; the subject
  takes the rows that are left. Below 40x10 the "terminal too small" notice
  names the pending action and the keys still work.
* After approving with a wider scope the TUI says the decision was applied
  and that the server does not report whether the grant was created
  (`PermissionDecisionResult` has no such field).

## 6. Status line (research §14.4)

Each segment has a real source and is omitted when it has no value. The
segments and their order are configuration; segments are dropped from the
right when the row is narrow. A connection problem is always first.

| Segment | Source | Shown when |
|---|---|---|
| `state` | the activity derived from the projection (below), else `Session.status` | always |
| `elapsed` | `Turn.started_at` of the running turn and the wall clock | a turn runs |
| `approvals` | pending approvals of the open session (events) and of others (`permission.list`) | more than 0 |
| `model` | `SessionConfig.model`, else the last `AssistantMessagePayload.model` | known |
| `context` | `session.context`: `N% context left` = 100 − `last_input_tokens` / window (the model's `context_window`, capped by `max_context_tokens`); warning style once the share reaches `compaction_threshold` (80 % without one) | the last request filled at least half of the window and both numbers are known |
| `queue` | inputs queued locally | more than 0 |
| `workspace` | `Workspace.working_directory` and `git_branch` (`workspace.get`) | the session has a workspace |
| `processes` | running processes (`process.*` events, `process.list`) | more than 0 |
| `agents` | working delegations (`agent.*` events) | more than 0 |
| `tokens` | `Turn.token_usage` of the last turn that reports it | after such a turn |
| `cost` | `Turn.cost_usage` | present |
| `mode` | `Session.execution_mode` | not foreground |
| `attachment` | this client's attachment | viewing without being attached |
| `clients` | `Session.attached_clients` minus one | more than 0 |
| `loading` | a request the user is waiting for | in flight |
| `connection` | client and stream state | always; moved to the front when not healthy |

Activity labels are literal: `waiting for model`, `responding`, `reasoning`,
`running <tool>`, `waiting for approval`, `recovering runtime`,
`reconnecting`, `replaying events` (animation §8.4, §8.5).

The context segment is refreshed after `turn.completed`, `turn.failed`,
`session.updated` and `context.compacted` (live events only) and when a
session opens. Claude Code says "left until auto-compact"; Craft cannot,
because the auto-compact point is a fraction of the runtime's input budget
(window minus output reservation, safety margin and fixed overhead), which
`session.context` does not report in tokens (§14). The segment therefore
measures against the window and never estimates.

Not shown, because Craft has no source: a per-category context breakdown,
rate limits, an approval-mode indicator, lines added or removed in the
session.

## 7. Commands

Commands live in one registry (`commands`); keys, slash commands and the
palette resolve through it. Each has an id, title, description, argument
synopsis, completer, availability condition and handler.

<!-- generated:commands -->
| Command | What it does | Availability |
|---|---|---|
| `/help` | show keys and commands | available |
| `/sessions` | recent, active, waiting and background sessions | available |
| `/resume [session id], /open` | open a previous session (no argument: pick from the list) | available |
| `/approvals` | approvals waiting in any session | available |
| `/tasks` | processes of this session and its child agents | available |
| `/agents` | child agents of this session; Enter opens one | available |
| `/new [title]` | create a session (no argument: a form with workspace, mode, first message) | available |
| `/clear` | start a new session in the same workspace (history is durable: this one stays in /sessions) | available |
| `/back` | return from a child session to the session it was opened from | available |
| `/interrupt` | stop the turn that is running | available |
| `/cancel` | cancel the running turn and the turns queued on the server | available |
| `/steer [text]` | send guidance to the running turn now (no text: the oldest queued input) | available |
| `/archive` | remove this session from the active listings (asks first) | available |
| `/fork [title]` | continue in a copy of this session | available |
| `/mode <foreground\|background>` | change the execution mode of this session | available |
| `/background` | keep the session working while no client is attached | available |
| `/foreground` | run the session in the foreground again | available |
| `/attach` | Attach to this session | available |
| `/detach` | detach and close the session locally (it keeps running) | available |
| `/history` | load one more page of older conversation | available |
| `/unqueue` | remove every input that is still queued locally | available |
| `/theme [theme id]` | switch theme (no argument: next theme) | available |
| `/status` | connection, session, pending work and recent notifications | available |
| `/config` | the TUI configuration in effect (set by the host; read-only here) | available |
| `/refresh` | reload sessions, approvals and the open session | available |
| `/stop` | cancel the newest request that is still waiting for the server | available |
| `/retry` | Retry the last failed request | available |
| `/exit, /quit, /q` | leave the TUI; sessions keep running | available |
| `/permissions` | list and edit permission rules | **not available**: Craft needs a read-only way to list policy rules: the only method returning them is the mutating `permission.update_policy` (pending requests are under /approvals) |
| `/plan` | plan first, execute after approval | **not available**: Craft needs a plan mode enforced by the application: a session mode that denies write, shell and git permissions and gates execution on approval |
| `/model [[provider/]model [effort] \| default]` | choose the model of this session (applies from the next turn) | available |
| `/compact [instructions]` | summarise older conversation to free context (history is kept) | available |
| `/context` | context window, last request size and compaction of this session | available |
| `/usage, /cost` | tokens, requests and cost of this session, per model | available |
| `/diff` | the workspace's uncommitted changes against HEAD, file by file | available |
<!-- /generated:commands -->

Unknown commands produce `unknown command … (did you mean /x?)`.

The **palette** (F2 or Ctrl+G) searches every command with the registry's
fuzzy scorer, shows the slash name and the key, lists recently used commands
first, and keeps unavailable commands visible with the reason.

`/clear` does not delete anything: history is durable server state. It starts
a new session in the same project and workspace and says so.

## 8. Navigation

| Overlay | Opens with | Content |
|---|---|---|
| Sessions | Ctrl+S, `/sessions`, `/resume` | filters *recent / active / waiting / background* (Tab), search (`/`), open (Enter), new (`n`), archive with confirmation (`x`) |
| New session | `/new`, `n` in the browser | title, workspace (from `workspace.list`), project, execution mode, first message |
| Tasks | Ctrl+T, `/tasks`, `/agents` | processes (`process.list`) and child agents (`session.tree`); Enter opens a child session |
| Approvals | Alt+A, `/approvals` | pending approvals of every session |
| Commands | F2, Ctrl+G | the palette |
| Status and configuration | `/status`, `/config` | connection, session, notification log; the configuration in effect |
| Select model | `/model`, Alt+P | rows from `model.list`: `provider/id`, name, context window, capability tags, `✔` on the current model; ←/→ choose the effort for a `reasoning` model (`default` clears it); Enter sends `session.set_model` with only what changed and says "applies from the next turn"; Esc says "Kept model as …". `/model [provider/]model [effort]` and `/model default` skip the picker |
| Uncommitted changes | `/diff` | `workspace.status` (branch, ↑ahead ↓behind, one row per file: `M`/`A`/`D`/`R`/`?` code, `untracked` badge, `+a -d` or `binary` from `workspace.diff`); Enter or → opens a file's numbered, coloured diff; ← or Esc goes back, Esc again closes. A file cut at the size cap says `diff truncated at the daemon's size cap`; one the whole-tree budget left out is fetched alone. `-32009` shows the daemon's reason (`No diff: …`) |
| Context and usage | `/context`, `/usage`, `/cost` | tab **Context** (`session.context`: model and where it comes from, window, max output, last request size and share of the window, cache, compaction strategy and threshold, last summary) and tab **Usage** (`session.usage`: cost, requests, tokens with cache share, per provider and model). Unknown values read `unknown`; a zero cost with requests says no price was reported |
| Help | F1, `/help` | keys and commands, generated from the registries |

Opening a child session remembers the parent; `/back` returns to it. The
header shows `child N` while inside a child. Fork (`/fork`), archive
(`/archive`) and execution mode (`/mode`, `/background`, `/foreground`) act
on the open session.

## 9. Notifications

Notifications appear in up to two rows between the body and the status line:
they never cover a dialog, a panel or the prompt (this fixes the foundation's
floating toasts). Lifetimes follow animation §8.3: information four seconds,
warnings six, **errors until dismissed** (Esc, or sending the next message),
double-press hints 800 ms. Every notification is also kept in a log that
`/status` shows, so nothing that was shown briefly is lost.

## 10. Motion

One animation clock, owned by the event loop (`animation`). All values below
are the recommendations of `animation-research.md` §8, which derives them
from measurements of the reference interface; they live in one table,
`AnimationSpecs::RESEARCH`, and nothing else in the code names a duration.

<!-- generated:animation -->
| Parameter | Value |
|---|---|
| Animation tick | 80 ms |
| Animation tick on a slow link | 160 ms |
| Paint cap (content redraw) | 33 ms |
| Unfocused freeze after | 2000 ms |
| Spinner frames (Unicode) | `⠋ ⠙ ⠹ ⠸ ⠼ ⠴ ⠦ ⠧ ⠇ ⠏` at 80 ms |
| Spinner frames (ASCII) | `- \ \| /` at 120 ms |
| Spinner while unfocused | 320 ms |
| Spinner, reduced motion | `•` / `*` static |
| Sweep width | 4 cells |
| Sweep speed, 24-bit colour | 40 ms per cell |
| Sweep speed, 256 colours | 80 ms per cell |
| Sweep period | 3000 ms |
| Running marker blink | 500 ms / 500 ms |
| Completion flash, success | 240 ms |
| Completion flash, failure | 400 ms |
| Notification, double-press hint | 800 ms |
| Notification, information | 4000 ms |
| Notification, warning | 6000 ms |
| Notification, error | until dismissed |
| Streaming caret | `▍` / `_`, 530 ms on / 530 ms off |
| Counter easing | none |
<!-- /generated:animation -->

**Rules** (animation §8.1, §8.2, §8.4, §8.6):

* A frame is scheduled only while `animation::demand` reports motion bound
  to real state. An idle screen arms no animation timer and paints nothing.
  (One 250 ms housekeeping tick remains for the periodic refresh, the
  connection state and notification expiry, because the SDK cannot be
  awaited for connection changes and the server has no global notification
  stream. It repaints only when something on screen depends on the time.)
* The clock advances by the time that really passed. A late frame shows the
  later phase; nothing queues.
* Paints are capped at one per 33 ms. A burst of stream deltas, an animation
  tick and a key press inside one window produce one paint.
* Elapsed times (the turn, a running tool) come from server timestamps and
  the wall clock, so two clients show the same number; they update once per
  second and need no animation frame.
* While history is replayed after an attach or a reconnect only the
  `replaying events` indicator moves, and completions are not flashed.
* After two seconds without focus the sweep, the blink and the caret freeze
  in their visible state and the spinner slows down.
* When three paints in a row take longer than a tick the link is treated as
  slow: the tick widens and the sweep is dropped.
* On terminals known to implement synchronized output (mode 2026) each paint
  is wrapped in begin/end. crossterm cannot query the mode, so support is
  inferred from the terminal's identity.

| State (source) | Motion | Stops when |
|---|---|---|
| turn running (`turn.started`) | spinner and literal label in the status line, sweep over the label, elapsed ticker | the turn ends |
| assistant text streaming (`item.delta`) | caret after the text, steady while text arrives | the item completes |
| tool running (item in progress) | blinking marker, elapsed time | the item completes, fails or is cancelled |
| tool finished | flash of the marker (240 ms, 400 ms after a failure) | the flash ends |
| waiting for approval | **steady** `▲`; nothing spins while a person decides | decided or expired |
| runtime recovering | spinner, `recovering runtime` | the runtime runs again |
| reconnecting / replaying | spinner on the connection segment | live again |
| popups, prompts, notifications | appear and leave in one frame | — |

**Modes** (`TuiConfig::animations`): `full`; `reduced` makes every indicator
static (the spinner becomes `•`) while the elapsed counters keep updating;
`off` uses the plain state glyphs and makes the output independent of the
animation clock. `reduced_motion` forces at most `reduced`, and terminals
without colour or Unicode get `reduced` instead of `full`.

Not implemented from the study: a live token counter is not possible (usage
is reported per turn); `next_deadline` scheduling per primitive (the clock
ticks at 80 ms while anything animates instead of sleeping until the next
visible change); the `CRAFT_REDUCED_MOTION` environment variable (the TUI
reads no environment for configuration: the host sets `reduced_motion`).

## 11. Responsive behaviour (research §14.6)

| Size | Behaviour |
|---|---|
| below 40x10 | one notice, the pending approval and its keys |
| 60x20 | full-width transcript; tables fall back to rows; diffs keep one line of context; composer up to 6 rows; the status line keeps state, approvals and model; lists show details on the selected row only |
| 80x24 | diffs with full context; two-column lists |
| 120x40 and wider | prose is capped at 100 columns (configurable); overlays get a margin |

Geometry functions are total: tests render every screen at 60x20, 80x24,
120x40 and 160x50 and at degenerate sizes and assert the header, the status
line, the composer and the approval options.

## 12. Theming and accessibility

* Render code uses semantic tokens only (`themes::Theme`); no colour is
  written anywhere else. Tool output keeps the colours the tool printed.
* Built in: `dark` (default), `light`, `high-contrast`, `monochrome`. Custom
  themes are validated; an invalid one is rejected with one issue per
  problem.
* Colour depth: 24-bit themes are adapted to 256 colours, to 16 colours
  (subtle backgrounds are dropped rather than replaced by a loud one) and to
  no colour (the monochrome theme) from `COLORTERM`, `TERM` and `NO_COLOR`.
* Every glyph has an ASCII fallback (`themes::Glyphs`), selected when the
  locale is not UTF-8 or by configuration.
* Status is a glyph and a word; the focus is reverse video; the monochrome
  theme uses bold, dim, underline and reverse only.
* Motion can be reduced or switched off (§10); nothing depends on it.
* Every action has a key; the mouse wheel is an extra.

## 13. Measured performance

`cargo bench -p craft-tui` (criterion, release build, 120x40, ten samples
each). Measured on the shared development machine while other builds were
running, so the intervals are wide; these are measurements, not targets.

<!-- bench-results -->
| Benchmark | Median | 95 % interval |
|---|---|---|
| first frame of a long conversation, cold cache (every block laid out) | 219 ms | 173 to 266 ms |
| frame when nothing changed | 7.0 ms | 5.4 to 8.7 ms |
| key press in the composer and the frame after it | 8.7 ms | 7.3 to 9.8 ms |
| one streamed delta and the frame after it | 35 ms | 25 to 52 ms |
| one animation tick and the frame after it | 6.8 ms | 4.9 to 8.9 ms |
| page up and the frame after it | 5.3 ms | 4.5 to 6.2 ms |
| 10 000 `item.delta` events reduced into the projection, no frames | 132 ms (about 76 000 events/s) | 99 to 160 ms |
| the same 10 000 events with a frame every 330 events (30 fps at 10 000 events/s) | 313 ms | 244 to 399 ms |
<!-- /bench-results -->

Reading the numbers:

* The "frame" figures include creating a `TestBackend` terminal and turning
  the buffer into a string, which a real terminal does not do.
* The conversation benchmark feeds 5 000 items. The projection keeps the
  newest 2 000 (`MAX_ITEMS`; older ones are loaded with `/history`), so 2 000
  items are laid out. The bound is the foundation's and was not changed.
* A changed frame costs more than an unchanged one because a rebuild
  enumerates every entry and compares its signature before it re-renders the
  one block that changed. That pass is linear in the number of loaded items
  and is the next thing to make incremental; at the 33 ms paint cap a stream
  of deltas is coalesced into one such rebuild per frame.
* A stream of 10 000 events per second is taken in with frames in about a
  third of real time.

## 14. Capabilities Craft is missing

| Missing | Effect in the TUI |
|---|---|
| Read-only listing of permission rules | `/permissions` is listed as unavailable |
| Plan mode enforced by the application | `/plan` is listed as unavailable; no cosmetic toggle |
| A file-reference input kind on `turn.start` | `@path` mentions are sent as text; the agent resolves them with its file tools |
| The auto-compact point in tokens (`session.context`) | the context segment measures against the window instead of "left until auto-compact" |
| A per-category context breakdown | `/context` lists totals only and says so |
| An "unpriced" marker for `cost_micros` | a zero cost with requests is shown with "no price reported" |
| Case-insensitive server-side path matching (`glob` is case-sensitive) | `@` lists by directory prefix and filters on the client |
| A typed item for compaction requests and summaries | the TUI reads the `<!--craft.context.compact_request/v1 …-->` and `<!--craft.context.summary/v1 …-->` markers of `status_update` items |
| Offered approval scopes as a field of `ApprovalRequest` | read from `request_payload_summary.offered_scopes` |
| Grant outcome in `PermissionDecisionResult` | the TUI does not claim a wider grant exists |
| `ToolExecutionId` to `ToolInvocationId` lookup (or the full output on the item) | no "fetch full output" |
| Unsequenced stream updates (`SessionEvent::Stream`) | deltas arrive as durable `item.delta` events; the intake adapter (`client::intake`) and `StreamEvent::Delta` are ready for the live channel |
| Awaitable connection state, server-wide notification stream | a 250 ms housekeeping tick and a periodic refresh |

### 14.1 Provided by the daemon and wired in the TUI

The daemon implements these capabilities (`docs/api/requests.md`) and the
TUI uses them. Each command is offered only when the method list the server
announces (`ServerCapabilities::methods`, also `system.capabilities`)
contains its method (`Caps::controls`); otherwise it stays listed, dimmed,
naming the missing method. Session rename and the Agent hub usage column are
other work packages. The table is the daemon engineer's wiring plan; what the
TUI does is described in §3.1 (compaction lines), §4 (`@`), §6 (context
segment) and §8 (model picker, diff, context and usage overlays).

| TUI feature | Method(s) | Wiring notes |
|---|---|---|
| `/model` | `model.list`, `session.set_model` | Picker from `model.list` (context window, capability tags). Send only what changed (`model`, `provider`, `reasoning_effort`; `null` resets to the default). Errors carry `details.code` (`unknown_model`, `unknown_provider`, `reasoning_unsupported`). Say "from the next turn": a running turn keeps its model. React to `session.updated` with `changed_fields` containing `config.model`. |
| `/compact [instructions]` | `session.compact` | `keyed`: send an idempotency key. Refused with `-32005` while a turn is active or queued (show "after the current turn"). Progress is an ordinary turn (`turn.started` / `turn.completed`); the outcome is the `context.compacted` event (`tokens_before` → `tokens_after`) or `context.compaction_skipped`. Render the compaction turn's `status_update` input as a system line, not as a user message. |
| Context-usage segment | `session.context` | Show `last_input_tokens / context_window` and the auto-compact point (`compaction_threshold` is a fraction of the input budget). Absent values mean unknown: hide the segment, never estimate. Refresh after `turn.completed`, `session.updated` and `context.compacted`. |
| `@` file completion | `workspace.list_files` | Pass the typed fragment as `prefix` (or a `glob`), `include_directories: true`, a small `limit`; follow `next_cursor` only on demand. `source` tells whether `.gitignore` applied; `truncated` means narrow the prefix. |
| `/diff` | `workspace.status`, `workspace.diff` | Summary from `files[].additions/deletions`, per-file unified text from `diff` (already redacted; may be `truncated`). `-32009` with `details.reason` for a non-git workspace. |
| Agent hub usage column, `/cost` | `session.usage` | Totals and per-model rows from durable usage records (`cost_micros` in micro-USD). |
| Session rename | `session.update` (`title`) | Already available; no new method. |
