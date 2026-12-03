# Craft TUI keyboard shortcuts

Every key goes through the keybinding registry (`commands::keybindings`): a
key press is resolved against the scopes that are active at that moment, most
specific first, and yields a command. The help overlay (F1) is generated from
the same registry, so it shows the bindings in effect, including your
overrides.

The tables between the `generated` markers are produced from
`Registries::builtin()` by `crates/craft-tui/tests/docs.rs`; that test fails
when this file and the code disagree
(`UPDATE_DOCS=1 cargo test -p craft-tui --test docs` rewrites them).

## The essentials

| You want to | Press |
|---|---|
| Send the message | Enter |
| Start a new line | Ctrl+J, Alt+Enter, or `\` then Enter (Shift+Enter where the terminal reports it; F1 says whether yours does) |
| Complete a command or path | Tab (Up/Down choose) |
| Interrupt the running turn | Esc (queued input is sent next; the draft stays) |
| Send queued input to the running turn now | Ctrl+X Ctrl+S (Ctrl+Enter where the terminal reports it; Alt+S) |
| Clear the draft | Ctrl+C, or Esc twice (Up brings it back) |
| Leave (sessions keep running) | Ctrl+C twice, Ctrl+Q, `/exit` |
| Scroll | PgUp / PgDn, Ctrl+Home / Ctrl+End, the mouse wheel |
| Expand everything | Ctrl+O |
| Expand one item | Ctrl+Up / Ctrl+Down to focus it, Enter; or click it |
| Search the conversation | Ctrl+F (Enter: older match, Esc: close) |
| Jump between your prompts | Alt+{ / Alt+} |
| Earlier inputs | Up from the first row, Down from the last (Ctrl+P / Ctrl+N are the same keys) |
| Search earlier inputs | Ctrl+R (Ctrl+S: this workspace / session / all; Enter sends the match, Tab or Esc edits it, Ctrl+C cancels) |
| Put the draft aside, bring it back | Ctrl+S |
| Edit the draft in `$EDITOR` | Ctrl+G |
| Take back queued input | Up from the first row of the composer (Alt+Up from any row): all of it, one per line, ahead of the draft |
| Copy the last response | `/copy` (`/copy 2` the one before) |
| Sessions, tasks, approvals | Ctrl+S (empty composer, nothing stashed), Ctrl+T, Alt+A |
| Every session at a glance (agent hub) | Left twice on an empty composer, `/hub`, `craft agents` |
| Choose the model | Alt+P or `/model` (Left/Right change the effort) |
| Review uncommitted changes | `/diff` (Enter or Right opens a file, Left or Esc goes back) |
| Change the permission mode | Shift+Tab (default, accept edits, plan; bypass only when enabled), `/plan` |
| Permission rules, skills | `/permissions` (`d` revokes a grant), `/skills` (Enter writes `/name`) |
| Any command | F2 (Ctrl+G outside the composer) |
| Shortcuts, help | `?` on an empty composer, F1 |

## Scopes

| Scope | Active when |
|---|---|
| `global` | always (lowest priority) |
| `component:composer` | the conversation has the focus |
| `component:composer-empty` | the composer is empty (in front of the composer scope; `?` is text otherwise) |
| `component:composer-prefix` | only for the key pressed right after the prefix key (`composer.prefix`, Ctrl+X): Ctrl+X Ctrl+S is `composer.steer` bound here |
| `component:history-search` | Ctrl+R history search is active |
| `component:transcript-search` | Ctrl+F transcript search is active |
| `component:transcript` | a transcript item is focused (in front of the composer scope) |
| `component:approval` | the approval prompt is shown (in front of the composer scope) |
| `component:approval-comment` | a comment is being typed in the prompt |
| `component:dialog` | a confirmation is shown |
| `component:list` | an overlay with a list has the focus |
| `component:search` | the search field of the session browser |
| `component:palette` | the command palette |
| `component:form` | the new-session form |
| `screen:agents` | the agent hub (its dispatch input has the focus: no `component:list`, so printable keys are text) |
| `screen:<route>` | that overlay is open |

A key that no binding claims is text for the focused input.

## Default bindings

<!-- generated:keybindings -->
| Scope | Key | Command | What it does |
|---|---|---|---|
| global | Ctrl+c | `app.clear_or_quit` | Clear the draft, then leave |
| global | Ctrl+q | `app.exit` | Exit |
| global | Ctrl+l | `app.refresh` | Refresh |
| global | Alt+a | `nav.approvals` | Pending approvals |
| global | Ctrl+t | `nav.executions` | Background tasks |
| global | F1 | `nav.help` | Help and keyboard shortcuts |
| global | Ctrl+g | `nav.palette` | Command palette |
| global | F2 | `nav.palette` | Command palette |
| global | Ctrl+s | `nav.sessions` | Browse sessions |
| component:agent-panel | Ctrl+n | `subagents.down` | Agent footer: next row |
| component:agent-panel | Down | `subagents.down` | Agent footer: next row |
| component:agent-panel | Esc | `subagents.escape` | Return the focus to the composer |
| component:agent-panel | f | `subagents.foreground` | Move the selected agent to the foreground |
| component:agent-panel | Enter | `subagents.open` | View the selected agent (on the pill: the tasks) |
| component:agent-panel | x | `subagents.stop` | Stop the selected agent |
| component:agent-panel | Ctrl+p | `subagents.up` | Agent footer: previous row |
| component:agent-panel | Up | `subagents.up` | Agent footer: previous row |
| component:approval | a | `dialog.approve` | Approve once |
| component:approval | s | `dialog.approve_session` | Approve for the session |
| component:approval | r | `dialog.reject` | Reject |
| component:approval | c | `prompt.comment` | Add a comment |
| component:approval | Enter | `prompt.confirm` | Confirm the focused option |
| component:approval | 1 | `prompt.pick1` | Option 1 |
| component:approval | 2 | `prompt.pick2` | Option 2 |
| component:approval | 3 | `prompt.pick3` | Option 3 |
| component:approval | 4 | `prompt.pick4` | Option 4 |
| component:approval | 5 | `prompt.pick5` | Option 5 |
| component:approval | Esc | `ui.cancel` | Cancel / close |
| component:approval | Down | `ui.down` | Down |
| component:approval | j | `ui.down` | Down |
| component:approval | Up | `ui.up` | Up |
| component:approval | k | `ui.up` | Up |
| component:approval-comment | Esc | `prompt.comment_cancel` | Discard the comment |
| component:approval-comment | Enter | `prompt.comment_done` | Keep the comment |
| component:composer | Tab | `composer.complete` | Complete command or path |
| component:composer | Ctrl+n | `composer.down` | Down (popup, focus, text, history) |
| component:composer | Down | `composer.down` | Down (popup, focus, text, history) |
| component:composer | Alt+Up | `composer.edit_queued` | Take back the queued inputs |
| component:composer | Esc | `composer.escape` | Close popup / interrupt the turn / twice: clear the draft |
| component:composer | Alt+v | `composer.expand_pastes` | Show collapsed pastes |
| component:composer | Ctrl+g | `composer.external_editor` | Edit in $EDITOR |
| component:composer | Ctrl+r | `composer.history_search` | Search the input history |
| component:composer | Alt+Enter | `composer.newline` | New line |
| component:composer | Ctrl+j | `composer.newline` | New line |
| component:composer | Shift+Enter | `composer.newline` | New line |
| component:composer | Ctrl+x | `composer.prefix` | Key prefix (then Ctrl+S: send now) |
| component:composer | Ctrl+s | `composer.stash` | Stash or restore the draft |
| component:composer | Alt+s | `composer.steer` | Send queued input now |
| component:composer | Ctrl+Enter | `composer.steer` | Send queued input now |
| component:composer | Enter | `composer.submit` | Send / run |
| component:composer | Ctrl+p | `composer.up` | Up (popup, focus, queued inputs, text, history) |
| component:composer | Up | `composer.up` | Up (popup, focus, queued inputs, text, history) |
| component:composer | Left | `conversation.leave_to_hub` | Cursor left; twice on an empty composer: the agent hub |
| component:composer | Shift+Tab | `session.cycle_permission_mode` | Cycle the permission mode |
| component:composer | Alt+p | `session.model` | Select the model |
| component:composer | Ctrl+o | `transcript.detail` | Toggle the detailed view |
| component:composer | Alt+j | `transcript.focus_next` | Focus the next item |
| component:composer | Ctrl+Down | `transcript.focus_next` | Focus the next item |
| component:composer | Alt+k | `transcript.focus_prev` | Focus the previous item |
| component:composer | Ctrl+Up | `transcript.focus_prev` | Focus the previous item |
| component:composer | Alt+} | `transcript.next_prompt` | Jump to the next prompt |
| component:composer | Alt+{ | `transcript.prev_prompt` | Jump to the previous prompt |
| component:composer | Ctrl+f | `transcript.search` | Search the transcript |
| component:composer | Ctrl+Home | `ui.first` | First / oldest |
| component:composer | Ctrl+End | `ui.last` | Last / newest |
| component:composer | PageDown | `ui.page_down` | Page down |
| component:composer | PageUp | `ui.page_up` | Page up |
| component:composer-empty | ? | `composer.shortcuts` | Show shortcuts |
| component:composer-prefix | Ctrl+s | `composer.steer` | Send queued input now |
| component:dialog | y | `dialog.yes` | Confirm |
| component:dialog | Esc | `ui.cancel` | Cancel / close |
| component:dialog | n | `ui.cancel` | Cancel / close |
| component:form | Enter | `ui.activate` | Activate |
| component:form | Esc | `ui.cancel` | Cancel / close |
| component:form | Down | `ui.down` | Down |
| component:form | Tab | `ui.down` | Down |
| component:form | Right | `ui.next_tab` | Next tab or choice |
| component:form | Left | `ui.prev_tab` | Previous tab or choice |
| component:form | Shift+Tab | `ui.up` | Up |
| component:form | Up | `ui.up` | Up |
| component:history-search | Ctrl+s | `composer.history_scope` | Search this session, workspace or all |
| component:list | Enter | `ui.activate` | Activate |
| component:list | Esc | `ui.cancel` | Cancel / close |
| component:list | q | `ui.cancel` | Cancel / close |
| component:list | Down | `ui.down` | Down |
| component:list | j | `ui.down` | Down |
| component:list | Home | `ui.first` | First / oldest |
| component:list | g | `ui.first` | First / oldest |
| component:list | End | `ui.last` | Last / newest |
| component:list | G | `ui.last` | Last / newest |
| component:list | Tab | `ui.next_tab` | Next tab or choice |
| component:list | PageDown | `ui.page_down` | Page down |
| component:list | PageUp | `ui.page_up` | Page up |
| component:list | Shift+Tab | `ui.prev_tab` | Previous tab or choice |
| component:list | Up | `ui.up` | Up |
| component:list | k | `ui.up` | Up |
| component:palette | Enter | `ui.activate` | Activate |
| component:palette | Esc | `ui.cancel` | Cancel / close |
| component:palette | Down | `ui.down` | Down |
| component:palette | PageDown | `ui.page_down` | Page down |
| component:palette | PageUp | `ui.page_up` | Page up |
| component:palette | Up | `ui.up` | Up |
| component:search | Enter | `ui.activate` | Activate |
| component:search | Esc | `ui.cancel` | Cancel / close |
| component:transcript | Tab | `transcript.open_child` | Open the child session |
| component:transcript | Enter | `transcript.toggle` | Expand / collapse the focused item |
| component:transcript-search | Ctrl+f | `transcript.search_next` | Next (older) match |
| component:transcript-search | Enter | `transcript.search_next` | Next (older) match |
| screen:agent-detail | Left | `subagents.back` | Back to the tasks |
| screen:agent-detail | f | `subagents.foreground` | Move the selected agent to the foreground |
| screen:agent-detail | x | `subagents.stop` | Stop the selected agent |
| screen:agent-detail | Space | `ui.activate` | Activate |
| screen:agents | Tab | `agents.children` | List the child sessions under the row |
| screen:agents | Enter | `agents.enter` | Open the row, fold the group, or start the typed task |
| screen:agents | Ctrl+f | `agents.find` | Filter the sessions |
| screen:agents | Alt+Down | `agents.group_next` | Next group |
| screen:agents | Alt+Up | `agents.group_prev` | Previous group |
| screen:agents | ? | `agents.help` | Help (input empty) |
| screen:agents | Shift+Down | `agents.move_down` | Move the row down in its group (saved for every client) |
| screen:agents | Shift+Up | `agents.move_up` | Move the row up in its group (saved for every client) |
| screen:agents | Right | `agents.open` | Open the selected session |
| screen:agents | Space | `agents.peek` | Peek at the selected session |
| screen:agents | Alt+p | `agents.pin` | Pin or unpin the session |
| screen:agents | Alt+r | `agents.rename` | Rename the session |
| screen:agents | Alt+x | `agents.stop` | Interrupt the session; again: archive |
| screen:agents | Esc | `ui.cancel` | Cancel / close |
| screen:agents | Down | `ui.down` | Down |
| screen:agents | Home | `ui.first` | First / oldest |
| screen:agents | End | `ui.last` | Last / newest |
| screen:agents | PageDown | `ui.page_down` | Page down |
| screen:agents | PageUp | `ui.page_up` | Page up |
| screen:agents | Up | `ui.up` | Up |
| screen:diff | Right | `ui.next_tab` | Next tab or choice |
| screen:diff | Left | `ui.prev_tab` | Previous tab or choice |
| screen:executions | f | `subagents.foreground` | Move the selected agent to the foreground |
| screen:executions | x | `subagents.stop` | Stop the selected agent |
| screen:model | Right | `ui.next_tab` | Next tab or choice |
| screen:model | Left | `ui.prev_tab` | Previous tab or choice |
| screen:permissions | Delete | `permissions.revoke` | Revoke the selected grant |
| screen:permissions | d | `permissions.revoke` | Revoke the selected grant |
| screen:permissions | r | `ui.reload` | Reload the list |
| screen:sessions | n | `nav.new-session` | New session form |
| screen:sessions | x | `ui.archive` | Archive selected |
| screen:sessions | / | `ui.search` | Search |
| screen:skills | r | `ui.reload` | Reload the list |
| screen:usage | Right | `ui.next_tab` | Next tab or choice |
| screen:usage | Left | `ui.prev_tab` | Previous tab or choice |
<!-- /generated:keybindings -->

Notes:

* **Shift+Enter** and **Ctrl+Enter** are only distinguishable from Enter on
  terminals that implement the kitty keyboard protocol. Craft asks the
  terminal at start-up and enables the protocol when it is there. Elsewhere
  Shift+Enter arrives as Enter and submits; use Ctrl+J or Alt+Enter.
* **Esc** in the composer does the first thing that applies: close the
  completion popup, leave vim insert or visual mode, close transcript search,
  leave history search (the match stays, ready to edit), leave the
  transcript focus, close the shortcuts panel, dismiss an error
  notification, interrupt the running turn, return to the newest content.
  Interrupting keeps the queue and the draft: the queued inputs are sent as
  the next message once the turn has stopped. A single Esc never discards
  the draft. With a draft and no running turn, the first Esc shows `esc
  again to clear` and a second one within 800 ms clears the draft and keeps
  it for Up (see Ctrl+C). On an empty composer Esc twice opens the rewind
  picker. Interrupting a turn that has produced nothing yet puts its prompt
  back into an empty composer, and the first Up on an empty composer after
  an interrupt gives the interrupted prompt back (the turn stays in the
  conversation: craft's rewind forks the session, so Up does not rewind).
* **Two-key bindings.** `composer.prefix` (Ctrl+X) makes the next key
  resolve in the `component:composer-prefix` scope; a key that is not bound
  there is handled as usual. Ctrl+X Ctrl+S is "send now" on every terminal.
  Rebind either half like any other binding.
* **Send now** (`composer.steer`): the queued inputs go to the running turn
  at once, as one message (`turn.steer`), and the draft queues behind them.
  With nothing queued the draft itself goes to the turn. A queued skill
  activation (`/skill-name`) is a command and keeps waiting for the end of
  the turn.
* **Ctrl+S** and **Ctrl+G** follow Claude Code in the composer (stash, external
  editor) and keep Craft's meaning everywhere else (sessions, palette). With
  an empty composer and nothing stashed, Ctrl+S still opens the sessions.
* **Vim mode** (`editor_mode = "vim"`) adds normal and visual modes to the
  composer: `h l j k w b e 0 ^ $ gg G`, counts, `d c y` with motions and
  doubled, `x X D C s S r p P u`, `i a I A o O`, `v`; `/` in normal mode
  opens the history search, and `k` / `j` at the first / last line are Up /
  Down. These keys are the vim model's own, like the editing keys below.
* **Ctrl+C** clears the draft and keeps it for Up, like Esc twice. The
  newest ten cleared drafts stay reachable while craft runs (Up, Down and
  the history search), also after an input was sent; they are not written
  to the prompt history store. In the history search it cancels the search
  and restores the input as it was. With an empty draft the first press asks, and a second press
  within 800 ms leaves. Leaving only detaches this client.
* **History search** (Ctrl+R): typing narrows, Ctrl+R again goes to an older
  match, Ctrl+S changes the scope. Enter accepts the match and sends it; Tab
  and Esc accept it for editing; Ctrl+C, or Backspace on an empty query,
  cancels and restores the input.
* In the approval prompt a **digit** chooses an option at once, except for a
  high-risk request, where it moves the focus and Enter confirms. `a`, `s`
  and `r` approve once, approve for the session (when offered) and reject.
  Rejecting from the conversation ("No, and tell craft what to do
  differently") makes the next message the feedback: Enter steers the
  running turn with it.
* **Shift+Tab** in the composer asks the daemon for the next permission
  mode; presses made while a change is on its way are coalesced, and the
  footer shows the mode asked for until the server answers.
* **Left** in the composer is a cursor movement. On an empty composer the
  first press shows `Press ← again for the agent list` for 3 s and a second
  press within that window detaches from the session (it keeps running) and
  shows the agent hub; any other key cancels the hint
  (`left_opens_hub = false` turns this off). While inputs are queued Left
  stays put and says how to empty the queue (send now, Up, `/unqueue`): the
  queue lives in this client and would be dropped on leaving. In the hub, `Space`, `Right`,
  `Home`, `End` and `?` act on the list only while the input is empty;
  otherwise they edit the input. See [`design.md`](design.md) §15.
* **Up and Down** in the composer (Ctrl+P and Ctrl+N are the same
  commands) move in the completion popup when it is open and between
  focused transcript items when one is focused. Otherwise they move the
  cursor by *displayed row*: a long line that wraps is walked row by row,
  and the column is kept across short and blank rows. Only from the first
  row does Up leave the text: it takes the queued inputs back when there
  are any (all of them, one per line, ahead of the draft; Enter queues the
  result again as one input), else it recalls the previous input. Down from
  the last row goes to the next newer input and, past the newest, back to
  the draft. While an earlier input is shown the rule above the composer
  reads `History n/m` (the oldest is 1). An edit made to a recalled input
  stays with it while you move on and is there when you come back. A
  recalled `/command` or `@path` opens no completion popup until it is
  edited, so Up and Down keep walking the history. In vim normal mode `k`
  on the first line and `j` on the last are these same keys.
* The behaviour of these keys follows Claude Code; the cell-by-cell
  comparison and the cells still waiting for a hands-on probe are in
  [`../research/tui/claude-code-composer-keys.md`](../research/tui/claude-code-composer-keys.md).

## Editing text in the composer

These keys are the editor's own (`components::editor`); they are not
commands and cannot be rebound.

<!-- generated:editing -->
| Keys | Effect |
|---|---|
| Left / Right, Ctrl+B / Ctrl+F | move by character |
| Ctrl+Left / Ctrl+Right, Alt+B / Alt+F | move by word |
| Home / End, Ctrl+A / Ctrl+E | start / end of the line |
| Up / Down | move by displayed row, keeping the column; history at the first / last row |
| Backspace, Ctrl+H / Delete, Ctrl+D | delete backward / forward |
| Ctrl+W, Alt+Backspace / Alt+D | delete the word before / after the cursor |
| Ctrl+K / Ctrl+U | delete to the end / start of the line |
| Ctrl+Y | paste what was last deleted with Ctrl+K, Ctrl+U, Ctrl+W or Alt+D |
| Alt+Y | right after Ctrl+Y: replace it with an earlier deletion |
| Ctrl+Z, Ctrl+_ | undo |
<!-- /generated:editing -->

## Changing bindings

Bindings are part of `TuiConfig::keybindings` (see
[`configuration.md`](configuration.md)): a list of `{scope, chord, command}`.
A user binding replaces whatever was bound to that key in that scope;
`command: "none"` removes a binding. Chords are written like `ctrl+enter`,
`alt+s`, `shift+tab`, `f2`, `pageup`, `?`. Command ids are the ones in the
table above. Invalid entries are reported at start-up and skipped.
