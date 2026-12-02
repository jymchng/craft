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
| `ToolCall` of `delegate` (+ its result) | the spawn block `● Agent(<description>) <model>`, then `⎿ Backgrounded agent (↓ to manage · ctrl+o to expand)`; a foreground call is a live block that ends with the report; expanded: the prompt (§16) |
| `ToolCall` of `delegation_message` | `⎿ Message queued for delivery to <id> at its next tool round.` or `⎿ Resuming agent <id>` |
| `AgentResult` (the report that wakes the parent) | the notice `● Agent "<description>" finished · <elapsed>` (`failed`, `stopped`, `timed out` with `✘`/`⊘`), collapsed to `⎿ Report: N lines (ctrl+o to expand)`; expanded: report, structured result, artifacts, all as untrusted plain text |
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

* A result shows **three** lines (configurable) and Claude Code's
  `… +N lines (ctrl+o to expand)`; a collapsed group says
  `Read 3 files (ctrl+o to expand)`. The key in the hint is the one bound to
  `transcript.detail`, so a user override shows up there.
* **Ctrl+O** toggles the detailed view: everything expanded, hidden entries
  shown, each response stamped with its time (UTC) and model; the rule says
  `Showing detailed transcript · ctrl+o to toggle`.
* A **click** on an entry (mouse reporting is on by default) expands or
  collapses it, like Enter on a focused entry.
* **Ctrl+F** searches the rendered transcript (case-insensitive, newest
  match first, at most 1 000 matches): typing edits the query, Enter or
  Ctrl+F goes to the next older match and wraps, the match line is
  highlighted and scrolled into view, Esc closes. **Alt+{** and **Alt+}**
  jump to the previous and next prompt of the user (Claude Code's `{`/`}`
  of transcript mode; plain braces stay text because the composer keeps the
  focus).
* **`/copy [N]`** puts the latest (or Nth latest) response on the clipboard
  as its Markdown source, so copied text has no gutters or box drawing. The
  event loop writes one OSC 52 sequence (cut at 100 KB).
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
* Readline/emacs editing keys, a kill ring (Ctrl+Y yanks, Alt+Y right after
  it cycles to older kills), undo. See [`keybindings.md`](keybindings.md).
* **History** remembers 500 inputs with the workspace and session they were
  sent to. Up at the first line and Down at the last browse the inputs of the
  open session's workspace; the draft being typed is kept and comes back
  after the newest entry (property tested). **Ctrl+R** searches backwards;
  the rule shows `search prompts (this workspace): <query>_` and **Ctrl+S**
  in the search cycles the scope: this workspace, this session, all
  sessions. The history is in memory unless the host passes a
  `PromptHistoryStore` ([`configuration.md`](configuration.md#prompt-history)).
* **Stash** (Ctrl+S, Claude Code's key): puts the draft aside with its
  cursor and collapsed pastes; Ctrl+S on an empty composer brings it back;
  with both a draft and a stash the two swap. With nothing to stash or
  restore, Ctrl+S opens the session browser as it does everywhere else.
* **External editor** (Ctrl+G in the composer, Claude Code's key; the
  palette keeps F2, and Ctrl+G everywhere else): the draft goes to `$VISUAL`
  or `$EDITOR` through an effect run by the event loop, which hands the
  terminal over and takes it back; the result replaces the draft as one undo
  step ([`configuration.md`](configuration.md#external-editor)).
* **Vim mode** (`editor_mode = "vim"`): insert, normal and visual modes;
  the rule above the composer ends with `-- INSERT --`, `-- NORMAL --` or
  `-- VISUAL --` (Claude Code leaves NORMAL blank; Craft names it). Esc
  leaves insert mode instead of interrupting; in normal mode it interrupts
  as usual.
* **`?`** on an empty composer shows a panel of the most used keys, generated
  from the keybinding registry; the status line says `? for shortcuts` while
  the composer is empty and `F1 help` otherwise.
* **Paste** is bracketed and sanitised; a paste longer than eight lines
  (configurable) or 800 bytes becomes Claude Code's placeholder
  `[Pasted text #N +L lines]`, expanded when the message is sent, or in place
  with Alt+V. A 10 000-line paste is one linear pass (tested).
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
  composer, editable (Up on an empty composer, or Alt+Up, takes the newest
  back), removable (`/unqueue`) and sent one by one when the turn ends.
  Alt+S or Ctrl+Enter (or `/steer`) sends the composer text, or the oldest
  queued input, to the running turn *now* with `turn.steer`.
* **Esc** closes the popup, leaves vim insert mode, the transcript or
  history search, the focus or the shortcuts panel, then interrupts the
  running turn and moves queued inputs back into the composer for editing
  (Claude Code's behaviour); it never discards the draft. While a turn runs
  the rule says `esc to interrupt · enter queues · alt+s sends now`. With an
  empty composer and no running turn, a second **Esc** within 800 ms opens
  the rewind picker (`/rewind`, Claude Code's Esc Esc): pick a prompt, then
  restore code and conversation, the conversation only (a fork), or the
  code only; the prompt returns to the composer. An Esc that interrupts a
  turn or brings queued input back never arms the picker. **Ctrl+C** clears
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
| `/tasks, /bashes` | shells and child agents of this session: view, stop, foreground | available |
| `/hub` | every session at a glance (Left twice on an empty composer); the open session keeps running | available |
| `/new [title]` | create a session (no argument: a form with workspace, mode, first message) | available |
| `/clear` | start a new session in the same workspace (history is durable: this one stays in /sessions) | available |
| `/back` | return from a child session to the session it was opened from | available |
| `/interrupt` | stop the turn that is running | available |
| `/cancel` | cancel the running turn and the turns queued on the server | available |
| `/steer [text]` | send guidance to the running turn now (no text: the oldest queued input) | available |
| `/archive` | remove this session from the active listings (asks first) | available |
| `/rename <name>` | give this session a new title (all clients see it) | available |
| `/fork [title]` | continue in a copy of this session | available |
| `/rewind, /checkpoint, /undo` | restore files and/or the conversation to before a prompt (also Esc Esc) | available |
| `/mode <foreground\|background>` | change the execution mode of this session | available |
| `/background` | keep the session working while no client is attached | available |
| `/foreground` | run the session in the foreground again | available |
| `/attach` | Attach to this session | available |
| `/detach` | detach and close the session locally (it keeps running) | available |
| `/history` | load one more page of older conversation | available |
| `/unqueue` | remove every input that is still queued locally | available |
| `/copy [N]` | copy the latest response (or the Nth latest) to the clipboard as Markdown | available |
| `/theme [theme id]` | switch theme (no argument: next theme) | available |
| `/status` | connection, session, pending work and recent notifications | available |
| `/config` | the TUI configuration in effect (set by the host; read-only here) | available |
| `/refresh` | reload sessions, approvals and the open session | available |
| `/stop` | cancel the newest request that is still waiting for the server | available |
| `/retry` | Retry the last failed request | available |
| `/exit, /quit, /q` | leave the TUI; sessions keep running | available |
| `/permissions` | list and edit permission rules | **not available**: Craft needs a read-only way to list policy rules: the only method returning them is the mutating `permission.update_policy` (pending requests are under /approvals) |
| `/plan` | plan first, execute after approval | **not available**: Craft needs a plan mode enforced by the application: a session mode that denies write, shell and git permissions and gates execution on approval |
| `/model [model [effort]]` | choose the model of this session (applies from the next turn) | available |
| `/compact [instructions]` | summarise older conversation to free context (history is kept) | available |
| `/context` | context window, last request size and compaction of this session | available |
| `/usage, /cost` | tokens, requests and cost of this session, per model | available |
| `/diff` | the workspace's uncommitted changes against HEAD, file by file | available |
| `/agents` | the agent types a child can be delegated to (running children: /tasks) | available |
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

The **agent hub** is not an overlay: it is a second primary screen that
replaces the conversation (`Left` twice on an empty composer, `/hub`, or
`craft agents`); see §15.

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
| Agent hub row spinner | 160 ms Unicode, 240 ms ASCII, 320 ms unfocused; at most 12 rows |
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

The agent hub has its own list in §15.8.

## 15. Agent hub (phase 0)

The design is [`agent-hub-research.md`](agent-hub-research.md) §10; this
section describes what is implemented (phase 0 of §10.13: today's protocol,
polling while visible). Code: `screens::agents` (screen, `layout`,
`render`), `state::hub` (UI state and the pure derivation of rows),
`dispatch::hub` (the `←` flow, polling, actions).

### 15.1 Flow

| From | Key | Effect |
|---|---|---|
| Conversation, empty composer (no popup, search or transcript focus) | `Left` | hint `Press ← again for the agent list` for 3 s; any other key cancels it |
| Conversation, within the 3 s | `Left` | `session.detach` (if attached), the subscription closes with its final `event.ack`, the draft, cursor, scroll and expansions are parked, the hub shows with the row selected and a banner `left "<title>" — still running` |
| Conversation, text in the composer | `Left` | cursor movement only |
| Anywhere | `/hub`, palette "Agent hub" | the same as the double `Left` (works with a draft in place) |
| Hub | `Enter` / `Right` on a row | the ordinary open path: `session.attach`, `event.snapshot`, `session.subscribe(after_sequence)`; the parked state of that session comes back when this TUI process parked it |
| Hub reached from a conversation | `Esc` (nothing else to close) | back to that conversation (attached again) |
| `craft agents` (`Entry::Agents`) | `Esc` (nothing else to close) | leaves the TUI; sessions keep running |

Detaching never stops anything: no interrupt, cancel or terminate is sent
(tested). `left_opens_hub = false` turns the double press off. Paste never
arms it (a paste is not a key event); burst detection of scripted keys is not
implemented (key events carry no timestamps).

### 15.2 Groups and rows

Groups, in order: `Pinned` (only when something is pinned), `Needs you`,
`Running`, `Failed` (only when not empty), `Idle`. The group of a session is
derived by `state::hub::group_of` from `Session.status`, its pending
approvals (`permission.list` per waiting session) and this client's "seen"
marker; pins override the group. Archived sessions are not listed (the
sessions browser, Ctrl+S, finds them).

| Group | Sessions | Order (stable) |
|---|---|---|
| Needs you | `waiting_for_approval`, `waiting_for_input`, any session with a pending approval, `failed`/`interrupted` not yet seen | oldest wait first (approval `created_at`, else `updated_at`) |
| Running | `running`, `queued`, `recovering`, a `created` session with a turn or dispatched from this hub | creation time, then id |
| Failed | `failed`, seen | newest first |
| Idle | `completed`, `created` without a turn, `interrupted` seen | last activity, newest first |

"Seen" is client-local: the first session list after start is the baseline
(old failures are not news), and opening or peeking a session marks it seen.
Rows never move because a session printed output. A session with child
agents is **one row** with a `↳N` marker (as the reference interface keeps a
session with sixteen agents as one row): child sessions are listed under
their parent only while it is expanded (`Tab`). A child that waits for the
user moves its parent into `Needs you` with the chip `agent needs you`
(`agents ×N need you`); `Tab` then `Space` on the child opens its approval.

Row columns: selection pointer, state glyph, title (`min(28, 40 %)`, 24 on
small terminals; the `came from` row in bold), attachment badge `● n`
(ASCII `n open`; 80 columns and wider), the literal activity words
(`waiting for approval: <action>`, `running`, `starting`, `done`,
`failed`, ...; hidden below 12 columns), the reason chip of `Needs you`
rows (`approval`, `approval ×2`, `question`, `failed`, `interrupted`), the
child count `↳n` (from the loaded list), the mode `bg`/`sched` (120 columns
and wider), the workspace name (160x50 and wider) and the age, right aligned:
waiting since the oldest approval, running since creation, the frozen run
time of finished rows, nothing for a session that never ran. The counts line
reads `2 need you · 3 running · 1 failed · 12 idle`, or `nothing running`.

### 15.3 Keys (scope `screen:agents`)

The dispatch input has the focus, so printable keys are text; the hub has no
`component:list` scope. `Space`, `Right`, `Home`, `End` and `?` act on the
list only while the input is empty.

| Key | Command | Effect |
|---|---|---|
| Up / Down, PageUp / PageDown, Home / End | `ui.*` | move over rows and group headers |
| Alt+Up / Alt+Down | `agents.group_prev` / `agents.group_next` | previous / next group header |
| Enter | `agents.enter` | text in the input: start it as a session; else open the row, fold or unfold a group, or unfold `… N more` |
| Right | `agents.open` | open the row |
| Space | `agents.peek` | open or close the peek panel (on a waiting row it opens the approval prompt) |
| Tab | `agents.children` | list the child sessions under the row |
| Alt+p | `agents.pin` | pin or unpin (client-local) |
| Alt+r | `agents.rename` | edit the title; Enter saves (`session.update` with `expected_revision`), Esc cancels |
| Alt+x | `agents.stop` | a working row: `session.interrupt`, and a second press within 2 s asks to archive; an idle row: asks to archive (`session.archive`, reversible) |
| Ctrl+f | `agents.find` | filter the loaded rows by title, id or state words; Enter keeps the filter, Esc clears it |
| ? | `agents.help` | help (input empty) |
| Esc | `ui.cancel` | close the peek, clear the filter, clear the input, then return or leave (§15.1) |
| Ctrl+C | `app.clear_or_quit` | clear the input, then the double press leaves |

### 15.4 Peek, approvals and dispatch

The peek panel shows the status, mode, attachments, age and id of the
selected row, its pending approvals, a child-agent summary (count, active, waiting, the first three with
their state; from `session.tree`, asked only when the loaded list shows
children) and the newest transcript
entries (`transcript.get latest`, eight entries, fetched again only when the
session's `last_event_sequence` moved). It takes 40 % of the rows (all of
them under 24 rows); moving the selection moves the peek.

On a row with a pending approval the peek opens **the approval prompt of the
conversation** (`screens::conversation::prompt`) in the panel: the same
options, the same `a`/`s`/`r`/`c`/digit keys, the same rule that a digit
only focuses a high-risk option and Enter confirms. In the hub the prompt
gets every row but three; **approving is refused when the whole request does
not fit** (`dispatch::hub::hub_prompt_fits`): the notice says to open the
session or enlarge the terminal, and rejecting still works. A decision is
followed by an immediate poll, so the row leaves `Needs you` at once; a
decision made by another client shows on the next poll.

Dispatch: `Enter` with text sends `session.create` (title from the first
line, `execution_mode: background`, the workspace and project of the session
the hub was reached from) and, when it returns, `turn.start` with an
idempotency key. The row appears as `starting` in `Running` and is selected;
the hub stays. Under three characters nothing is sent and the text stays. A
failed `session.create` or first turn puts the text back in the input. A
line starting with `/` runs that command instead.

### 15.5 Polling

Only while the hub is visible (current screen, or under an overlay) and the
terminal is at least 40x10: `session.list` (up to three pages of 200, cached
up to 500 rows) every `hub_refresh_secs` (2 s; 10 s unfocused; doubling up to
30 s after failures), then one `permission.list { session_id }` per
`waiting_for_approval` session (at most 32), then the peeked transcript when
it moved. Every action of the hub is followed by an immediate poll. A poll
that brings nothing new does not repaint. When the hub is hidden it sends
nothing (the general background refresh of `refresh_secs` is unchanged).

### 15.6 Motion

One clock and one phase for every row: the hub spinner
(`AnimationSpecs::hub_spinner`, 160 ms per Unicode frame, 240 ms ASCII,
320 ms unfocused) is `frames[elapsed / step mod N]`, so all moving rows show
the same glyph and one paint updates them. Only visible `running` or
`recovering` rows whose `last_activity_at` is under 5 s old move, at most 12
(`MAX_ANIMATED_ROWS`, first in display order); the others show a steady `◐`
(ASCII `~`), `queued` a dim `◇`. `Needs you` rows show a steady `▲`. When no
row moves no frame is scheduled: an empty hub or a hub of finished rows paints
nothing. Ages are redrawn only when a visible label changes (2-second steps
under a minute, then per minute, then 5-minute steps). `reduced` shows a
static `•`, `off` the steady glyph; neither depends on the clock.

### 15.7 Sizes

| Size | Hub |
|---|---|
| 160x50 and wider | three header lines (title, defaults, counts), mode and workspace columns |
| 120x40 | three header lines, mode column |
| 80x24 | counts and defaults lines, attachment badge, banner |
| 60x20 | counts line only; title field 24; activity hidden below 12 columns; glyph and age always shown; the peek replaces the list; hints cut with `…` (Enter and `?` first) |

`Needs you`, `Running`, `Pinned` and `Failed` are listed in full; when the
list does not fit, `Idle` takes the rows left and ends in `… N more` (Enter
unfolds it and the list scrolls). The empty state lists `Needs you`,
`Running` and `Idle` with a description each and a short explanation; at 20
rows only the `Needs you` and `Running` headers remain.

### 15.8 Missing capabilities (agent-hub-research §10.12)

| Hub feature | Phase 0 behaviour | Needs (§10.12) |
|---|---|---|
| Push freshness without polling, notification dedupe across clients | polling while visible; no terminal notifications, no flash on entering `Needs you` | 1 daemon-wide durable feed |
| Approvals of every session in one call | one `permission.list` per waiting session (bounded at 32) | 2 cross-session `permission.list` |
| `Needs you` for failures not yet seen, counts identical in every client | client-local "seen" markers, lost on another machine or restart | 3 per-principal attention and seen state |
| Pins shared between clients, manual order (`Shift+Up/Down`), persisted group mode | pins in memory (`TuiConfig::hub_pins` in, `App::hub_pins` out); no reordering; no directory view (`Alt+g`) | 4 per-principal preferences |
| Dispatch into a fresh git worktree (`/isolate`) | sessions are created in the workspace the hub was reached from | 5 atomic worktree isolation |
| Shell-job rows (`!`) | not available | 6 session-less managed processes |
| Readable titles from a dispatch line | the first line of the text | 7 daemon-side titles |
| Activity column for every row | literal words from `Session.status`; the transcript only in the peek | 8 daemon-kept activity line |
| Cost and token columns | omitted | 9 per-session usage |
| Replying to a running or waiting session from the peek | not offered: open the session | 10 answering `waiting_for_input` (and a reply input in the peek) |
| Approve for the session/workspace from the peek | only the scopes the request lists in `request_payload_summary.offered_scopes`, as in the conversation | 11 offered scopes and grant outcome |
| Child count without loading children | counted from the loaded session list; `session.tree` only for the peeked row | 12 `Session.child_count` |
| `craft agents --workspace <path>` | the hub lists every session | 14 workspace path filter |
| Terminal title `N need you · craft agents`, footer hint `← N need you` in a conversation | not implemented (the conversation does not poll other sessions) | 1, 3 |
| Archive every row of a group, terminate (`Alt+Shift+x`), dispatch-and-attach, `Alt+1..9` | not implemented | (client work, later phase) |

## 16. Child agents in the conversation

Claude Code's subagent display (`docs/research/tui/claude-code-subagents.md`
§2, §3.3, §3.4), built on Craft's durable child sessions. Code:
`screens::subagents` (pill, panel, detail view, `/agents`), `screens::tasks`
(the dialog), `screens::conversation::blocks::agents` (transcript),
`dispatch::subagents` (data, refresh policy, commands), `state::subagents`.

### 16.1 Footer pill and agent panel

Under the composer, while the session has background work:

```text
  ← 1 agent · 3 background tasks · ↓ to manage
  ● main
  ◯ general-purpose Research the parser            1h 0m 0s · ↓ 496.6k tokens
  ◯ explore         Find flaky login tests          55m 0s · ↓ 248.3k tokens
  ▲ plan            needs input · Plan the session API
    ↓ 2 more
```

* `← N agents`: other root sessions waiting for a person (the hub hint);
  `M background tasks`: running processes plus working children
  (descendants included).
* Rows: the panel session's direct children in start order (never by
  activity), five rows, then `↓ N more` (`↑ N more` beside `main` when
  scrolled). Type column padded to the widest type plus `(+N)` = live
  descendants. Activity cell: the child's title (`AgentNode.activity` has
  no progress line yet); `needs input · …` (`▲`) and `waiting on N agents ·
  …` show no counters. Counters: elapsed from the server's `started_at`
  (`14s`, `58m 25s`, `3h 31m 17s`) and `↓ <tokens> tokens` from
  `activity.total_tokens`.
* Retention: a successful child leaves at once; a failed or stopped one
  stays 30 s (`✘`, `⊘`); the viewed child always stays (bold, green `●`).
* Keys: Down on an empty composer focuses the pill (`enter to view tasks`),
  Down again the rows; on a row Enter views the child, `x` stops it (asks
  first), `f` foregrounds it, Esc or Up past the pill returns to the
  composer; typing returns the focus and types. Scope
  `component:agent-panel`, active only while the footer has the focus.
* Hidden while an approval prompt takes the composer's place; the panel
  shrinks on short terminals so the transcript keeps at least six rows.

### 16.2 Tasks dialog, detail view, `/agents`

* `/tasks` (Ctrl+T, Enter on the pill): `N background tasks`, `Shells`
  (`process.list`; read-only until `process.logs`/`process.stop` exist),
  `Background agents` (spawn order, `running · <model>`), collapsed
  `Earlier in this session (N)` (`<title> <type> · started 15h ago`). Enter
  on an agent opens the detail view, `x` stops, `f` foregrounds.
* Detail view: title, `<type> · <elapsed> · <tokens> tokens · <tools> tools ·
  <model>` (and the worktree branch), pending approvals, `Progress` (the
  last five tool calls of `agent.inspect`, `›` on the newest), `Prompt` (two
  lines), the result once finished. Enter (or Space) views the child, `←`
  goes back, Esc closes.
* `/agents` lists agent types: the daemon's documented built-ins and the
  types the server reports for this session's children; it says that no
  method lists agent definitions (`agent.definitions.list` is missing).

### 16.3 Viewing and messaging a child

Viewing a child opens its session in the main view (the session stack
remembers the parent; `main` in the panel or `/back` returns). The panel
keeps listing the parent's children. The rule names the child, the
composer says `Message @<type>…`, and Enter delivers by the child's state:

| Child | Request | Outcome shown |
|---|---|---|
| working, running turn | `turn.steer` on the child's turn | `Message queued for delivery to @<type> at its next tool round` |
| working, no running turn | `turn.start { queue_if_busy }` on the child | same |
| completed, failed, timed out | `agent.delegate { parent, child_session_id, resume_parent: true }` | `Resuming agent @<type>` |
| stopped (cancelled, or stopped from this client) | none | refused; the text stays in the composer |

`f` sets a background child's session to `foreground`
(`session.set_execution_mode`) and views it; switching a running
delegation between awaited and detached has no protocol method yet.

### 16.4 Data and motion

* `agent.list { recursive }` of the panel session: on open, after every
  `agent.*` event (one in flight; events meanwhile ask once more), and every
  `refresh_secs` while the panel shows a working child. The answer replaces
  the set. Without `agent.list` the panel falls back to the delegations of
  the event stream; the dialog also merges `session.tree`.
* `agent.inspect` when the detail view opens and every 2 s while it is open
  on a working child. Nothing polls while hidden.
* Glyphs are static. While a working child's counters are on screen the
  wall-clock tick asks for one redraw per second, and only the digits change
  (test `only_the_digits_repaint_from_one_second_to_the_next`); an idle panel
  causes no redraw and schedules no animation frame.

### 16.5 Protocol gaps found by this wiring

| Gap | Effect |
|---|---|
| No `agent.definitions.list` | `/agents` shows the documented built-ins and the types seen in children |
| No last tool, progress line or tool-call count in `AgentNode.activity` | the panel shows the child's title; the detail view counts tool calls of `agent.inspect`'s last 20 items (`N+` when it was full) |
| No single `agent.message` with `queued`/`resumed` | the client routes over `turn.steer`, `turn.start` and `agent.delegate` |
| Tool result items carry no structured data | the spawn block reads `dlg_`/`ses_` ids from the `delegate` tool's text output |
| No child processes in `AgentNode` | no `waiting on N shells`; only `waiting on N agents` |
| No awaited↔detached switch of a running delegation | `f` foregrounds the child's session and views it |

