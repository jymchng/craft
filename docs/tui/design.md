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
<queued inputs, dimmed, up to 3, and a `⎿  Queued · …` row>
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
| `CompactionRequest` (the input of a `session.compact` turn), or a `StatusUpdate` with the legacy compaction request marker | `✻ Compaction requested: <instructions>`: a system line, never a user message; `⎿ Compaction skipped: <reason>` under it when the turn's durable skip record (`StatusUpdate` with `phase: "compaction_skipped"`) exists, else after a live `context.compaction_skipped` from a daemon that writes no record |
| `CompactionSummary`, or a `StatusUpdate` with the legacy compaction summary marker | `✻ Conversation compacted · 45.2k → 3.1k tokens · N items summarised` (tokens from `context.compacted`, else from the summary); `· automatic` for an automatic compaction |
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
* **Up and Down move by displayed row.** The editor knows the width of the
  field (`Editor::set_wrap_width`, set by the conversation screen from the
  terminal width) and shares its row computation with the layout
  (`editor::wrap_line_with_cursor`), so what is drawn and what the keys walk
  through cannot differ. The column is kept (in display cells) across short
  and blank rows until another key moves the cursor. Ctrl+P and Ctrl+N are
  bound to the same commands as Up and Down.
* **History** remembers 500 inputs with the workspace and session they were
  sent to. Up from the first displayed row and Down from the last browse the
  inputs of the open session's workspace, those of the open session first
  and then the other sessions', each by time; the draft being typed is kept and
  comes back after the newest entry, and an edit made to a recalled entry
  stays with that entry until the input is sent or cleared (both property
  tested). While an entry is shown the rule reads `History n/m`, the oldest
  being 1. An entry reached with Up has the cursor at its end, one reached
  with Down at its start, so the same key keeps walking. A recalled entry
  opens no `/` or `@` popup until it is edited. An input enters the history
  when it is sent (directly, from the queue, or into the running turn) or
  taken back from the queue, never while it is only queued. A draft
  cleared with Ctrl+C or Esc Esc is kept for Up as well (pasted text
  included), in memory only: the newest ten, never in the store. **Ctrl+R**
  searches backwards; the rule shows
  `search prompts (this workspace): <query>_` and **Ctrl+S** in the search
  cycles the scope: this workspace, this session, all sessions. Enter sends
  the match, Tab and Esc keep it for editing, Ctrl+C (or Backspace on an
  empty query) cancels and restores the input. The history is in memory
  unless the host passes a `PromptHistoryStore`
  ([`configuration.md`](configuration.md#prompt-history)).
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
  a file as `@path `. On submit the text is sent as it is, and each `@path`
  mention the completion has listed (a listed file, or a directory some
  listed entry lies under) also goes to `turn.start` as a `file_reference`
  input, at most 16. `@path#L10-20` asks for lines 10 to 20 and `@path#L10`
  for line 10; trailing punctuation (`@src/lib.rs,`) is ignored. The daemon
  attaches the file's content (or the directory's listing) for the model.
  Mentions the completion has not listed stay plain text, so a path the
  daemon would refuse never blocks the message (`state/controls.rs`
  `file_references`). Without the method, or when the workspace cannot be
  listed, the popup falls back to paths seen in the session's file reads and
  changes and says so.
* **Queue**: input submitted while a turn runs is queued. The queued
  inputs are listed at the end of the conversation the way Claude Code
  lists them: dimmed, the oldest under a `❯`, one row each (three at most,
  the rest counted), then `⎿  Queued · ctrl+x ctrl+s to send now` with the
  keys taken from the registry. While something is queued the empty
  composer's placeholder is `Press up to edit queued messages`.
  * *Take back*: Up from the first displayed row (Alt+Up from any row)
    moves **every** queued input into the composer, one per line in queue
    order, ahead of the draft; the cursor is left after the queued block.
    Enter queues the result again as one input; `/unqueue` drops the queue.
    A queued input keeps its collapsed pastes: the list and a take back
    show the `[Pasted text #N +L lines]` placeholder, and the full text is
    what is sent. An input that cannot be queued (the queue is full) or
    sent comes back into the composer as typed, placeholders included.
  * *Delivery inside the turn*: when a tool result arrives after an input
    was queued, and no tool call of the turn is still open, the inputs
    queued before it are sent into the running turn as **one** `turn.steer`
    (texts joined by line breaks). The runtime reads a steer at exactly that
    tool-round boundary, so the model sees the message before its next
    step. A refused steer puts the text back at the head of the queue.
  * *Delivery at the end of the turn*: what is still queued goes out as
    **one** `turn.start`, joined by line breaks in typing order. A queued
    skill activation (`/skill-name`) is a command: it is never merged or
    steered and runs as a turn of its own.
  * *Send now* (Ctrl+X Ctrl+S, Ctrl+Enter where the terminal reports it,
    Alt+S, `/steer`): the queued inputs go to the running turn at once and
    the draft queues behind them; with nothing queued the draft itself is
    steered.
* **Esc** closes the popup, leaves vim insert mode, the transcript or
  history search, the focus or the shortcuts panel, then interrupts the
  running turn. Interrupting keeps the queue and the draft (Claude Code
  2.1.333): the queued inputs are sent as the next message once the turn has
  stopped. Interrupting a turn that has produced nothing yet puts its prompt
  back into an empty composer. After this client interrupted a turn, the
  first Up on an empty composer gives that turn's prompt back, also when it
  was sent by another client or as merged queued inputs; the next Up walks
  the history. Claude Code also rewinds the conversation in that step;
  craft's conversation rewind is a fork (ADR 0021), which an arrow key must
  not start, so the interrupted turn stays (an in-place rewind is daemon
  work). While a turn runs the rule says
  `esc to interrupt · enter queues · ctrl+x ctrl+s sends now`. With a draft
  and no running turn, the first **Esc** shows `esc again to clear` and a
  second one within 800 ms clears the draft, which is kept for Up (a cleared
  draft, see History); a single Esc never discards the draft. With an empty
  composer and no running turn, a second **Esc** within 800 ms opens the
  rewind picker (`/rewind`, Claude Code's Esc Esc): pick a prompt, then
  restore code and conversation, the conversation only (a fork), or the
  code only; the prompt returns to the composer. An Esc that interrupts a
  turn never arms either. **Ctrl+C** clears the draft (Up brings it back)
  and, with nothing to clear, asks for a second press within 800 ms to
  leave. Leaving detaches: it never stops a session.
* **Two-key bindings**: `composer.prefix` (Ctrl+X) sets a one-key prefix
  state; the next key is looked up in the `component:composer-prefix` scope
  of the registry, and handled as usual when nothing is bound there. The
  registry stays a table of single chords.
* Draft, cursor, scroll position, expansions and collapsed pastes are parked
  per session and survive overlays, session switches and reconnects.

Deliberate difference from the research: queued input stays **local** to
this TUI instead of using `turn.start{queue_if_busy}`. A local queue can be
edited and removed without a racy cancel of a durable queued turn; the status
line and the queue rows state that these inputs are not sent yet. The
consequence is that the queue belongs to this client: another client
attached to the same session does not see it, and it is lost if the TUI
exits (the quit confirmation says so). A queue owned by the daemon, with
take-back, would need a protocol addition; the TUI uses only `turn.start`
and `turn.steer`.

The composer's key behaviour is specified cell by cell against Claude Code in
[`../research/tui/claude-code-composer-keys.md`](../research/tui/claude-code-composer-keys.md);
the tests in `dispatch/composer_keys_tests.rs` cite its cell and difference
numbers, and name the probe for every cell that is still Inferred or
Unknown.

## 5. Approval prompt (research §14.2, §15.4 to §15.6)

The prompt replaces the composer while an approval of the open session is
pending (or when one is opened from `/approvals`).

* Title from `requested_permissions`; requester from `requesting_agent`;
  subject from `action_description` and `request_payload_summary`
  (`command`, `path`, `url`, `reason` first); countdown from `expires_at`.
* Options come from the request, in Claude Code's words: `Yes` (scope
  `once`) always; `Yes, and don't ask again for: <target> (this session)`,
  `(in this workspace)` or `(in this project)` for each scope the server
  lists in `ApprovalRequest.offered_scopes` (servers of the previous release:
  `request_payload_summary.offered_scopes`; neither: only `once`), where
  `<target>` is the command, path or URL of the summary (grants are exact);
  and `No, and tell craft what to do differently`. An optional comment
  (`c`) is sent with either decision. The previous release's summary object
  `{"summary", "offered_scopes"}` shows its `summary` as the body.
* **No, and tell craft what to do differently** rejects
  (`permission.reject`) and makes the next composer message the feedback:
  the composer says `Tell craft what to do differently`, and Enter steers the
  running turn (`turn.steer`) or, when no turn runs any more, sends a new
  message.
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
* **Grant feedback** after a "don't ask again" choice comes from
  `PermissionDecisionResult.grant`: `Approved: <action>; allowed for this
  session from now on` when `created`, otherwise a warning `Approved once:
  <action>. Not remembered for this session: <refused_reason>` (the approval
  itself went through). A server without the field gets the old wording
  ("the server does not report whether that grant was created"). A created
  grant refreshes a loaded `/permissions` listing.
* The approval is never sent for a subject the hub's prompt shows cut (open
  the session to read it), and a high-risk request needs two steps.

## 6. Status line (research §14.4)

Each segment has a real source and is omitted when it has no value. The
segments and their order are configuration; segments are dropped from the
right when the row is narrow. A connection problem is always first.

| Segment | Source | Shown when |
|---|---|---|
| `permission` | `Session.permission_mode`, updated by `session.permission_mode.changed`; while a Shift+Tab change is on its way, the mode asked for. Claude Code's words: `⏵⏵ accept edits on`, `⏸ plan mode on`, `⏵⏵ bypass permissions on` (error colour), then `(shift+tab to cycle)`, which is dropped first when the row is narrow (`>>`, `\|\|` in ASCII) | the mode is not `default` |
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
session opens. Claude Code says "left until auto-compact". The daemon now
reports that point in tokens (`session.context` `auto_compact_at_tokens`),
but the segment does not read it yet: it still measures against the window
and never estimates (§14).

Not shown: rate limits and lines added or removed in the session (no
source), and the per-category context breakdown (the daemon reports it in
`session.context` `breakdown`; the TUI does not show it yet, §14).

### 6.1 Permission modes

The mode is durable session state the daemon enforces
(`session.set_permission_mode`); the TUI asks for changes and shows what the
server reports.

* **Shift+Tab** in the composer moves to the next mode of Claude Code's
  cycle: default, accept edits, plan, then **bypass only when
  `permission.list_policies` reports `bypass_mode_enabled`**, and back to
  default. Presses made while a change is on its way are coalesced: the
  indicator shows the mode asked for and it is sent when the pending change
  answers, so rapid presses never race on the wire.
* **`/plan`** toggles plan and default; `/plan <description>` enters plan
  mode and sends the description as a message once the server confirms.
* While the session is in plan mode a banner above the transcript says
  `Plan mode: craft reads and plans; file edits, shell commands and git
  changes are refused until you leave plan mode` (a connection problem takes
  the row first).
* Refusals are notices, matched on the JSON-RPC code: `-32002` (accept edits
  and bypass need approval rights, plan and default need editor access)
  becomes `Cannot switch to …: not allowed for this client; …`; bypass
  refused with `-32009` says the operator has not enabled
  `permissions.allow_bypass_mode`; a server without the method says the
  modes are not available. The indicator falls back to the server's mode
  and a `/plan` description returns to the composer.
* The rules and the skills of a session are read when it opens (for the
  bypass switch and `/<skill-name>` completion).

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
| `/steer [text]` | send guidance to the running turn now (no text: every queued input) | available |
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
| `/model [model [effort]]` | choose the model of this session (applies from the next turn) | available |
| `/compact [instructions]` | summarise older conversation to free context (history is kept) | available |
| `/context` | context window, last request size and compaction of this session | available |
| `/usage, /cost` | tokens, requests and cost of this session, per model | available |
| `/diff` | the workspace's uncommitted changes against HEAD, file by file | available |
| `/plan [description]` | toggle plan mode (read and plan only); with a description, plan it | available |
| `/permissions` | permission mode and the rules in effect, by source; revoke grants | available |
| `/skills` | installed skills: state, integrity, pre-approved tools; /<name> uses one | available |
| `/agents` | the agent types a child can be delegated to (running children: /tasks) | available |
<!-- /generated:commands -->

Unknown commands produce `unknown command … (did you mean /x?)`.

### 7.1 Skills as slash commands

A slash line that names no command but an installed skill
(`skill.list`) activates the skill: `/<skill-name> [arguments]` is sent as a
turn whose text is the line and whose `turn.start` `skills` is
`[{name, arguments}]` (queued with the activation while a turn runs; the
daemon caps 16 skills and 4 KiB of arguments per skill). Commands win over a
skill of the same name. The slash completion lists skills after the commands
with `skill: <description>`; an unavailable skill stays listed, dimmed, with
its problem, and is refused locally with the line kept. A skill whose hint
names a required argument (`<…>`) is written into the composer instead of
being sent by Enter. Skill text is context, never authority: what it
pre-approves is decided by the daemon.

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
| Context and usage | `/context`, `/usage`, `/cost` | tab **Context** (`session.context`: model and where it comes from, window, max output, last request size and share of the window, cache, compaction strategy and threshold, last summary) and tab **Usage** (`session.usage`: cost, requests, tokens with cache share, per provider and model). Unknown values read `unknown`; a zero cost with requests says no price was reported (the tab does not read `priced` yet). The Context tab ends with "A breakdown by category … is not reported by the daemon", which is out of date: the daemon reports `breakdown` (§14) |
| Permissions | `/permissions` | the mode and whether bypass is available on top, then `permission.list_policies` grouped by source (*Configured rules*, *Grants (workspace and project)*, *Session grants*, *Other sources* for a value this version does not know); each row: effect, target (command, pattern or tool, with the category), scope and scope id, expiry, reason; the selected rule's source, category, tool, pattern, command and id below. `d` (or Delete) revokes a grant after a confirmation through `permission.update_policy` when the server lists that method; configured rules are not revocable; `r` reloads |
| Skills | `/skills` | `skill.list` with the session's workspace, tabs *Installed*, *Shadowed*, *Missing*, *Problems* (Tab). Installed: one row per skill with scope, `available` / `untrusted` / `unavailable`, integrity (`tracked`, `modified`, `untracked`, `unverifiable`, `pending`, or a newer value as sent); below, the selected skill's `/name <argument hint>`, description, trust, pre-approved tools (`allowed-tools`), problem, path and lock source. Enter writes `/name ` into the composer; `r` reloads |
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
| ~~A file-reference input kind on `turn.start`~~ | closed: listed `@path` mentions are sent as `file_reference` inputs (§4) |
| ~~The auto-compact point in tokens (`session.context`)~~ | closed in the daemon (`auto_compact_at_tokens`); the TUI does not read it yet, so the context segment still measures against the window |
| ~~A per-category context breakdown~~ | closed in the daemon (`breakdown`); the TUI does not show it yet, so `/context` lists totals only and says so |
| ~~An "unpriced" marker for `cost_micros`~~ | closed in the daemon (`priced`, `price_source`, `unpriced_requests`); the TUI does not read it yet, so a zero cost with requests is shown with "no price reported" |
| ~~Case-insensitive server-side path matching~~ | closed in the daemon (`case_insensitive` on `workspace.list_files`); the TUI still lists by directory prefix and filters on the client |
| ~~A typed item for compaction requests and summaries~~ | closed: the TUI renders `compaction_request` and `compaction_summary` items and still reads the legacy markers of older sessions |
| ~~A durable record of a skipped compaction~~ | closed: the TUI renders the `status_update` with `phase: "compaction_skipped"` and drops the event-based note when the record exists |
| A `skill` value of `PolicySource` (rules pre-approved by a skill's `allowed-tools`) | such rules would arrive as `unknown` and are grouped under *Other sources*; the skill's pre-approved tools are shown in `/skills` |
| `permission.update_policy` on the daemon (it answers "not yet" and is not listed) | `/permissions` cannot revoke grants on today's daemon and says so; the fake server exercises the path |
| "Approve and switch mode" options in the prompt | Shift+Tab switches the mode separately |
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
| `/compact [instructions]` | `session.compact` | `keyed`: send an idempotency key. Refused with `-32005` while a turn is active or queued (show "after the current turn"). Progress is an ordinary turn (`turn.started` / `turn.completed`); the outcome is the `context.compacted` event (`tokens_before` → `tokens_after`) or `context.compaction_skipped`. Render the compaction turn's `compaction_request` input (a marked `status_update` in older sessions) as a system line, not as a user message. A nothing-to-compact turn also writes a `status_update` with `phase: "compaction_skipped"`. |
| Context-usage segment | `session.context` | Show `last_input_tokens / context_window` and the auto-compact point (`auto_compact_at_tokens`; `compaction_threshold` is a fraction of the input budget). `breakdown` gives the per-category grid of `/context` (estimates). Absent values mean unknown: hide the segment, never estimate. Refresh after `turn.completed`, `session.updated` and `context.compacted`. |
| `@` file completion | `workspace.list_files`, `turn.start` | Pass the typed fragment as `prefix` (or a `glob`, with `case_insensitive` for case-blind matching), `include_directories: true`, a small `limit`; follow `next_cursor` only on demand. `source` tells whether `.gitignore` applied; `truncated` means narrow the prefix. Send mentioned paths as `input.references` (`file_reference`). |
| `/diff` | `workspace.status`, `workspace.diff` | Summary from `files[].additions/deletions`, per-file unified text from `diff` (already redacted; may be `truncated`). `-32009` with `details.reason` for a non-git workspace. |
| Agent hub usage column, `/cost` | `session.usage` | Totals and per-model rows from durable usage records (`cost_micros` in micro-USD). `priced: false` means the cost is unknown, not zero. |
| Session rename | `session.update` (`title`) | Already available; no new method. |
| Mode indicator, Shift+Tab, `/plan` | `session.set_permission_mode`, `session.permission_mode.changed`, `Session.permission_mode` | §6.1. |
| `/permissions` | `permission.list_policies` (+ `permission.update_policy` to revoke) | §8. Every page is followed up to 1 000 rules. |
| Grant scopes and feedback | `ApprovalRequest.offered_scopes`, `PermissionApproveParams.scope`, `PermissionDecisionResult.grant` | §5. |
| `/skills`, `/<skill-name> [arguments]` | `skill.list`, `turn.start` `skills` | §7.1. |

The agent hub has its own list in §15.8.

## 15. Agent hub

The design is [`agent-hub-research.md`](agent-hub-research.md) §10; this
section describes what is implemented: phase 0 of §10.13 plus the daemon's
hub capabilities (ADR 0022): the daemon-wide feed instead of polling,
per-principal attention and seen markers, per-principal hub preferences, the
activity line, usage and suggested titles. Code: `screens::agents` (screen,
`layout`, `render`), `state::hub` (UI state, the pure derivation of rows,
`feed`: feed cursor, preferences and the pure reduction of feed entries),
`dispatch::hub` (the `←` flow, legacy polling, actions), `dispatch::hub_feed`
(feed lifecycle, pull fallback, `session.mark_seen`, preferences).

`craft agents --workspace <path>` scopes the hub to sessions whose workspace
directory is that path or below it (component-wise; the feed's
`workspace_path_prefix`); the header then reads `sessions under <path>`.

### 15.1 Flow

| From | Key | Effect |
|---|---|---|
| Conversation, empty composer (no popup, search or transcript focus) | `Left` | hint `Press ← again for the agent list` for 3 s; any other key cancels it |
| Conversation, within the 3 s | `Left` | `session.detach` (if attached), the subscription closes with its final `event.ack`, the draft, cursor, scroll and expansions are parked, the hub shows with the row selected and a banner `left "<title>" — still running` |
| Conversation, text in the composer | `Left` | cursor movement only |
| Conversation, empty composer, inputs queued | `Left` | stays: a notice says the queue would be dropped and how to empty it (send now, Up, `/unqueue`); the queue lives in this client and cannot move with the session (Claude Code backgrounds a session with its queue) |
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
approvals (the cross-session `permission.list {}`) and the principal's
attention (`Session.attention`, computed by the daemon and identical in every
client of the principal); pins override the group. Against a server without
the hub store (no `attention`), this client's own "seen" markers decide
instead, as in phase 0. Archived sessions are not listed (the sessions
browser, Ctrl+S, finds them).

| Group | Sessions | Order (stable) |
|---|---|---|
| Needs you | attention `needs_approval` / `needs_input` / `failed`; without attention: `waiting_for_approval`, `waiting_for_input`, any session with a pending approval, `failed`/`interrupted` not yet seen | manual order, then oldest wait first (approval `created_at`, else when the activity line turned into a wait, else `updated_at`) |
| Running | `running`, `queued`, `recovering`, a `created` session with a turn or dispatched from this hub | manual order, then creation time, then id |
| Failed | `failed`, seen | manual order, then newest first |
| Idle | `completed` (attention `completed_unseen` adds the chip `unseen` and a bold title), `created` without a turn, `interrupted` seen | manual order, then last activity, newest first |

"Seen" belongs to the principal: opening (or attaching to) a session and
leaving it with `←` call `session.mark_seen` with the session's sequence,
which clears `failed` / `completed_unseen` here at once (optimistically) and
in every other client through an `attention` feed entry. Without the hub
store, "seen" stays client-local: the first session list after start is the
baseline and opening or peeking a session marks it seen.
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
`failed`, ...; the daemon-kept activity line `Session.activity` when the
server reports one, e.g. `running fs.read: src/lib.rs`; hidden below 12
columns), the reason chip of `Needs you` rows (`approval`, `approval ×2`,
`question`, `failed`, `interrupted`; `unseen` on idle rows that completed
unseen), the child count `↳n` (from the loaded list), the mode `bg`/`sched`
(120 columns and wider), the workspace name (160x50 and wider), the usage
column (100 columns and wider, when the server reports `Session.usage` for a
listed session: the cost `$0.42` when known, else tokens `15.4k`) and the
age, right aligned: waiting since the start of the wait (oldest approval, else
the activity line's wait), running since creation, the frozen run time of
finished rows, nothing for a session that never ran. A title the daemon
suggested (`title_source: suggested`) is italic and dim, and the peek says
`title suggested by craft`; `Alt+r` renames it (`session.update`, which makes
it a user title). The counts line reads `2 need you · 3 running · 1 failed ·
12 idle`, or `nothing running`; while the connection is down it starts with
`reconnecting (attempt N); the list may be stale` (warning colour) or
`offline: restart craft to reconnect`.

### 15.3 Keys (scope `screen:agents`)

The dispatch input has the focus, so printable keys are text; the hub has no
`component:list` scope. `Space`, `Right`, `Home`, `End` and `?` act on the
list only while the input is empty.

| Key | Command | Effect |
|---|---|---|
| Up / Down, PageUp / PageDown, Home / End | `ui.*` | move over rows and group headers |
| Alt+Up / Alt+Down | `agents.group_prev` / `agents.group_next` | previous / next group header |
| Enter | `agents.enter` | text in the input: start it as a session; else open the row, fold or unfold a group (saved in the preferences), or unfold `… N more` |
| Right | `agents.open` | open the row |
| Space | `agents.peek` | open or close the peek panel (on a waiting row it opens the approval prompt) |
| Tab | `agents.children` | list the child sessions under the row |
| Alt+p | `agents.pin` | pin or unpin (the principal's hub preferences: every client sees it) |
| Shift+Up / Shift+Down | `agents.move_up` / `agents.move_down` | move the row one place in its group (the pin order in `Pinned`); saved as the manual order |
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
options and the same `a`/`s`/`r`/`c` keys; in the hub every digit only picks
the option and `Enter` decides (number-then-Enter, research §10.15 item 1:
the row under the cursor may have changed since it was read). In the hub the prompt
gets every row but three; **approving is refused when the whole request does
not fit** (`dispatch::hub::hub_prompt_fits`): the notice says to open the
session or enlarge the terminal, and rejecting still works. A decision is
removes the approval from the cache; with the feed, the
`permission_decided` and `session_status` entries move the row in the same
frame in every client (a decision made by another client arrives the same
way); with legacy polling, an immediate poll follows.

Dispatch: `Enter` with text sends `session.create` (title from the first
line, `execution_mode: background`, the workspace and project of the session
the hub was reached from) and, when it returns, `turn.start` with an
idempotency key. The row appears as `starting` in `Running` and is selected;
the hub stays. Under three characters nothing is sent and the text stays. A
failed `session.create` or first turn puts the text back in the input. A
line starting with `/` runs that command instead.

### 15.5 Live data: the feed, its fallbacks, preferences

Only while the hub is visible (current screen, or under an overlay), the
terminal is at least 40x10 and the client is not closed (`settle` compares
this with what runs after every event):

| Server | What the hub does |
|---|---|
| lists `feed.subscribe` (push) | one `feed.subscribe { after_feed_sequence: cursor, filter }`: replay batches, then live. Without a cursor it subscribes live at the head and then reads `session.list` and the cross-session `permission.list {}` once. Entries are applied in order (`state::hub::feed::apply_entries`): status, attention, activity, usage, title, decided approvals; an entry at or below the session's `last_event_sequence` is already reflected. An unknown session or a changed title reads the list once, an unknown approval reads the approvals once (both coalesced). **Nothing is polled**: the general `refresh_secs` refresh skips both lists while the feed is live. Hiding the hub sends `feed.unsubscribe` and keeps the cursor; showing it again resumes after it. |
| `feed.subscribe` answers `unsupported` (an HTTP-only transport) and lists `feed.replay` | pull: `feed.replay { after_feed_sequence: cursor, limit: 500 }` every `hub_refresh_secs` (2 s; 10 s unfocused; doubling up to 30 s after failures); the first page only learns the head (the lists are read once); `has_more` reads the next page at once |
| no feed | phase 0 polling: `session.list` (up to three pages of 200) on the same cadence, then one `permission.list { session_id }` per `waiting_for_approval` session (at most 32), then the peeked transcript when it moved; every action is followed by an immediate poll |

Recovery is explicit: a hole in coverage (`after_feed_sequence` beyond the
cursor) or a local lag resubscribes from the cursor; the server's
`resync_required` notice (`system.notice` with `feed: true`, surfaced by the
SDK as `FeedStreamItem::ResyncRequired`) resubscribes from the cursor it
names; `cursor_expired` / `cursor_invalid` forget the cursor, subscribe live
at the head and reload both lists; a reconnect resubscribes from the cursor
(the server forgot the connection's subscription). A failed subscribe is
retried on the hub cadence with back-off. The peeked transcript is fetched
again when a feed entry moved the peeked session's sequence. A batch that
changes nothing does not repaint.

The connection state comes from `Client::connection_states()`: the app owns
one task that forwards every change as a `TuiEvent::Connection` when it
happens (nothing samples it on a timer).

**Preferences** (`hub.preferences.get/set`, per principal): pins, the manual
order and folded groups (keys `pinned`, `needs_you`, `running`, `failed`,
`idle`) are read when the hub is first shown. A change applies locally at
once and is kept as an edit (`state::hub::PrefEdit`) until `hub.preferences.set`
with `expected_revision` accepts it; on `session_conflict` (another client
saved first) the hub reads the newer revision and replays its edits on top
(up to three times, then it says so and keeps the server's version). A
`preferences` feed entry with a newer revision (another client of the
principal) reads them again. `group_mode` is kept as the server has it (the
directory view, `Alt+g`, is not implemented). Against a server without the
store, changes last for the TUI process. The configuration key
`tui.hub_pins` and `App::hub_pins` are gone.

**Terminal title and footer.** Once the hub was shown, the TUI sets the
terminal title to `N awaiting input · craft agents` on the hub (`N` of the
counts line) and `N awaiting input · craft` elsewhere (without the number
when nothing waits); `App::terminal_title` returns it. In a conversation the
status line starts with `← N agents` (other sessions whose attention needs
the user; `99+` above 99), fed by the session list's attention. While the
agent pill of §16.1 is shown under the composer, the pill carries this hint
and the status line does not repeat it.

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

### 15.8 Capabilities (agent-hub-research §10.12)

| Hub feature | Behaviour now | §10.12 item | Status |
|---|---|---|---|
| Push freshness without polling | one `feed.subscribe` while visible: replay, then live; resync on `cursor_expired` / `resync_required`; pulls `feed.replay` over transports that cannot push; nothing while hidden (§15.5) | 1 daemon-wide durable feed | **delivered** |
| Approvals of every session in one call | `permission.list {}` once, then the feed (`permission_requested` / `permission_decided`) | 2 cross-session `permission.list` | **delivered** |
| `Needs you` for failures not yet seen, counts identical in every client | `Session.attention` drives the groups, chips, counts, title and footer; `session.mark_seen` on open and on `←` | 3 per-principal attention and seen state | **delivered** |
| Pins shared between clients, manual order (`Shift+Up/Down`), folded groups | `hub.preferences.*` with compare-and-set and replay of local edits; remote changes through the feed; client-local pins removed | 4 per-principal preferences | **delivered** (directory view `Alt+g` / `group_mode: workspace` not implemented; the value is kept) |
| Readable titles from a dispatch line | daemon-suggested titles shown italic and dim, `Alt+r` renames | 7 daemon-side titles | **delivered** |
| Activity column for every row | `Session.activity` from the list and the feed's `activity` entries | 8 daemon-kept activity line | **delivered** |
| Cost and token columns | usage column at 100 columns and wider; tokens and cost in the peek | 9 per-session usage | **delivered** |
| `craft agents --workspace <path>` | the feed's `workspace_path_prefix`, and the rows: only sessions whose workspace directory (`workspace.list`) is under the path | 14 workspace path filter | **delivered** |
| Terminal title, footer `← N agents` | §15.5 | 1, 3 | **delivered** |
| Connection state without sampling | `Client::connection_states()` forwarded as events; `reconnecting` / `offline` in the hub header | 15 | **delivered** |
| Notification dedupe across clients, flash on entering `Needs you`, terminal notifications | not implemented | 1 | open |
| Dispatch into a fresh git worktree (`/isolate`) | sessions are created in the workspace the hub was reached from | 5 atomic worktree isolation | open |
| Shell-job rows (`!`) | not available | 6 session-less managed processes | open |
| Replying to a running or waiting session from the peek | not offered: open the session | 10 answering `waiting_for_input` (and a reply input in the peek) | open |
| Approve for the session/workspace from the peek | only the scopes the request lists in `request_payload_summary.offered_scopes`, as in the conversation | 11 offered scopes and grant outcome | open |
| Child count without loading children | counted from the loaded session list; `session.tree` only for the peeked row | 12 `Session.child_count` | open |
| Archive every row of a group, terminate (`Alt+Shift+x`), dispatch-and-attach, `Alt+1..9` | not implemented | (client work, later phase) | open |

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

* `← N agents`: other sessions that need the user (the hub hint, the same
  count as the status line of §15.5, which leaves it to the pill while the
  pill is shown);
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

