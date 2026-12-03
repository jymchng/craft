# Claude Code composer keys: Up, Down and related keys, with and without queued messages

- Status: desk study (documentation, changelog, issues, earlier captures) plus a code reading of
  craft's composer. No Claude Code session was started or touched for this document. Cells that
  need a hands-on observation are listed in section 6 with the probe that settles them
  (`scripts/research/probe-composer-keys.sh`, owner-run).
- Date: 2026-12-03. Claude Code versions: captures were taken on `2.1.333`; the documentation and
  changelog read here describe `2.1.335`. craft: integration wave 2 (`3de57f0`).
- Audience: the engineer who implements the composer behaviour. Every row has an ID (`U1`, `D3`,
  `E2`, ...) that tests and probes can cite.
- Companion files: [changelog extract](source-notes/claude-code-composer-keys-changelog-extract.md)
  (verbatim; 158 entries, some listed under two themes), [probe script](../../../scripts/research/probe-composer-keys.sh), parity
  rows in [`../../tui/claude-code-parity.md`](../../tui/claude-code-parity.md) section 2.2.

## 1. Evidence labels and sources

| Label | Meaning |
|---|---|
| **Observed** | Seen in a real Claude Code pane. Evidence is a capture in `docs/tui/research-captures/` (cited by number) or the UX study. |
| **Documented** | Stated by the official documentation (URL and section) or by the official changelog (version). The changelog is first-party release notes, so a bullet is Documented, but it describes a fix, not the whole behaviour. |
| **Claim** | A statement in a GitHub issue or comment (by users, or by a Claude Code maintainer in a comment). Not verified. |
| **Inferred** | Reasoned from the evidence above. Each has a reason. Treat as a hypothesis until a probe confirms it. |
| **Unknown** | Nothing found. A probe is named. |

Sources read (all fetched 2026-12-03):

- Changelog: <https://raw.githubusercontent.com/anthropics/claude-code/main/CHANGELOG.md> (newest
  version `2.1.335`), extract in [source-notes](source-notes/claude-code-composer-keys-changelog-extract.md).
- <https://code.claude.com/docs/en/interactive-mode.md>: "Keyboard shortcuts" table, "Vim editor
  mode", "Command history", "Queue messages while Claude works", "When Claude Code sends what you
  queued", "Take back what you queued".
- <https://code.claude.com/docs/en/keybindings.md>: Chat, History, Autocomplete, HistorySearch and
  Footer actions, reserved keys, vim interaction. Also `terminal-config.md` (paste cache) and
  `fullscreen.md` (nothing relevant beyond Ctrl+R in fullscreen).
- GitHub issues in `anthropics/claude-code`: #61600 (docs gap: edits to a recalled entry), #66379
  (docs gap: wrapped rows; a maintainer confirms the table row, 2026-08-17), #63670 and #62922
  (Up/Down skipped cursor movement on wrapped input before 2.1.169), #6275 (Up loses the draft,
  fixed by 2.1.20), #102146 (VS Code extension only: Up over a multi-line draft replaces it),
  #112617 (the transcript's `queue-operation` records `enqueue`, `popAll`, `remove`).
- Earlier evidence in this repository: `docs/tui/ux-research.md` sections 7, 11.3, 11.4 (captures
  `21-queued-input.txt`, `22-interrupt-then-queued-sent.txt`), `docs/research/tui/claude-code-tui-features.md`,
  `docs/tui/claude-code-hands-on-journal.md` (T-COMPOSER-01).

Not done, by rule: no agent attached to, or sent keys to, a live Claude Code session, and no
Claude Code was launched with another config (lessons-learned section 4).

## 2. The behaviour in twelve rules

Everything in the state table follows from these rules. Each is labelled.

1. **Rows, not lines.** Up and Down first move the cursor through *visual rows* (wrapped or
   hard-newline rows). History is reached only when the cursor is already on the first row (Up) or
   last row (Down). Documented (interactive-mode, Keyboard shortcuts; changelog 2.1.20, 2.1.169).
   The cursor keeps its column across short and blank rows. Documented (changelog 2.1.327).
2. **Queued take-back beats history.** While messages are queued, Up from the first row takes them
   back instead of walking history. Documented (same table row; "Take back what you queued").
3. **Take back takes everything.** All queued messages and commands leave the queue and are put in
   the input box, one per line, ahead of any text already typed. Enter queues the result again as
   one entry; clearing the box drops it. Documented ("Take back what you queued"). Observed for
   two messages with an empty composer (UX 11.4).
4. **Take back works with a draft.** The draft is not required to be empty. It stays, after the
   queued lines. Documented ("ahead of any text you had typed").
5. **Esc interrupts and the queue is sent.** Esc stops the turn; queued messages are then sent
   without further keys, and the draft is left alone. Documented (Esc row; "Press Esc to interrupt
   the turn without submitting your draft. Claude Code keeps what you queued and sends it right
   away"). Observed on 2.1.333 (capture `22`). Older versions pulled the queue back into the prompt
   on Esc (changelog 2.1.0, 2.1.69, 2.1.119, 2.1.295); that is no longer the documented path.
6. **Send now.** Ctrl+Enter or Ctrl+X Ctrl+S sends the queued messages at once and queues the draft
   behind them. Running shell commands, subagents and other background-able work move to the
   background and Claude reads the messages in the same turn; otherwise the turn is interrupted.
   Documented (interactive-mode "When Claude Code sends what you queued"; changelog 2.1.275, 2.1.281).
7. **Delivery.** A queued message reaches Claude when the current tool calls finish, inside the
   same turn; messages still queued when the turn ends go out in typing order without a key press.
   Commands and `!` shell commands wait for the end of the turn and run one at a time. Documented
   (same section). Several queued messages are joined with a newline, not run together
   (changelog 2.1.78); the changelog also says they "merged into one turn" (2.1.325, in VS Code) and
   are sent "merged into one turn" over stream-json (2.1.299). For the terminal composer this is
   Inferred; Observed as one block with two lines in capture `22`.
8. **History is not polluted by the queue.** A message is not in prompt history while it is queued
   (changelog 2.1.234); each message taken back is saved as its own history entry (interactive-mode,
   last paragraph of "Take back"; changelog 2.1.295).
9. **History walk is lossless.** The draft is kept while walking and returns after the newest
   entry (changelog 2.1.20). An edit made to a recalled entry stays attached to that entry while
   moving further up or down (changelog 2.1.149).
10. **Rule label.** While walking, the composer's top rule reads `History n/m`. Observed
    `History 26/26` after one Up on an empty composer (UX 11.3).
11. **Menus first.** With a completion menu open, Up/Down move its highlight (`autocomplete:previous`
    and `autocomplete:next`, Documented in keybindings). A recalled prompt does not open the
    `/` or `@` menu until it is edited (Inferred from changelog 2.1.268 and 2.1.300 `[VSCode]`).
12. **Ctrl+P and Ctrl+N are Up and Down.** Same table row. Documented. In footer focus they are
    `footer:up`/`footer:down`.

## 3. State table: Claude Code and craft today, cell by cell

Reading guide. "Row 1" is the first visual row. "Browsing" means a history entry is displayed. The
craft column states what the code does today, with `file:line` relative to
`crates/craft-tui/src/`; it was read from the code, not from the docs. `Δ` points at the
difference list in section 5; `=` means craft matches.

### 3.1 Up

| ID | Composer state | Queue | Cursor | Claude Code | Label and source | craft today | Δ |
|---|---|---|---|---|---|---|---|
| U1 | empty, not browsing | none | n/a | Recall the newest history entry of this directory (the current session's prompts first). The draft (empty) is kept. Top rule `History n/m`. | O UX 11.3 (`History 26/26`); D "Command history"; D changelog 2.1.72 (session first) | `dispatch/mod.rs:1181` `vertical` pushes `Input(Up)`; `components/editor.rs:781` `move_up` fails on row 0, then `history_prev` (`:863`) shows the newest entry of the same workspace. No rule label. Session-first ordering is not implemented. | 11, 21 |
| U2 | empty | 1 or more messages | n/a | Take back all queued messages: composer = entries in queue order joined by `\n`; queue emptied; the placeholder `Press up to edit queued messages` disappears. | O UX 11.4 (two messages); D "Take back what you queued" | `vertical` `:1202-1209` sends `EditQueued`; `:922-934` pops only the **newest** (`pop_back`) and `set_text`. Older entries stay queued. | 1 |
| U3 | draft, single row | none | anywhere on the row | History: the draft is saved and the newest entry is shown. No step to the start of the line first. | D (Up/Down row: "Once the cursor is on the first or last visual row, pressing again navigates command history"); no-Home-step is I (docs list no such step) | `editor.rs:781` `move_up` false on row 0 -> `history_prev`. Same, with the draft stashed (`:868`). | = |
| U4 | draft, 2+ rows | none | on row 2 or lower | Cursor moves up one visual row, column kept (goal column). | D Up/Down row; D changelog 2.1.169, 2.1.326, 2.1.327 | `move_up` (`:673`) moves one **logical** line and clamps the column to the shorter line, with no goal column. | 8, 9 |
| U5 | draft, 2+ rows | none | on row 1 | History (draft saved). | D Up/Down row | `move_up` false -> `history_prev` (`:781-785`). Same. | = |
| U6 | draft (any) | 1+ messages | row 1 | Take back all queued entries; composer = queued entries (one per line), then the draft. Separator between the last queued entry and the draft is a newline (I: "one per line"). Cursor after: Unknown (probe Q2). | D "Take back"; I separator; U cursor | Not implemented: `vertical` requires `composer.is_empty()` (`:1203`), so Up goes to history with a draft. `Alt+Up` (`:922`) refuses with "Clear or send the current input before editing a queued one". | 2 |
| U7 | draft, 2+ rows | 1+ messages | row 2 or lower | Cursor moves up; the queue is untouched until row 1. | D (take-back is "from the first row") | Cursor moves (logical line). Queue untouched. | = |
| U8 | empty | only `!` shell commands | n/a | Taken back only if the composer is empty and nothing else is queued; the composer switches to shell mode. Otherwise they stay queued with their `!` prefix. | D "Take back" paragraph 2; D changelog 2.1.234 | craft has no `!` shell mode (matrix: `!` missing). Not applicable. | 22 |
| U9 | browsing, unedited | none | row 1 | Older entry (consecutive duplicates are one entry). If the entry has several rows, the cursor moves through them first. | D "Command history", changelog 2.1.147 | `history_prev` goes to the next older entry of the workspace; duplicates are collapsed on `remember` (`:823-829`). Cursor was left at the **end** by `set_text` (`:409`), so Up first walks up through the entry's rows. | =, 13 |
| U10 | browsing, entry edited | none | row 1 | The edit stays attached to that entry. Up goes to the older entry; Down comes back to the edited text. | D changelog 2.1.149 | `show_history` (`:892`) reloads the stored text; no per-entry edit buffer. The edit is lost on Up and on Down. | 10 |
| U11 | browsing at the oldest entry | none | row 1 | Stays on the oldest entry. Whether the rule changes or the terminal bells: Unknown (probe H1). | U | `history_prev` returns false; nothing changes. | = (probe) |
| U12 | any | 1+ messages, composer browsing a history entry | row 1 | Take back wins over history (rule 2). Reaching this state needs a queue created after history was opened, which is rare. | I from the Up/Down row | Not implemented: with a non-empty composer Up never takes back. | 2 |
| U13 | `/` or `@` menu open | any | any | Up moves the highlight to the previous row; at the top: Unknown (probe not needed, low value). | D keybindings `autocomplete:previous` (Up) | `vertical` `:1182-1190` moves the selection up and stops at the first row. Queue and history are not consulted. | = |
| U14 | recalled `/command` or text with `@` | any | any | The menu is **not** opened by a recall; it opens after an edit. A further Up continues to older entries. | I (changelog 2.1.268, 2.1.300 `[VSCode]`); probe H4 | `completion()` (`dispatch/mod.rs:207`) is computed from the text alone; `show_history` does not set `completion.dismissed`. A recalled `/model` therefore opens the menu, and the next Up moves the menu selection instead of walking to the older entry. Read from code; **not run**. | 12 |
| U15 | vim NORMAL | any | at the first row (docs: "beginning of input") | `k` and Up go to history when the cursor cannot move further. Whether queued take-back applies: Unknown (probe V2). | D "Vim editor mode" note; D changelog 2.1.20 | `components/vim.rs:315-335`: `k` on row 0 calls `history_prev`, `j` on the last row `history_next`, in NORMAL mode only; the Up key in NORMAL mode passes through to the editor (`vim.rs:235-245`) and, on an empty composer with a queue, `vertical` takes the newest queued input first. | 20 |
| U16 | agent panel or footer item focused | any | n/a | Up / Ctrl+P move up within the footer; at the top the selection is cleared and the composer has focus again. | D keybindings `footer:up` | Scope `agent-panel` is checked first (`screens/conversation/mod.rs:750`); keys `Up` -> `subagents.up`. | = |
| U17 | viewing a subagent or teammate | main has queued messages | any | Up recalls only the viewed agent's prompts; the main conversation's queue is never moved into its prompt box. | D changelog 2.1.172, 2.1.311, 2.1.326 | craft opens a child as its own session view; the queue is discarded when the session changes (`dispatch/mod.rs:1539`). Not verified for the child view. | 24 |
| U18 | empty, just after Ctrl+C or Esc Esc cleared a draft | none | n/a | Up restores that draft (pasted text and images included); after a send, Up steps back to it. Up to ten cleared drafts per session, discarded on exit. | D "Bring back a cleared draft"; D changelog 2.1.288, 2.1.292, 2.1.326 | Ctrl+C `clear_or_quit` (`:1322-1344`) calls `remember(draft)`: the draft becomes an ordinary history entry (also handed to the host store, so it survives restarts). Up recalls it first. Esc Esc does not clear. | 16 |
| U19 | shell mode `!` | any | row 1 | Own command history (shell-mode history); Tab completes from it. | D changelog 2.1.139, 2.1.14 | No shell mode. | 22 |
| U20 | Ctrl+R search active (classic inline) | any | n/a | Unknown for the inline search. In the fullscreen search dialog, Up and Down move through the matches. | D "Reverse search with Ctrl+R"; U for inline (probe S1) | Any key but a printable one or Backspace ends the search, keeps the match, and then acts normally (`screens/conversation/mod.rs:793-818`), so Up leaves the search and also moves or walks history. | 14 |
| U21 | `Ctrl+P` | as Up | as Up | Same as Up (rows first, then history, queue take-back first). | D Up/Down row | `Ctrl+P` is bound straight to `composer.history_prev` (`commands/builtin.rs:810`): it recalls history from any row, never moves the cursor, never takes back the queue. | 7 |
| U22 | `Alt+Up` | any | any | Not a composer key in Claude Code (`Alt+↑/↓` jumps groups in the agents view only). | D changelog 2.1.288 | `Alt+Up` = `composer.edit_queued` (`commands/builtin.rs:813`). craft-only. Keep, but see Δ1. | 1 |

### 3.2 Down

| ID | Composer state | Queue | Cursor | Claude Code | Label and source | craft today | Δ |
|---|---|---|---|---|---|---|---|
| D1 | empty, not browsing | none | n/a | With background work or agents listed in the footer: Down focuses the footer counter or switcher. Otherwise nothing. | O UX 7 key table ("Down, Composer, background work exists"); D changelog 2.1.84, 2.1.284, 2.1.314 | `vertical` `:1212`: `focus_footer` when the composer is empty and a pill exists (`dispatch/subagents.rs:305`); otherwise `Input(Down)` -> `history_next` returns false. | = |
| D2 | empty | 1+ messages | n/a | Down has no queue function (the docs list only Up). Same as D1. | D by omission; I | Same as D1. | = |
| D3 | draft, 2+ rows | any | row 1 .. n-1 | Cursor moves down one visual row, goal column kept. | D Up/Down row | `move_down` (`:683`): next logical line, column clamped, no goal column, no visual rows. | 8, 9 |
| D4 | draft | any | last row, not browsing | Nothing (I). With a draft the footer is not focused (I: the footer rows say Down focuses the counter on an empty composer; behaviour with a draft in the middle of typing: probe M4). | I; U for footer with text | `move_down` false -> `history_next` false: nothing. Footer focus needs an empty composer (`subagents.rs:309`). | = |
| D5 | browsing | any | last row | Next newer entry. Past the newest: the original draft is back and the `History n/m` rule disappears. Cursor position after the restore: Unknown (probe H2). | D changelog 2.1.20 (draft kept); O rule; U cursor | `history_next` (`:877`): next newer in scope; past the newest `set_text(stash)` and `history_pos = None`. Restored draft is **plain text** (cursor at end). The rule is never shown. | 11, 13 |
| D6 | browsing, entry edited | any | last row | Edit stays attached (see U10). | D changelog 2.1.149 | Lost (see U10). | 10 |
| D7 | `/` or `@` menu open | any | any | Down moves to the next row. | D keybindings `autocomplete:next` | `vertical` `:1186-1188`: next row, stops at the last. | = |
| D8 | vim NORMAL | any | at the end of input | `j` and Down go to newer history when the cursor cannot move further. | D "Vim editor mode" note | `vim.rs:327-330` as U15 (`j` on the last row). | 20 |
| D9 | `Ctrl+N` | as Down | as Down | Same as Down. | D Up/Down row | Bound to `composer.history_next` (`commands/builtin.rs:811`): newer history only; never the cursor, never the footer. | 7 |

### 3.3 Queue lifecycle, Esc, send now

| ID | Situation | Claude Code | Label and source | craft today | Δ |
|---|---|---|---|---|---|
| E1 | Enter with a draft while a turn runs | The message is queued and listed in the conversation (gray) with `⎿ Queued · ctrl+x ctrl+s to send now`; the composer clears and its placeholder becomes `Press up to edit queued messages`. Commands such as `/model`, `/effort`, `/fast`, `/status` run at once instead. | O capture `21`; D "Queue messages while Claude works" | Queued locally (`send_turn` `:1784`; cap `MAX_QUEUED_INPUTS`); shown as `● queued N: text` rows above the composer with the suffix `(Up edits, Esc edits all, /unqueue drops)` (`screens/conversation/composer.rs:298-330`); the placeholder never changes (`:424`). The `submit` path remembers the text in history at enqueue time (`editor.rs:810` `take`). | 3, 17, 18 |
| E2 | Esc while a turn runs, queue non-empty (any draft) | Interrupts the turn; queued messages are sent next without another key; the draft is untouched. | O capture `22` (2.1.333); D Esc row and "Press Esc to interrupt..."; older: changelog 2.1.0, 2.1.69, 2.1.119, 2.1.295 pulled the queue back | `escape` `:1220-1268`: first `unqueue_into_composer` (`:1035`) moves **every** queued input into the composer **after** the draft, newline-joined, then `Interrupt`. Nothing is sent afterwards. | 4 |
| E3 | Esc in vim INSERT with a queue | Leaves INSERT only; a second Esc (in NORMAL) interrupts. | D keybindings "Escape in vim mode switches INSERT to NORMAL"; D changelog 2.1.119 | `escape` calls `vim.escape` first (`:1229`), so INSERT -> NORMAL and the queue is untouched; a NORMAL-mode Esc reaches the interrupt branch and unqueues into the composer. | 4 |
| E4 | Esc during a running turn with nothing produced yet | Interrupts and puts the prompt back into the composer; Up after an interrupt restores it and rewinds in one step. | O UX 7 key table; D changelog 2.1.73 | Not implemented; no prompt return. | 23 |
| E5 | Ctrl+Enter or Ctrl+X Ctrl+S | Send now: queued messages go first, the draft is queued behind them. Backgroundable work moves to the background; otherwise the turn is interrupted. If a `!` command is queued first the turn is interrupted. In shell mode it only queues. Ctrl+Enter arrives as Enter on terminals without extended keys; Ctrl+X Ctrl+S works everywhere. | D "When Claude Code sends what you queued", keybindings `chat:sendNow`; changelog 2.1.275, 2.1.281, 2.1.286, 2.1.309 | `Ctrl+Enter` and `Alt+S` = `composer.steer` (`commands/builtin.rs:805-806`): `ComposerAction::Steer` (`dispatch/mod.rs:944-955`) steers the **draft** if there is one, otherwise the **first** queued input only. Chords are not supported. | 6 |
| E6 | Turn ends with 2+ messages queued, no key | Delivered in order without a key. Joined by a newline into one user message (I); mid-turn delivery after the current tool calls finish (D). | D "When Claude Code sends what you queued"; D changelog 2.1.78; O capture `22` (one block, two lines) | `flush_queue` (`:2045`) starts a **separate turn per queued input**, in order (`dispatch/tests.rs` asserts "one at a time"). No mid-turn delivery except Alt+S. | 5 |
| E7 | History after queueing, delivery and take back | A queued message is not in history while queued; each message taken back becomes its own history entry; after delivery it is in history once. | D changelog 2.1.234, 2.1.295; D "Take back" last paragraph | Entered into history at enqueue (`take` -> `remember`). `/unqueue` and Esc leave those entries in history, so Up can recall a message that was dropped. | 17 |
| E8 | `/unqueue` | Not a Claude Code command; clearing the input box after a take back drops the entries. | D "Take back" | craft-only command (`commands/builtin.rs:397`). Keep. | = |

### 3.4 Other keys that interact with Up and Down

| ID | Key and state | Claude Code | Label and source | craft today | Δ |
|---|---|---|---|---|---|
| K1 | Esc, Esc with text (outside vim) | First Esc shows `esc again to clear`; the second clears the draft and saves it to history; Up recalls it. In vim, the rewind menu opens from NORMAL only. | O UX 7 key table; D Esc+Esc row | Esc never discards the draft (test `escape_never_discards_the_draft_and_ctrl_c_clears_then_asks_to_quit`, `dispatch/tests.rs:300`). | 15 |
| K2 | Esc, Esc on an empty composer | Opens the rewind menu. | O UX 7; D | Same, 800 ms window (`dispatch/mod.rs:1281`). | = |
| K3 | Ctrl+C with text | Clears the draft (kept for Up). Empty: first press hints, second exits. | O UX 7; D | Same shape, with the persistence side effect in U18. | 16 |
| K4 | Ctrl+S | With text: stash and clear. On an empty prompt: restore text, cursor, pasted content and input mode. Stash survives a submit while Claude works (2.1.69), a stashed `!` command returns in shell mode (2.1.280). Both present: Unknown. | O UX 11.3; D table, changelog 2.1.19, 2.1.69, 2.1.280 | `stash` (`dispatch/mod.rs:974`): same; with both text and a stash it swaps; with neither it opens the sessions overlay. | = |
| K5 | Ctrl+R (classic inline) | Query matches; Ctrl+R again: next older; Tab or Esc: accept the match and keep editing; Enter: accept and execute at once; Ctrl+C: cancel and restore the original input; Backspace on empty: cancel. Fullscreen: a dialog with a preview, Up/Down through matches, Ctrl+S scope, Enter or Tab place the match, Esc cancels. | D "Reverse search with Ctrl+R"; keybindings `historySearch:*`; O UX 11.3 (footer `search prompts: <query>`) | `search prompts (<scope>): <query>` hint (`composer.rs:216`). Ctrl+R again: older. Enter: keeps the match in the composer, does not send (`dispatch/mod.rs:1054-1058`). Esc: restores the saved draft (`:1236`). Ctrl+C: clears the composer (`clear_or_quit` resets `search`). Tab: ends the search and keeps the match. | 14 |
| K6 | Vim NORMAL `/` | Opens reverse history search like Ctrl+R. | D "Vim editor mode" | Not mapped. | 20 |
| K7 | Paste placeholders and images | A queued message keeps its images and pasted content; a taken-back or recalled placeholder is renumbered when accepted into the input; resubmitting a recalled prompt sends the full pasted text again. | D changelog 2.1.72, 2.1.105, 2.1.224, 2.1.288, 2.1.326; D "Command history" | Pastes are expanded to plain text when the input is submitted or queued (`conversation.expand_pastes`), so a queue entry, a take back and a recall contain the full text, with no placeholder. Image paste is missing (matrix row). | 19 |
| K8 | `←` on an empty prompt with something queued | Backgrounds the session when the queue can move; stays put with a notice when it holds commands. | D "Background a session with messages queued" | `←` twice leaves to the hub (`conversation.leave_to_hub`); queue is local to the TUI. Out of scope here; the interaction is not specified in craft. | 25 |

## 4. How a test should phrase the target behaviour

These are the acceptance criteria that the engineer can turn into unit tests (the editor and the
dispatch harness already allow both). Items marked (Unknown) wait for a probe; implement the
Inferred choice and name the probe in the test.

1. Queue `[a, b]`, composer empty, Up: composer text `a\nb`, queue empty, one history-free step.
2. Queue `[a, b]`, composer `c` with the cursor on row 1, Up: composer text `a\nb\nc`, queue empty.
   Cursor: (Unknown, probe Q2) default: end of the inserted queued block.
3. Queue `[a]`, composer `x\ny` with the cursor on row 2, Up: cursor moves to row 1; queue unchanged;
   a second Up takes the queue back.
4. Queue `[]`, composer `x\ny`, cursor on row 1, Up: history entry shown, `History n/m` rule on, Down
   from its last row restores `x\ny` and removes the rule.
5. A single logical line wider than the field, cursor on its last visual row, Up: cursor on the
   previous visual row, history untouched. After the first row, Up reaches history.
6. History walk with an edit: entries `[e1, e2]`, Up (shows e2), type `!`, Up (shows e1), Down
   (shows `e2!`), Down (shows the original draft).
7. A recalled `/model` does not open the completion menu; typing a character does; a second Up from
   the recalled command shows the older entry.
8. Esc with a running turn and queue `[a, b]` and draft `c`: the turn is interrupted, composer
   stays `c`, queue is delivered after the interrupt (one message `a\nb`, Inferred).
9. A queued message is absent from history until delivered or taken back; after Up it is present
   once per message.
10. `Ctrl+P` and `Ctrl+N` behave exactly like Up and Down in every case above.
11. In the Ctrl+R search: Enter submits the match, Tab or Esc keeps it for editing, Ctrl+C restores the
    original input.

## 5. Differences and recommended craft behaviour

Priority buckets are the matrix's: P0 core, P1 common, P2 nice, P3 rare.

| # | Difference | Cells | Recommended craft behaviour | Pri |
|---|---|---|---|---|
| 1 | Take back pulls only the newest queued input (`pop_back`); older inputs stay queued. Alt+Up has the same limit and refuses when a draft exists. | U2, U22 | Up from the first row takes **all** queued inputs, in queue order, joined by `\n`; clear `queue_paused`; keep Alt+Up as a documented alias of the same action. | P1 |
| 2 | Take back is possible only with an empty composer. Claude Code takes back from the first row with a draft present and puts the queued text ahead of the draft. | U6, U12 | Condition: queue non-empty and cursor on the first visual row (draft optional). Composer text = queued joined by `\n`, then `\n`, then the draft. Cursor: end of the queued block (until probe Q2 says otherwise). | P1 |
| 3 | The composer placeholder stays `Message craft, ...` while inputs are queued. | E1 | While the queue is non-empty and the composer is empty, show `Press up to edit queued messages` (key name from the registry). | P2 |
| 4 | Esc moves every queued input back into the composer (after the draft) and interrupts; nothing is sent. Claude Code 2.1.333 and the docs interrupt, keep the queue and send it; the draft is untouched. | E2, E3 | Esc interrupts; the queue stays and is delivered after the interrupt as the next message. Remove `unqueue_into_composer` from the Esc path; keep `/unqueue` and Up as the two ways to take back. Vim INSERT Esc stays mode-only. | P1 |
| 5 | Queued inputs run as one turn each, after the turn; no delivery inside the running turn. Claude Code delivers when the tool calls finish and merges all queued messages (newline-joined) into one message. | E6 | After `turn.completed`, flush all queued inputs as **one** `turn.start` with the texts joined by `\n`; deliver mid-turn through the steer inbox (already used by Alt+S) at a tool-round boundary. Commands (`/...`) keep running one at a time at turn end. | P2 |
| 6 | Send now (`Ctrl+Enter`, `Alt+S`) steers the draft, or only the first queued input. | E5 | Send all queued inputs now (one steer, `\n`-joined) and queue the draft behind them; if the draft is the only input, steer it. Add `Ctrl+X Ctrl+S` once chords exist. | P2 |
| 7 | `Ctrl+P` / `Ctrl+N` jump straight to history. | U21, D9 | Alias them to the Up and Down actions (`composer.up`, `composer.down`) in the composer scope; keep their own meaning in the menu and footer (`select:*`, `footer:*`). | P2 |
| 8 | Up and Down move by logical line. A long wrapped line goes to history at once (the exact regression Claude Code fixed in 2.1.169). The editor has no width. | U4, D3 | Compute visual rows with the width the composer renders at (`composer::layout` already wraps by grapheme width) and move the cursor row by row; history only from the first or last visual row. Pass the field width into the Up/Down action. | P1 |
| 9 | No goal column: moving through a short or blank line loses the column. | U4, D3 | Keep the column (in display cells) across vertical moves until another movement key resets it. | P2 |
| 10 | An edit made to a recalled history entry is lost when Up or Down is pressed again. | U10, D6 | Keep a per-session map `history_pos -> edited text` (cleared on submit and on leaving history); restore the original draft only past the newest entry. Property test: no sequence of Up, Down and typing loses text. | P1 |
| 11 | No `History n/m` rule label. | U1, D5 | While `history_pos` is set, the top rule shows ` History n/m ` (`n` = 1-based position among the entries of the scope, oldest = 1; `m` = number of entries in scope) and clears at the draft. Rule text slot already exists (`composer.rs:199` `rule_hint`). | P2 |
| 12 | A recalled slash command or `@` text opens the completion popup, which then owns Up and Down. Inferred from code; blocks walking past any slash-command entry. | U14 | After `show_history` set `completion.dismissed = Some(text)` so the menu opens only after an edit. Confirm with a failing test first. | P1 (if confirmed) |
| 13 | Recall cursor placement. craft puts the cursor at the end of the recalled text. Claude Code "enters at the near edge" (2.1.169) but the exact cell is not documented. | U9, D5 | Keep end-of-text for Up until probe M3 shows otherwise; for Down use the start. Make it one function so it is a one-line change. | P3 |
| 14 | Ctrl+R: Enter only keeps the match, Esc cancels and restores, Ctrl+C clears the composer, Tab ends the search. Claude Code inline: Enter accepts and submits, Tab/Esc accept for editing, Ctrl+C cancels and restores the original. Up/Down inside the search: Unknown. | K5, U20 | Align: Enter submits, Tab/Esc keep the match, Ctrl+C restores `saved`. Decide Up/Down after probe S1. | P2 |
| 15 | Esc Esc with text does not clear the draft (a deliberate craft rule, covered by a test). Claude Code clears and saves to history, first Esc shows `esc again to clear`. | K1 | Implement as an opt-in or default per owner: first Esc arms for 800 ms and shows `esc again to clear`; second clears and remembers the draft. Update the test with the owner's decision. | P2 |
| 16 | Cleared drafts (Ctrl+C) are written to the persistent prompt history. Claude Code keeps up to ten cleared drafts for the session only; Up reaches them after a send as well. | U18, K3 | Keep a bounded, in-memory `cleared_drafts` ring (10) outside `PromptHistoryStore`; Up on an empty composer offers the newest before history. | P3 |
| 17 | Queued inputs enter history at enqueue and stay there after `/unqueue` or Esc. | E7 | Remember at delivery, or at take back (one entry per message); never at enqueue. | P2 |
| 18 | Queued inputs are drawn as `queued N:` rows above the composer, capped at three rows. Claude Code lists them in the conversation, gray, with `⎿ Queued · ctrl+x ctrl+s to send now`. | E1 | Visual parity task for the transcript view (the queue rows can stay as a fallback in narrow panes). | P2 |
| 19 | Pastes are expanded when queued, so take back and recall show the full text, not `[Pasted text #N +L lines]`; no image chips. | K7 | Keep the placeholder in the queue entry and expand on delivery; renumber placeholders when a recalled or taken-back entry is accepted. Images follow the image-input work. | P3 |
| 20 | Vim: `k`/`j` at the first/last row call history even with a queue; `/` in NORMAL does not open history search. | U15, D8, K6 | Route `k`/`j` through the same take-back-then-history logic as Up/Down (after probe V2). Map NORMAL `/` to history search. | P3 |
| 21 | Up and Down ordering of history: craft lists the workspace's entries by time; Claude Code lists the current session's prompts first, then older sessions. | U1 | Order entries session-first, then by time within the workspace. | P3 |
| 22 | `!` shell mode, its history and its queue take-back rules do not exist. | U8, U19 | Follow the `!` shell mode work (matrix row `!`): the same history key logic, separate shell history, take-back rules per the docs. | P3 |
| 23 | Esc with nothing produced yet does not return the prompt to the composer; Up after an interrupt does not rewind. | E4 | Interrupt with no output: restore the prompt into the composer. Up after an interrupt: restore and rewind (matrix rewind rows). | P2 |
| 24 | Child/subagent view: take back must act on the viewed session's queue only. | U17 | Verify with a test; no change expected because the queue is cleared on session change. | P3 |
| 25 | `←` with a queue: undefined in craft. | K8 | Out of scope; record when the hub work defines it. | P3 |


## 6. Unresolved cells and the probes that settle them

Each probe is a step in `scripts/research/probe-composer-keys.sh`; the output lands in
`docs/tui/research-captures/composer-keys/`.

| Cell | Question | Probe | Expected, from the docs |
|---|---|---|---|
| U11, D5, rule | `History n/m`: numbering direction, the oldest entry, whether the rule disappears at the draft, cursor after the draft is restored | `H1`, `H2` | `3/3`, `2/3`, `1/3`; stays at `1/3`; rule gone at the draft |
| U10 | Edit of a recalled entry survives Up then Down | `H3` | Yes (2.1.149) |
| U14 | Recalled `/help` opens no menu; next Up is history | `H4` | No menu; Up reaches the older entry |
| U18 | Cleared draft recovery, cursor | `H5` | Restored, cursor at end; one Up away after a send |
| U3, U5 | Up from mid-line on row 1 goes straight to history | `M1` | History at once |
| U4, D3 | Goal column across short and blank rows | `M1`, `M2` | Column kept |
| (rows) | Wrapped line walks visual rows; recall edge | `M3` | Rows first, then history |
| U21, D9 | Ctrl+P/Ctrl+N behave as Up/Down; Down with a draft on the last row | `M4`, `M5` | Same as Up/Down; nothing |
| U2 | Take back all: separator, cursor, queue gone, Enter merges | `Q1` | `a\nb`; one entry on Enter; a `popAll` queue record |
| U6 | Take back with a draft: order, separator, cursor | `Q2` | `a\nb\ndraft` |
| U7 | Cursor row 2 then row 1 | `Q3` | Cursor first, then take back |
| D2 | Down with a queue | `Q4` | No effect |
| U12 | History reachable while busy; Up after queueing | `Q5` | History with nothing queued, take back after |
| U8 | Queued `!` take back | `Q6` | Composer in shell mode |
| E2 | Esc with queue and draft: draft kept, queue sent as one or two messages | `E1` | Draft kept; queue sent |
| E5 | Ctrl+X Ctrl+S with queue and draft | `E2` | Queue first, draft behind |
| E6, E7 | Turn end delivery: one user message or two; history entries afterwards | `E3` | One message, newline-joined |
| K1 | Esc Esc with text, Up | `E4` | Cleared, then recalled by Up |
| K5, U20 | Ctrl+R: Up/Down, Tab, Esc, Enter, Ctrl+C; stash with both present | `S1`-`S3` | As Documented |
| U15, D8, E3 | vim NORMAL `k`/`j`/arrows, queue take back, Esc in INSERT | `V1`-`V3` | History at the edge; INSERT Esc does not interrupt |

Also unknown and not probed: the bell or flash when Up has nowhere to go, behaviour under the
fullscreen renderer (`/tui fullscreen`) where the Ctrl+R search is a dialog, and Windows terminals
without extended keys.

## 7. Notes on conflicting evidence

- **Esc with a queue.** Changelog 2.1.0 ("Esc key with queued prompts to only move them to input
  without canceling the running task"), 2.1.69 ("Use Up arrow to pull queued messages back"),
  2.1.119 and 2.1.295 say Esc pulled queued messages into the prompt. The current docs (Esc row and
  "Press Esc to interrupt the turn without submitting your draft. Claude Code keeps what you queued
  and sends it right away") and capture `22` (2.1.333) say Esc interrupts and the queue is sent.
  The spec follows the current docs and the capture; probe `E1` confirms with a draft present.
- **"Up on an empty composer".** The older UX table says Up pulls the queue back; the docs say "from
  the first line of the input box", which also covers a draft. The docs win; probe `Q2` confirms.
- **Where the changelog describes a fix** (2.1.20, 2.1.149, 2.1.169, 2.1.327), the fixed behaviour is
  taken as current. #63670 reported the pre-2.1.169 behaviour on 2.1.156; it is not evidence against
  the fix.
- **#102146** (VS Code extension: Up over a multi-line draft replaces it) concerns the extension's
  own input, not the terminal composer. It shows why craft's property test "history navigation
  never loses the draft" must be kept.
