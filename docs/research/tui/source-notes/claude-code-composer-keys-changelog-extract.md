# Claude Code changelog extract: composer Up/Down, history, queued messages

- Source: <https://raw.githubusercontent.com/anthropics/claude-code/main/CHANGELOG.md>, fetched
  2026-12-03. The newest version in the file at that time was `2.1.335`; the hands-on captures in
  this repository were taken on `2.1.333`.
- Selection: every bullet of the changelog that concerns the Up and Down arrows in the prompt box,
  prompt (command) history, draft recovery, the message queue (enqueue, display, merge, take back,
  send now), Esc with queued messages, Ctrl+R, Ctrl+S stash, vim-mode history, readline keys that
  move the cursor in multi-line input, and the agent-view `←` interaction with queued messages. The
  selection was made by keyword search followed by manual review; bullets about unrelated Esc or
  arrow uses (permission prompts, dialogs, pickers, plugin menus) are left out.
- Text is verbatim after the bullet marker. Each line is prefixed with the version that introduced
  it. Within a theme the order is newest first, as in the changelog. A bullet that fits two themes
  appears in both. Entries tagged `[VSCode]`, `[Cloud sessions]`, `[Remote Control]` and similar
  describe other surfaces; they are kept because they show intended semantics, but they are not
  evidence for the terminal composer.
- Used by: [`../claude-code-composer-keys.md`](../claude-code-composer-keys.md).

## 1. Up/Down: cursor movement versus history (composer, wrapped and multi-line input)

- `2.1.334` — Fixed the cursor landing one character off on wrapped prompt lines that start with a full-width space
- `2.1.327` — Fixed up and down losing the cursor's column over a short or blank line
- `2.1.326` — Fixed Up, Down, End and mouse clicks putting the cursor on the wrong row of a prompt that wraps
- `2.1.314` — Fixed ↓ selecting footer items hidden by the ? help menu, the command list or a paste hint
- `2.1.284` — Fixed ↓ in shell mode selecting a hidden background-tasks pill, which stopped Backspace and Ctrl+U from editing the prompt
- `2.1.282` — Fixed the cursor landing before the end of a prompt recalled from history when the prompt contains a tab
- `2.1.169` — Fixed Up/Down arrows jumping to command history past the wrapped rows of a long input line — they now move through each visual row first, and history recall enters at the near edge
- `2.1.166` — Fixed the cursor sticking at the end of the first line when typing a multiline prompt in the `claude agents` dispatch and reply inputs
- `2.1.132` — Fixed cursor landing mid-grapheme on Ctrl+E/A/K/U/arrow keys when an Indic conjunct or ZWJ emoji wraps across lines
- `2.1.113` — `Ctrl+A` and `Ctrl+E` now move to the start/end of the current logical line in multiline input, matching readline behavior
- `2.1.92` — Fixed `ctrl+e` jumping to the end of the next line when already at end of line in multiline prompts
- `2.1.84` — Fixed up/down arrow keys being unresponsive when a footer item is focused
- `2.1.84` — Fixed `Ctrl+U` (kill-to-line-start) being a no-op at line boundaries in multiline input, so repeated `Ctrl+U` now clears across lines
- `2.1.20` — Fixed up/down arrow keys in multi-line and wrapped text input to prioritize cursor movement over history navigation
- `2.1.20` — Fixed draft prompt being lost when pressing UP arrow to navigate command history

## 2. History recall: editing a recalled entry, drafts, duplicates, ordering, scope

- `2.1.333` — Fixed most prompts typed while Claude was working being lost from history when Claude Code exited before sending them
- `2.1.327` — Changed prompt history to leave out most launch prompts of sessions that another Claude Code session started, such as `claude --bg` run by Claude
- `2.1.326` — Fixed pasted text and images being dropped when ↑ recalls a draft cleared with Esc Esc
- `2.1.299` — Fixed `←` not saying why it stayed put over a queued message while Remote Control is on
- `2.1.292` — Improved Ctrl+C draft recovery: a cleared prompt now stays reachable with Up after a slash command or a sent message
- `2.1.288` — Added recovery for a prompt cleared with Ctrl+C: pressing Up on the empty prompt brings the draft back, including pasted text and images
- `2.1.280` — Fixed IDE selection being dropped when a sent prompt comes back into the input, such as pressing Esc to edit it, rewinding to it, or pressing Esc while startup hooks run
- `2.1.277` — Fixed a crash ("unrecoverable interface error") when the prompt held text containing terminal color codes, for example a prompt recalled from history or text loaded from the external editor
- `2.1.268` — Fixed `@` file and `/` command suggestions not appearing after recalling a previous prompt with the up arrow and editing it
- `2.1.243` — Fixed Ctrl+R history search and up-arrow history breaking when `~/.claude/history.jsonl` contains a malformed entry
- `2.1.239` — Fixed masked (password-style) inputs such as the login code field letting their text be pasted back with Ctrl+Y elsewhere or saved to prompt history when cleared with double Esc
- `2.1.224` — Fixed recalled or restored paste content occasionally attaching wrong data or silently losing text when the paste had aged out or placeholder numbers collided
- `2.1.224` — Changed recalled paste placeholder numbers to renumber when accepted into the input
- `2.1.221` — Fixed @-mentioned files being silently dropped when pressing Esc to retract a prompt and resubmitting it
- `2.1.218` — Fixed prompt history entries being dropped or duplicated when history writes raced or failed
- `2.1.172` — Fixed up-arrow prompt history showing the main agent's prompts while a subagent's chat tab is open
- `2.1.160` — Fixed mouse wheel scrolling prompt history instead of the transcript right after opening a session from the agents list
- `2.1.149` — Fixed editing a recalled prompt-history entry losing the edit when navigating further up/down with arrow keys
- `2.1.149` — Fixed a race where a just-submitted prompt could appear twice in the up-arrow history
- `2.1.147` — Prompt history no longer records consecutive duplicate entries — recalling a prompt with arrow-up and submitting it again won't add another copy
- `2.1.141` — Fixed cancelled prompts being removed from Up-arrow history when auto-restored into the input box, avoiding duplicate entries
- `2.1.141` — Fixed prompts cancelled with Ctrl+C/Esc before any response being dropped from Up-arrow history
- `2.1.139` — Fixed Bash-mode up-arrow history repeating the first entry and clobbering the in-progress draft
- `2.1.89` — Fixed prompt history entries containing CJK or emoji being silently dropped when they fall on a 4KB boundary in `~/.claude/history.jsonl`
- `2.1.73` — Improved Up arrow after interrupting Claude — now restores the interrupted prompt and rewinds the conversation in one step
- `2.1.72` — Improved up-arrow history to show current session's messages first when running multiple concurrent sessions
- `2.1.0` — Fixed pasted content being lost when replaying prompts from history using up arrow or Ctrl+R search
- `2.0.73` — Fixed slow input history cycling and race condition that could overwrite text after message submission

## 3. Queued messages: enqueue, display, merge, take back with Up, send now

- `2.1.335` — Fixed `/rewind` leaving out the row of a stopped `context: fork` skill when a message was queued as you pressed Esc, so its edits counted under the prompt before
- `2.1.330` — Fixed `/rewind` sometimes restoring an older version of a file when two queued prompts, or stacked skills, ran together right after a turn that changed it
- `2.1.326` — Fixed Up and Esc moving the main conversation's queued messages into the prompt box of a subagent or teammate you are viewing
- `2.1.326` — Fixed a long queued message hiding Claude's reply while it streams, and erasing it from scrollback in the classic renderer
- `2.1.326` — Improved the send-now hint under queued messages: it now says "Queued" and no longer looks like part of your message
- `2.1.325` — Fixed the OpenTelemetry `user_prompt` event leaving out earlier messages' text when queued messages merged into one turn in VS Code, or when one message had an image
- `2.1.312` — Added click to send: in fullscreen, clicking the "to send now" hint under a queued message sends it right away, as its key does
- `2.1.311` — Fixed ↑ in an agent's chat tab recalling a message that was still waiting to be delivered, so resending it sent a second copy
- `2.1.309` — Fixed ctrl+enter (send now) only queuing a message when pressed before the response had started, and restarting a prompt's hooks while leaving the message queued when pressed while those hooks were running
- `2.1.299` — Added a `queue` door to the `session.append` mod hook, so a mod can make the transcript's queue records differ from the prompt as sent
- `2.1.299` — Fixed queued prompts sent as content blocks over `--input-format stream-json` running together without a line break when merged into one turn
- `2.1.296` — Fixed a prompt sent while SessionStart hooks were still running vanishing when `←` moved the session to the background; it is still not sent, but `↑` now brings it back
- `2.1.295` — Fixed a queued message being lost when pulled back into the prompt with `↑` or `Esc` just after `←`: prompt history now keeps it
- `2.1.293` — Fixed a message sent while Claude was working being lost when `←` moved the session to the background; if a queued message can't move, `←` now stays put and says so
- `2.1.288` — Fixed the "What should Claude do instead?" hint showing on the Interrupted row after sending queued messages with ctrl+enter
- `2.1.287` — Changed replies from `claude agents` to arrive as queued messages; slash commands other than `/stop` sent while a turn is running now run when it ends
- `2.1.286` — Improved send now (ctrl+enter) in a subagent's view: it now moves the subagent's running command to the background so your message is read right away
- `2.1.286` — Changed prompts sent while nothing is running or queued to show in the normal text color right away instead of gray
- `2.1.286` — Changed the send-now key (ctrl+enter) to move a skill's own shell command to the background instead of ending it
- `2.1.282` — Fixed the send-now hint showing ctrl+enter on terminals that send it as a newline (Windows Terminal before 1.25); it now shows ctrl+x ctrl+s there
- `2.1.281` — Fixed a message queued while Claude is working losing or changing the IDE selection it was written with, and queued messages not showing their selection
- `2.1.281` — Changed send now (ctrl+enter or ctrl+x ctrl+s) to move running tools to the background instead of cancelling the turn
- `2.1.281` — Changed queued messages to show in the conversation above the spinner instead of under it
- `2.1.277` — Fixed Enter on a selected agent panel row doing nothing when `keybindings.json` rebinds Enter in the Chat context, for example to `chat:queueSubmit`
- `2.1.275` — Added a send-now key (ctrl+enter, or ctrl+x ctrl+s) that interrupts the current turn and sends all queued messages at once; sent and queued messages show in gray until the model receives them
- `2.1.243` — Changed `/model`, `/fast`, and `/effort` to also run immediately instead of queueing until the turn ends on Bedrock, Vertex, and Foundry and when telemetry is disabled
- `2.1.234` — Fixed a queued `!` shell command being sent to the model as plain text after pressing up-arrow to edit the queued input
- `2.1.234` — Fixed queued messages reappearing in the prompt history while still queued, Esc while selecting a queued message no longer interrupts the turn, and `!` mode no longer sticks after a mid-turn submit
- `2.1.181` — Fixed user prompts queued mid-turn not showing a full-width background highlight in the transcript
- `2.1.110` — Fixed queued messages briefly appearing twice during multi-tool-call turns
- `2.1.105` — Fixed images attached to queued messages (sent while Claude is working) being dropped
- `2.1.105` — Fixed queued user prompts disappearing from focus mode
- `2.1.85` — Fixed prompts getting stuck in the queue after running certain slash commands, with up-arrow unable to retrieve them
- `2.1.83` — Fixed queued commands flickering during streaming responses
- `2.1.83` — `/status` now works while Claude is responding, instead of being queued until the turn finishes
- `2.1.83` — Fixed API 400 error when a pasted image was queued during a failing tool call
- `2.1.78` — Fixed queued prompts being concatenated without a newline separator
- `2.1.72` — Fixed queued messages not showing attached images, and images being lost when pressing ↑ to edit a queued message
- `2.1.70` — Improved `/rename` to work while Claude is processing, instead of being silently queued
- `2.1.38` — Fixed Tab key queueing slash commands instead of autocompleting
- `2.1.30` — Changed `/model` to execute immediately instead of being queued
- `2.1.0` — Fixed images in queued prompts showing as "[object Object]" when pressing Esc to cancel
- `2.1.0` — Fixed images being silently dropped when queueing messages while backgrounding a task
- `2.0.70` — Fixed input being cleared when processing queued commands while the user was typing
- `2.0.36` — Fixed queued messages being incorrectly executed as bash commands
- `2.0.36` — Fixed input being lost when typing while a queued message is processed
- `2.0.21` — Fixed an issue where queued commands don't have access to previous messages' output
- `0.2.75` — Hit Enter to queue up additional messages while Claude is working

## 4. Esc with queued messages, interrupt, Esc Esc

- `2.1.333` — Fixed a queued message being sent without the interrupted tool's result when pressing Esc while a tool was running
- `2.1.239` — Fixed a race where pressing Esc with a prompt queued could let the next turn finish early, leaving the session idle while Claude was still working and letting a later resubmit repeat actions
- `2.1.196` — Fixed Esc Esc at an idle prompt not opening the rewind menu (regression); use Ctrl+C or Ctrl+X Ctrl+K to stop background agents
- `2.1.141` — Fixed prompts cancelled with Ctrl+C/Esc before any response being dropped from Up-arrow history
- `2.1.133` — Fixed Remote Control stop/interrupt from claude.ai not fully canceling the CLI session the same way local Esc does, causing queued messages to never advance after interrupting a stuck tool or prompt
- `2.1.119` — Vim mode: Esc in INSERT no longer pulls a queued message back into the input; press Esc again to interrupt
- `2.1.83` — `Ctrl+L` now clears the screen and forces a full redraw — use this to recover when Cmd+K leaves the UI partially blank. Use `Ctrl+U` or double-Esc to clear prompt input.
- `2.1.69` — Fixed Escape not interrupting a running turn when the input box has draft text. Use Up arrow to pull queued messages back for editing, or Ctrl+U to clear the input line.
- `2.1.0` — Fixed Esc key with queued prompts to only move them to input without canceling the running task

## 5. Reverse history search (Ctrl+R), stash (Ctrl+S), Ctrl+L, readline and newline keys

- `2.1.333` — Fixed ctrl+r history search missing text with decomposed accents, kana or Hangul, such as macOS file names
- `2.1.332` — Fixed stale and repeated rows in the fullscreen Ctrl+R history picker when prompts share a timestamp
- `2.1.330` — [VSCode] Fixed Ctrl+F and Ctrl+P not moving the caret in the message box on macOS
- `2.1.328` — Fixed Ctrl+R search in fullscreen mode and the `/theme` color editor picking the wrong row when keys arrive together, and keys being dropped there and in the search of `/config` and `/plugin`
- `2.1.326` — Fixed undo (Ctrl+_) losing the last words typed when pressed after deleting a line or word
- `2.1.326` — Fixed pressing Ctrl+R again in fullscreen prompt search not moving to the next older match
- `2.1.326` — Changed the computer use macOS permissions panel to ignore j and k; the arrow keys and Ctrl+P/Ctrl+N still move the selection
- `2.1.314` — Improved prompt history: Ctrl+R now matches text inside collapsed `[Pasted text]` pills
- `2.1.280` — Fixed a `!` shell-mode prompt stashed with Ctrl+S coming back as a plain prompt when restored, and `/` listing file paths right after stashing one
- `2.1.257` — Fixed a prompt stashed with Ctrl+S inside an opened background session being lost when the session went idle or was stopped and then reopened
- `2.1.247` — Fixed fast arrow-key + Enter sequences acting on the row above the one you navigated to in history search, `/config`, `/mcp`, `/skills`, background tasks, and `/model`
- `2.1.239` — `keybindingFlavor: "readline"` now also matches Bash for word keys: Alt+F and Ctrl/Option+→ stop at the end of the word, Alt+D deletes to it (Ctrl+Y pastes it back), and punctuation separates words
- `2.1.238` — Added a `keybindingFlavor` setting: set it to `"readline"` to make Ctrl+W in the prompt delete back to the previous whitespace, as in Bash; the default (`"classic"`) is unchanged
- `2.1.202` — Fixed a crash in the inline Ctrl+R history search when accepting or cancelling while the search was still scanning the history file
- `2.1.129` — Ctrl+R history picker now defaults to searching all prompts across all projects, matching pre-2.1.124 behavior. Press Ctrl+S to narrow to the current project or session
- `2.1.126` — Fixed `Ctrl+L` clearing the prompt input — it now only forces a screen redraw, matching readline behavior
- `2.1.117` — Fixed prompt-input undo (`Ctrl+_`) doing nothing immediately after typing, and skipping a state on each undo step
- `2.1.111` — `Ctrl+L` now forces a full screen redraw in addition to clearing the prompt input
- `2.1.83` — Added `Ctrl+X Ctrl+E` as an alias for opening the external editor (readline-native binding; `Ctrl+G` still works)
- `2.1.83` — Fixed `Ctrl+B` interfering with readline backward-char at an idle prompt — it now only fires when a foreground task can be backgrounded
- `2.1.83` — Changed "stop all background agents" keybinding from `Ctrl+F` to `Ctrl+X Ctrl+K` to stop shadowing readline forward-char
- `2.1.83` — `Ctrl+L` now clears the screen and forces a full redraw — use this to recover when Cmd+K leaves the UI partially blank. Use `Ctrl+U` or double-Esc to clear prompt input.
- `2.1.69` — Fixed stash (Ctrl+S) being cleared when submitting a message while Claude is working
- `2.1.47` — Added `chat:newline` keybinding action for configurable multi-line input (anthropics/claude-code#26075)
- `2.1.19` — Fixed pasted text content being lost when using prompt stash (Ctrl+S) and restore
- `2.0.49` — Added readline-style ctrl-y for pasting deleted text
- `2.0.41` — ctrl-r history search landing on a slash command no longer cancels the search
- `1.0.117` — Add Ctrl-R history search to recall previous commands like bash/zsh
- `0.2.61` — Navigate menus with vim-style keys (j/k) or bash/emacs shortcuts (Ctrl+n/p) for faster interaction

## 6. Vim mode and history

- `2.1.292` — Fixed vim mode leaving the cursor past the end of a line, j/k losing their column on shorter lines, and `f`/`t`/`F`/`T`/`;`/`,` jumping to, or deleting up to, a match on another line of the prompt
- `2.1.283` — Fixed vim mode cursor placement: recalling a prompt over 10,000 characters in normal mode no longer leaves the cursor past the end, and `V` then `p` now lands on the first non-blank
- `2.1.282` — Fixed vim mode leaving the cursor past the end of a prompt recalled from history or pulled back from the queue in normal mode, so `x` did nothing
- `2.1.221` — Fixed Vim mode: the yank register now survives dialogs, history search, and the transcript view instead of being silently emptied
- `2.1.221` — Fixed Vim mode: undoing back to an empty prompt now arms the "press ← again" confirm before returning to the agent view
- `2.1.191` — Improved vim mode prompt-history search (NORMAL `/`) to hint how to reach slash commands
- `2.1.152` — Vim mode: `/` in NORMAL mode now opens reverse history search (like Ctrl+R), matching bash/zsh vi-mode
- `2.1.20` — Added arrow key history navigation in vim normal mode when cursor cannot move further

## 7. Agent view, `←` and queued messages, subagent/teammate prompt boxes

- `2.1.300` — Fixed the agents view taking a typed word such as "up", "down" or "escape" for that key when input arrived in a burst, which could move the peek mid-reply or clear a draft
- `2.1.299` — Fixed `←` not saying why it stayed put over a queued message while Remote Control is on
- `2.1.293` — Fixed a message sent while Claude was working being lost when `←` moved the session to the background; if a queued message can't move, `←` now stays put and says so
- `2.1.288` — Added Ctrl+F to find a session by name and Alt+↑/↓ to jump between groups in the agents view; both, and rename, can be rebound in keybindings.json
- `2.1.218` — Fixed the left arrow key discarding the conversation with no undo: presses right after editing now ask to confirm, and Esc in the agent view returns to the conversation it backgrounded

## 8. Other surfaces (VS Code, cloud, Remote Control, desktop): queued messages, arrows, history

- `2.1.334` — [VSCode] Added Remove, Edit and Send now for queued messages in the new look
- `2.1.334` — [VSCode] Fixed messages looking sent while they waited behind a plugin's question in the new look; they now show as queued and can be edited or removed
- `2.1.334` — [Remote Control] Fixed Send now on a waiting message ending background subagents in sessions started with `claude remote-control` (v2.1.321 or later); they now keep running
- `2.1.332` — [VSCode] Fixed queued messages and attached files showing in reverse order after a conversation was reopened
- `2.1.332` — [VSCode] Fixed a held Up key replacing an unsent message with an earlier prompt, and Down not bringing the message back after the recalled prompt got a new line or was cleared
- `2.1.331` — [VSCode] Fixed a message queued behind a queued /clear being lost
- `2.1.331` — [VSCode] Fixed the arrow keys replacing typed text with an old prompt while selecting, and dropping edits to a recalled prompt
- `2.1.330` — [VSCode] Fixed Ctrl+F and Ctrl+P not moving the caret in the message box on macOS
- `2.1.328` — Fixed Send now in the desktop app and SDK hosts telling Claude that a stopped web search found no results
- `2.1.323` — [VSCode] Fixed a queued message missing from a conversation or fork when it directly followed a compaction summary
- `2.1.321` — Fixed a Remote Control message sent with "Queue for later" reaching Claude in the middle of the running turn
- `2.1.319` — [Cloud sessions] Fixed Send now on a waiting message in cloud sessions ending running background agents; they now keep running
- `2.1.300` — [VSCode] Fixed ↑ then Enter on a recalled slash command running it without its arguments; the command and file menus no longer open over a recalled prompt until you edit it
- `2.1.292` — Fixed Send now in the desktop app ending the subagent a turn was waiting on when another message was already queued
- `2.1.290` — [VSCode] Added a screen reader announcement, "Message queued.", when you send a message while Claude is working
- `2.1.269` — [Claude Code on the web] Added taking back a queued message in a cloud session before Claude reads it: remove it from the queue, or press Esc or Up, and the text returns to the message box
