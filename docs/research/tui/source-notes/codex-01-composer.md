# 01 — Input composer (OpenAI Codex CLI TUI, tag rust-v0.172.0, commit 3d86e43)

Status: PARTIAL. The study was handed off before completion; see `## NOT COVERED` at the end.

Evidence convention: paths are repo-root-relative. Line numbers come from `grep -n` hits or from
contiguous `sed -n` dumps anchored on `grep -n` hits. Ranges inside long functions were counted
from those dumps and can be off by one or two lines; the cited function is always correct.
All key bindings below are built-in defaults; every one is rebindable under `tui.keymap.<context>.<action>`
(resolution order: context, then `tui.keymap.global`, then defaults — `codex-rs/tui/src/keymap.rs:74-85`).

## 1. Submission, newline, multiline

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Submit | Submits the draft immediately. | `Enter` (`composer.submit`) | `codex-rs/tui/src/keymap.rs:1957-1959`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:3720-3722` |
| Insert newline | Inserts `\n` at the cursor. Plain `Enter` is also listed in `insert_newline`, but the composer submit binding is checked first. | `Ctrl+J`, `Ctrl+M`, `Shift+Enter`, `Alt+Enter` (`editor.insert_newline`) | `codex-rs/tui/src/keymap.rs:1970-1976`; `codex-rs/tui/src/bottom_pane/textarea.rs:674-680` |
| Newline hint key selection | Footer shows `Shift+Enter` only when the terminal supports enhanced keys; otherwise the first non-Enter binding. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:4579-4595` |
| Queue key | `Tab` queues the draft while a task runs; with no task running it submits like Enter. Does not submit while typing a `!` shell command when idle. | `Tab` (`composer.queue`) | `codex-rs/tui/src/keymap.rs:1959`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:3714-3718`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:160-167` |
| Held-key guard | Repeat events of the submit/queue keys are consumed, so a held key cannot dispatch a draft. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:3709-3713` |
| Trim on submit | Whitespace is trimmed and text-element ranges rebased (`trim_submission`, default true). | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:3206-3210`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:627-637` |
| Empty submit ignored | Empty text with no attachments returns no submission. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:3178-3303` |
| Max message length | Messages over `MAX_USER_INPUT_TEXT_CHARS` (1 << 20 chars) are rejected, the draft is restored, and an error cell is added ("Message exceeds the maximum length of …"). No live counter was found. | automatic | `codex-rs/protocol/src/user_input.rs:11`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:500-503`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:3236-3263` |
| Unknown slash command | `/name` that is not a command is not sent; draft is restored and an info cell says `Unrecognized command '/name'…`. A leading space or a name containing `/` (a path) bypasses the check. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:3212-3234`; `codex-rs/tui/src/bottom_pane/chat_composer/slash_input.rs:74-93` |
| Vim mode reset on submit | After a successful submit/queue/command dispatch the Vim mode returns to Insert and the undo history is cleared. | automatic (`reset_vim_on_submission`, default true) | `codex-rs/tui/src/bottom_pane/chat_composer.rs:3322-3341` |
| Input-disabled mode | Composer ignores all keys and shows a dim placeholder (default "Input disabled."). | internal `set_input_enabled(false, …)` | `codex-rs/tui/src/bottom_pane/chat_composer.rs:2072-2074`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:5022-5036` |

## 2. Layout, height, placeholder, prompt glyph

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Placeholder text | Empty composer shows dim "Ask Codex to do anything"; side conversations show "Ask a follow-up question". | automatic | `codex-rs/tui/src/chatwidget.rs:2146-2147`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:5022-5036` |
| Prompt glyph | `›` bold normally, dim when input is disabled, red bold `!` in shell mode; colour varies with reasoning-effort tier / "Luna Reserve". | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:4955-4983` |
| Auto-grow | Input height = wrapped row count of the draft + remote-image rows + 2 padding rows (+ voice strip). | automatic | `codex-rs/tui/src/bottom_pane/textarea.rs:559-561`; `codex-rs/tui/src/bottom_pane/chat_composer/composer_layout.rs:244-270` |
| Max height (fullscreen) | In the fullscreen ("owned transcript") layout the composer is capped at 2/3 of the pane height, minimum 8 rows. Inline mode passes no cap (`max_height: None`). | automatic | `codex-rs/tui/src/app/side_pane.rs:449-453`; `codex-rs/tui/src/app/owned_transcript.rs:755-765`; `codex-rs/tui/src/bottom_pane/chat_composer/footer_state.rs:77-78` |
| Internal scroll | When the draft exceeds the visible area the textarea scrolls to keep the cursor visible; a wheel-scrolled view is kept until the cursor moves. | automatic | `codex-rs/tui/src/bottom_pane/textarea.rs:2190-2213` |
| Scroll indicators | Dim `↑` / `↓` in the right margin when rows are hidden above/below (only when a max height applies). | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:5037-5056` |
| Popups above composer | All completion menus render above the composer and keep its footer; fullscreen overlays them on transcript rows. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:67-74` |
| Popup row limit | Every popup shows at most 8 rows. | automatic | `codex-rs/tui/src/bottom_pane/popup_consts.rs:14` |
| Vim cursor shape | Steady bar cursor in Vim Insert, terminal default otherwise. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:4701-4707` |

## 3. Text editing keys (non-modal, emacs-style)

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Char movement | Left/right by grapheme (atomic elements are skipped as one unit). | `←`/`Ctrl+B`, `→`/`Ctrl+F` | `codex-rs/tui/src/keymap.rs:1977-1978`; `codex-rs/tui/src/bottom_pane/textarea.rs:674-796` |
| Line movement | Up/down by visual (wrapped) row. | `↑`/`Ctrl+P`, `↓`/`Ctrl+N` | `codex-rs/tui/src/keymap.rs:1979-1980` |
| Word movement | Previous / next word. | `Alt+B`, `Alt+←`, `Ctrl+←`; `Alt+F`, `Alt+→`, `Ctrl+→` | `codex-rs/tui/src/keymap.rs:1981-1990` |
| Word separators | Word motions treat these as boundaries: `` `~!@#$%^&*()-=+[{]}\|;:'",.<>/? ``. | automatic | `codex-rs/tui/src/bottom_pane/textarea.rs:79` |
| Line start / end | `Ctrl+A` at start of line moves to the previous line start; `Ctrl+E` at end of line moves to the next line end. Home/End do not wrap. | `Home`, `Ctrl+A`, `Super+←`; `End`, `Ctrl+E`, `Super+→` | `codex-rs/tui/src/keymap.rs:1991-2000`; `codex-rs/tui/src/bottom_pane/textarea.rs:1644-1662` |
| Delete char | Backward / forward delete. Thai combining marks are deleted one at a time. | `Backspace`, `Shift+Backspace`, `Ctrl+H`; `Delete`, `Shift+Delete`, `Ctrl+D` | `codex-rs/tui/src/keymap.rs:2001-2010`; `codex-rs/tui/src/bottom_pane/textarea.rs:1223-1250` |
| Delete word | Backward / forward word delete; deleted text goes to the kill buffer. | `Alt+Backspace`, `Ctrl+Backspace`, `Ctrl+Shift+Backspace`, `Ctrl+W`, `Ctrl+Alt+H`; `Alt+Delete`, `Ctrl+Delete`, `Ctrl+Shift+Delete`, `Alt+D` | `codex-rs/tui/src/keymap.rs:2011-2032`; `codex-rs/tui/src/bottom_pane/textarea.rs:1280-1295` |
| Kill to line start | Kills to beginning of line; at BOL it removes the preceding newline. | `Ctrl+U`, `Super+Backspace` | `codex-rs/tui/src/keymap.rs:2033-2036`; `codex-rs/tui/src/bottom_pane/textarea.rs:1327-1338` |
| Kill to line end | Kills to end of line; at EOL it removes the newline. | `Ctrl+K` | `codex-rs/tui/src/keymap.rs:2038`; `codex-rs/tui/src/bottom_pane/textarea.rs:1303-1318` |
| Kill whole line | Action exists, unbound by default. | `editor.kill_whole_line` (no default) | `codex-rs/tui/src/keymap.rs:2037` |
| Yank | Pastes the last killed text. The kill buffer survives submit, draft clears and composer replacement (`/new`, `/cd`, thread switch). | `Ctrl+Y` | `codex-rs/tui/src/keymap.rs:2039`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:178-184` |
| Undo / redo (non-Vim) | Restores whole-draft snapshots (text, attachments, mention targets, pending pastes). Contiguous typing and consecutive Backspaces group into single steps. Disabled while Vim mode is on. | Undo: `Alt+Z` (`Ctrl+Z` on Windows), `Cmd+Z` on macOS, `F7`; Redo: same with `Shift` | `codex-rs/tui/src/keymap.rs:1885-1901`; `codex-rs/tui/src/bottom_pane/chat_composer/edit_history.rs:123-171`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:42-50` |
| AltGr passthrough | `Ctrl+Alt+<char>` (Windows AltGr) inserts the literal character unless a shortcut matched first. | automatic | `codex-rs/tui/src/bottom_pane/textarea.rs:687-698` |
| Atomic text elements | Placeholders (`[Image #N]`, `[Pasted Content …]`, mentions, completed slash commands) are atomic: cursor and deletes treat them as one unit. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:6-7`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:76-85` |
| Mouse editing | Left-drag selects draft text; double/triple click selects word/line; wheel scrolls the draft. | mouse | `codex-rs/tui/src/bottom_pane/chat_composer/mouse.rs:1-6` |
| Web links in draft | URLs in the draft are emitted as terminal hyperlinks across wrapped rows. | automatic | `codex-rs/tui/src/bottom_pane/textarea/hyperlinks.rs:1` |

## 4. Vim mode

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Toggle | Turns modal editing on/off for the composer. No default key. | `/vim`; `tui.keymap.global.toggle_vim_mode` (unbound) | `codex-rs/tui/src/slash_command.rs:152`; `codex-rs/tui/src/chatwidget/slash_dispatch.rs:422`; `codex-rs/tui/src/app/input.rs:821-824`; `codex-rs/tui/src/keymap.rs:1931` |
| Start in Vim | Config flag to start the composer with Vim enabled. | `tui.vim_mode_default = true` (default false) | `codex-rs/config/src/types.rs:966-970`; `codex-rs/tui/src/chatwidget/constructor.rs:337-340` |
| Modes | Normal, Insert, Replace. Enabling sets Normal; fresh drafts start in Insert. | `i`/`Insert`, `a`, `A`, `I`, `o`, `O`, `R`; `Esc` back to Normal | `codex-rs/tui/src/bottom_pane/textarea/vim.rs:7-15`; `codex-rs/tui/src/keymap.rs:2042-2060`; `codex-rs/tui/src/bottom_pane/textarea.rs:323-333`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:63` |
| Mode indicator | Footer shows "Vim: Normal" (magenta), "Vim: Insert" (green), "Vim: Replace" (cyan). | automatic | `codex-rs/tui/src/bottom_pane/textarea.rs:460-469` |
| Normal motions | `h j k l` / arrows, `w`, `b`, `e`, `0`, `$`, `f`/`F`/`t`/`T` + char, `G`, `g g` (chord). | Normal mode | `codex-rs/tui/src/keymap.rs:2061-2081`; `codex-rs/tui/src/bottom_pane/textarea/vim_commands.rs:485-524`; `codex-rs/tui/src/keymap/chords.rs:445-476` |
| Normal edits | `x`, `r<char>`, `s`, `D`, `C`, `Y`, `p`, `.` (repeat last change), `u` undo, `Ctrl+R` redo. | Normal mode | `codex-rs/tui/src/keymap.rs:2082-2101`; `codex-rs/tui/src/bottom_pane/textarea.rs:843-975` |
| Operators | `d`, `y`, `c` + motion; `dd`, `yy`, `cc` linewise; `Esc` cancels. Motions: `h l k j w b e 0 $ f F t T G gg`. | Normal mode | `codex-rs/tui/src/keymap.rs:2104-2131`; `codex-rs/tui/src/bottom_pane/textarea.rs:977-1019`; `codex-rs/tui/src/bottom_pane/textarea/vim_commands.rs:526-578` |
| Text objects | `i`/`a` + `w`, `W`, `(`/`)`/`b`, `[`/`]`, `{`/`}`/`B`, `"`, `'`, `` ` ``. | after `d`/`y`/`c` | `codex-rs/tui/src/bottom_pane/textarea/vim.rs:67-77`; `codex-rs/tui/src/bottom_pane/textarea.rs:1021-1053` |
| Draft search | `/` forward, `?` backward, `n`/`N` next/previous; query is edited in the footer row; searches wrap and skip atomic elements. | Normal mode | `codex-rs/tui/src/keymap/vim_search.rs:15-26`; `codex-rs/tui/src/bottom_pane/textarea/vim_search.rs:1-2` |
| `/` on empty draft | In Normal mode on an empty draft, `/` enters Insert and opens slash-command completion instead of searching. | `/` | `codex-rs/tui/src/bottom_pane/chat_composer.rs:2088-2098` |
| `!` on empty draft | In Normal mode on an empty draft, `!` enters shell mode and Insert. | `!` | `codex-rs/tui/src/bottom_pane/chat_composer.rs:3680-3697` |
| Esc precedence | In Insert/Replace or with a pending operator, `Esc` is a Vim transition and does not interrupt the turn or prime backtrack. | `Esc` | `codex-rs/tui/src/bottom_pane/textarea.rs:433-440`; `codex-rs/tui/src/bottom_pane/mod.rs:1871-1886` |
| Ctrl+R split | Normal-mode `Ctrl+R` is redo; Insert-mode `Ctrl+R` stays prompt-history search. | `Ctrl+R` | `codex-rs/tui/src/bottom_pane/chat_composer.rs:121-122` |
| Paste-burst off in Normal | Paste-burst detection is disabled in Normal mode so fast `dd`/`yw` stay commands. | automatic | `codex-rs/tui/src/bottom_pane/textarea.rs:420-422` |
| No numeric counts | `grep -n count` over `bottom_pane/textarea/vim*.rs` returned no hits; no count prefix (`3w`) handling was found. | n/a | `codex-rs/tui/src/bottom_pane/textarea/vim.rs:24-37` (pending states have no count) |
| Chord timing | Multi-key chords (e.g. `g g`) expire after 1 s; hint reveal delay 350 ms. | automatic | `codex-rs/tui/src/keymap/chords.rs:31-32` |

## 5. Prompt history

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Up/Down recall | Shell-style recall over one merged list: persistent cross-session entries plus in-session entries. | `↑`/`Ctrl+P`, `↓`/`Ctrl+N` (`k`/`j` in Vim Normal) | `codex-rs/tui/src/bottom_pane/chat_composer.rs:3735-3769`; `codex-rs/tui/src/bottom_pane/chat_composer_history.rs:1-17` |
| Navigation gate | History is used only when the draft is empty, or the draft equals the last recalled entry and the cursor is at offset 0 or end; otherwise Up/Down move the cursor. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer_history.rs:394-415` |
| Down past newest | Moving past the newest entry clears the composer and leaves browsing. | `↓` | `codex-rs/tui/src/bottom_pane/chat_composer_history.rs:445-477` |
| Persistence file | `~/.codex/history.jsonl`, one JSON object per line (`session_id`, `ts`, `text`), appended under an advisory lock (10 retries, 100 ms apart). | automatic; `history.persistence = "save-all" \| "none"`, `history.max_bytes` | `codex-rs/message-history/src/lib.rs:1-15`; `codex-rs/message-history/src/lib.rs:52-59`; `codex-rs/config/src/types.rs:223-244` |
| Persistent vs local fidelity | Persistent entries are text-only (attachments cannot be restored; task links and mention bindings are decoded). In-session entries keep text elements, images, mention bindings and large-paste payloads. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:103-111`; `codex-rs/tui/src/bottom_pane/chat_composer_history.rs:38-54` |
| Adjacent dedupe | An entry identical to the previous local entry is not recorded; empty entries are ignored. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer_history.rs:330-351` |
| Slash commands in history | Slash commands are staged and recorded after dispatch, so they can be recalled. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:125-132` |
| Reverse search open | Opens "reverse-i-search: " in the footer with an empty query; nothing is previewed until a query is typed. | `Ctrl+R` (`composer.history_search_previous`) | `codex-rs/tui/src/keymap.rs:1964`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:2133-2135`; `codex-rs/tui/src/bottom_pane/chat_composer/history_search.rs:1-23` |
| Reverse search keys | Typing/pasting edits the query (restarts from newest); `Ctrl+R`/`↑` older, `Ctrl+S`/`↓` newer; `Backspace`/`Ctrl+H` delete; `Ctrl+U` clear; `Enter` accepts only on a match; `Esc`/`Ctrl+C` restore the original draft. | in search | `codex-rs/tui/src/bottom_pane/chat_composer/history_search.rs:167-258`; `codex-rs/tui/src/keymap.rs:1965` |
| Search matching | Case-insensitive substring; results are de-duplicated by exact text within one search. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer_history.rs:785-796` |
| Search footer states | Footer shows "searching", "accept · cancel" hints, or red "no match"; newlines/tabs in the query render as `↵`/`⇥`; match text is highlighted in the preview. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer/history_search.rs:400-414`; `codex-rs/tui/src/bottom_pane/chat_composer/history_search.rs:85` |

## 6. Paste handling

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Bracketed paste | Bracketed paste is enabled at terminal setup; explicit paste events flush buffered typing first, then go through the shared paste path. | terminal paste | `codex-rs/tui/src/tui.rs:261`; `codex-rs/tui/src/bottom_pane/chat_composer/paste_input.rs:93-100` |
| Newline normalization | `\r\n` and `\r` become `\n`; text is sanitized. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer/paste_input.rs:224-225` |
| Large-paste placeholder | Pastes over 1000 chars insert an atomic `[Pasted Content N chars]` element; the text is kept in `pending_pastes`. Same-size pastes get ` #2`, ` #3` suffixes. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:498`; `codex-rs/tui/src/bottom_pane/chat_composer/paste_input.rs:255-263`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:2045-2067` |
| Placeholder expansion | Placeholders are replaced by their payload at submit/queue time; deleting a placeholder drops its payload. External-editor round trip clears pending pastes (the editor is seeded with expanded text). | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:2716-2782`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:169-176` |
| Paste-burst detection | For terminals without bracketed paste (notably Windows): rapid plain chars are buffered and flushed as one paste; Enter inside a burst is a newline, not submit; the first fast ASCII char is briefly held to avoid flicker; non-ASCII/IME chars are never held. | automatic | `codex-rs/tui/src/bottom_pane/paste_burst.rs:1-17`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:285-297`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:3808-4018` |
| Paste-burst opt-out | Disables burst detection entirely. | `tui.disable_paste_burst = true` (overrides legacy top-level `disable_paste_burst`) | `codex-rs/config/src/types.rs:960-965` |
| Tab inside burst | An unmodified Tab during a detected burst is appended as a literal tab instead of triggering completion/queue. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer/paste_input.rs:286-323`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:2137-2139` |
| Blockquote continuation | Multiline paste on a line starting with `> ` continues the `> ` prefix on each pasted line, then adds two newlines. | automatic (`blockquote_paste_enabled`, default true) | `codex-rs/tui/src/bottom_pane/chat_composer/paste_input.rs:242-254`; `codex-rs/tui/src/bottom_pane/chat_composer/paste_input.rs:273-276` |
| Paste into search | During Ctrl+R search or Vim `/` search the paste goes into the query, not the draft. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer/paste_input.rs:226-235` |
| Pasted leading `!` | A paste at offset 0 starting with `!` enters shell mode; a `!` revealed only by placeholder expansion stays literal model input. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer/paste_input.rs:37-46`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:174` |
| Right-click paste (fullscreen) | Right-click pastes clipboard text into an editable composer with no selection/search; cancelled by intervening input or focus loss. Not used over SSH or in recognized VS Code terminals. | `tui.right_click_paste = auto \| on` (auto = Windows/WSL/Linux) | `codex-rs/config/src/types.rs:1014-1018`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:13-16` |

## 7. Images and attachments

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Clipboard image paste | Reads a clipboard image (a copied image file takes precedence over bitmap data), encodes it to PNG in a kept temp file `codex-clipboard-*.png`, and attaches it. | `Ctrl+V` or `Alt+V` (any `v` with Ctrl/Alt); `Shift+Insert` on Windows | `codex-rs/tui/src/chatwidget/clipboard.rs:23-57`; `codex-rs/tui/src/clipboard_paste.rs:79-116`; `codex-rs/tui/src/clipboard_paste.rs:127-157` |
| Text fallback (Windows) | On Windows, if `Ctrl+V`/`Shift+Insert` finds no image, clipboard text is pasted instead. | automatic | `codex-rs/tui/src/chatwidget/clipboard.rs:47-56`; `codex-rs/tui/src/app/clipboard.rs:23-56` |
| Repeat suppression | Repeated image-paste presses within 250 ms are swallowed. | automatic | `codex-rs/tui/src/chatwidget/clipboard.rs:8`; `codex-rs/tui/src/chatwidget/clipboard.rs:41-46` |
| WSL fallback | Under WSL, if the native clipboard fails, PowerShell saves the Windows clipboard image and the path is mapped to WSL. | automatic | `codex-rs/tui/src/clipboard_paste.rs:159-236` |
| Android | Clipboard image paste returns "unsupported on Android". | n/a | `codex-rs/tui/src/clipboard_paste.rs:118-124` |
| Pasted path becomes image | A paste (more than 1 char) that normalizes to a single existing regular file with readable image dimensions is attached as an image plus a trailing space. Accepts `file://` URLs, quoted and shell-escaped paths, Windows/UNC paths (mapped under WSL). Devices/FIFOs stay literal. This is the path drag-and-drop would take when the terminal pastes a path; no dedicated drag-drop handler was found. | paste a path | `codex-rs/tui/src/bottom_pane/chat_composer/paste_input.rs:264-269`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:1342-1366`; `codex-rs/tui/src/clipboard_paste.rs:258-294` |
| Image placeholder | Each local image inserts an atomic `[Image #N]` element; deleting it removes the attachment and renumbers the rest. | automatic | `codex-rs/protocol/src/models.rs:1946-1948`; `codex-rs/tui/src/bottom_pane/chat_composer/attachment_state.rs:80-86`; `codex-rs/tui/src/bottom_pane/chat_composer/attachment_state.rs:180-209` |
| `@` image selection | Selecting a `.png/.jpg/.jpeg/.gif/.webp` path in the file popup attaches it as an image instead of inserting the path (falls back to the path if dimensions cannot be read). | `@` popup + `Tab`/`Enter` | `codex-rs/tui/src/bottom_pane/chat_composer.rs:2562-2569`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:2652-2677` |
| Remote image rows | Image URLs rehydrated from history/backtrack render as non-editable `[Image #N]` rows above the text; `↑` at cursor 0 selects them, `↑`/`↓` move, `Delete`/`Backspace` remove. | `↑`, `↓`, `Delete`, `Backspace` | `codex-rs/tui/src/bottom_pane/chat_composer.rs:266-283`; `codex-rs/tui/src/bottom_pane/chat_composer/attachment_state.rs:130-178` |
| Thumbnail strip | On supported terminals local image attachments get a thumbnail strip with a hidden-count. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:262-264` |
| Model without image input | Attaching (composer context) or submitting images to a model without image support shows "Model … does not support image inputs…" and restores the draft. | automatic | `codex-rs/tui/src/chatwidget/interaction.rs:395-411`; `codex-rs/tui/src/chatwidget/input_submission.rs:237-255`; `codex-rs/tui/src/chatwidget/settings.rs:420-425` |
| Remote workspace images | When the app server uses a remote workspace, local images are snapshotted off the event loop before the turn is sent; the draft is retained and restored on cancel. | automatic | `codex-rs/tui/src/app/startup.rs:969`; `codex-rs/tui/src/chatwidget/input_submission.rs:291`; `codex-rs/tui/src/chatwidget/image_submission.rs:1-3` |
| Clipboard busy / errors | "Clipboard busy; try again" info, or "Failed to paste image: …" error cell. | automatic | `codex-rs/tui/src/app/clipboard.rs:23-56` |

## 8. `@` / `$` mentions

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Unified `@` popup (mentions v2) | `@` lists plugins, skills, tasks, files and directories in one popup ("Mentions — Files, directories, plugins, skills and tasks"). Skills owned by a listed plugin are hidden. | type `@`; feature `mentions_v2` (Stable, default on) | `codex-rs/features/src/lib.rs:2179-2184`; `codex-rs/tui/src/bottom_pane/mentions_v2/mod.rs:1-4`; `codex-rs/tui/src/bottom_pane/mentions_v2/render.rs:78-79`; `codex-rs/tui/src/bottom_pane/mentions_v2/search_catalog.rs:16-39` |
| Filter tabs | `←`/`→` cycle "All Results" / "Filesystem Only" / "Plugins"; works at a bare `@` too. | `←`, `→` | `codex-rs/tui/src/bottom_pane/mentions_v2/search_mode.rs:37-43`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:2478-2501` |
| Popup keys | `↑`/`Ctrl+P`, `↓`/`Ctrl+N` select; `Tab` or `Enter` insert; `Esc` closes and remembers the dismissed token; `Enter` with nothing selected falls through to submit. | in popup | `codex-rs/tui/src/bottom_pane/chat_composer.rs:2436-2560`; `codex-rs/tui/src/bottom_pane/mentions_v2/footer.rs:13-30` |
| File search engine | `codex-file-search`: `nucleo` fuzzy matcher over an `ignore` walker; hidden files included, symlinks followed, `.gitignore` honoured only inside a git repo; default limit 20 results, 2 threads; match indices computed for highlighting. One session per search root, query updated per keystroke. | automatic | `codex-rs/file-search/src/lib.rs:7-15`; `codex-rs/file-search/src/lib.rs:133-145`; `codex-rs/file-search/src/lib.rs:461-473`; `codex-rs/tui/src/file_search.rs:53-92` |
| Directories | Directory matches are returned and tagged "Dir"; files are tagged "File". | automatic | `codex-rs/file-search/src/lib.rs:65-70`; `codex-rs/tui/src/bottom_pane/mentions_v2/candidate.rs:45-53` |
| What a file selection inserts | The plain path replaces the `@token` (no `@` kept); paths containing whitespace are wrapped in double quotes; cursor lands after one trailing space. | `Tab`/`Enter` | `codex-rs/tui/src/bottom_pane/chat_composer.rs:2935-2954` |
| Tool/skill ranking | Plugins, then skills, then tasks, then filesystem; tools are matched with `fuzzy_match` on display name and search terms; filesystem rows keep file-search score order. | automatic | `codex-rs/tui/src/bottom_pane/mentions_v2/filter.rs:13-94` |
| Empty states | "Type to search mentions", "loading...", "no matches". | automatic | `codex-rs/tui/src/bottom_pane/mentions_v2/render.rs:105`; `codex-rs/tui/src/bottom_pane/mentions_v2/popup.rs:165-169` |
| Legacy `@` (mentions_v2 off) | File-only popup, max 8 rows; same Up/Down/Tab/Enter/Esc keys. | `features.mentions_v2 = false` | `codex-rs/tui/src/bottom_pane/chat_composer.rs:2268-2351`; `codex-rs/tui/src/bottom_pane/file_search_popup.rs:78` |
| `$` skill / app mentions | `$` lists skills (`[Skill]`, inserts `$name` bound to the skill path) and enabled, accessible apps/connectors (`[App]`, inserts `$slug` bound to `app://id`). With mentions_v2 off, plugins (`[Plugin]`, `plugin://…`) are also listed under `$`. Inserted as atomic elements. | type `$`; `Tab`/`Enter` insert, `Esc` dismiss | `codex-rs/tui/src/bottom_pane/chat_composer.rs:4392-4495`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:2354-2434`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:36-40` |
| `$` usage ordering | Confirmed `$` picks are recorded and bias future ordering within a match tier. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:2426-2428`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:39` |
| Task (thread) mentions | When the app server reports task tools, `@` also searches other threads (100 ms debounce, 50 results, 10 s timeout). Selection inserts an atomic `@title` bound to `thread://<id>`; persisted in history as `[@title](thread://id)`; at most 16 referenced tasks per message. | type `@` (when enabled by server) | `codex-rs/tui/src/task_mentions.rs:32-39`; `codex-rs/tui/src/task_mentions.rs:272-311`; `codex-rs/tui/src/app/session_lifecycle.rs:1037`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:2956-3013` |
| Dismissal memory | After `Esc`, the popup stays closed while the same token (query, text, ordinal) is unchanged; editing it reopens. | `Esc` | `codex-rs/tui/src/bottom_pane/chat_composer.rs:87-93` |
| History browsing suppresses popups | While Up/Down history recall is active no completion popup opens. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:4089-4201` |

## 9. Slash-command popup

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Open / filter | Typing `/` at the start of the first line opens the popup; filtering is exact-then-prefix (case-insensitive), not fuzzy; enum order is presentation order. Aliases `/quit`, `/btw` are hidden from the unfiltered list. | type `/` | `codex-rs/tui/src/bottom_pane/command_popup.rs:156-213`; `codex-rs/tui/src/bottom_pane/command_popup.rs:19-22`; `codex-rs/tui/src/slash_command.rs:12-14` |
| Fuzzy keep-open | The popup stays in "editing a command name" state if any command fuzzy-matches the typed name. | automatic | `codex-rs/tui/src/bottom_pane/slash_commands.rs:171` |
| Navigate | `↑`/`Ctrl+P`, `↓`/`Ctrl+N`. | in popup | `codex-rs/tui/src/bottom_pane/chat_composer/slash_input.rs:265-288` |
| Tab | Completes the selected command name into the draft (cursor at end); some commands dispatch immediately on Tab; with no match and a task running, Tab queues the draft. | `Tab` | `codex-rs/tui/src/bottom_pane/chat_composer/slash_input.rs:289-342` |
| Enter | Dispatches the selected command immediately and clears the draft (commands needing dispatch validation — `/fork`, `/review` — keep the draft). | `Enter` | `codex-rs/tui/src/bottom_pane/chat_composer/slash_input.rs:343-431`; `codex-rs/tui/src/slash_command.rs:229-231` |
| `/` accepts | Typing `/` while the popup is open accepts the highlighted command as text completion. | `/` | `codex-rs/tui/src/bottom_pane/chat_composer/slash_input.rs:343-431` |
| Esc | Closes the popup without changing the draft; stays closed until the `/name` token is edited. | `Esc` | `codex-rs/tui/src/bottom_pane/chat_composer/slash_input.rs:252-259`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:95-97` |
| Bare command without popup | A first line that is exactly a known `/name` dispatches on Enter even when the popup is hidden (e.g. after Tab completion). | `Enter` | `codex-rs/tui/src/bottom_pane/chat_composer/slash_input.rs:95-111`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:3343-3477` |
| Inline args | Commands in `supports_inline_args` (e.g. `/review`, `/model`, `/plan`, `/goal`, `/rename`, `/cd`, `/resume` …) accept `/name args`; pasted content and text elements are preserved in the args. | `/name args` + `Enter` | `codex-rs/tui/src/slash_command.rs:175-205`; `codex-rs/tui/src/bottom_pane/chat_composer/slash_input.rs:113-129`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:188-189` |
| Argument completion menu | Finite first arguments get their own prefix-filtered menu (e.g. `/raw on\|off`, `/usage daily\|weekly\|cumulative`, `/goal clear\|edit\|pause\|resume`, `/voice settings\|mute\|stop`); `Tab` inserts, `Enter` submits the literal draft. | `Tab` | `codex-rs/tui/src/bottom_pane/chat_composer/slash_argument.rs:31-43`; `codex-rs/tui/src/bottom_pane/chat_composer/slash_argument.rs:58-66`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:126-127` |
| Commands disabled during a task | Commands with `available_during_task() == false` (e.g. `/new`, `/compact`, `/init`, `/vim`, `/plan`, `/cd`, `/clear`, `/config`, `/theme`, `/logout`) are rejected with "'/x' is disabled while a task is in progress." | automatic | `codex-rs/tui/src/slash_command.rs:256-322`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:3578-3593` |
| Feature-gated commands | `/plan`, `/apps`, `/plugins`, `/usage`, `/goal`, `/worktree`, `/voice`, `/daybreak`, `/setup-default-sandbox` appear only when their flag is on; service-tier commands are inserted after `/model`. | automatic | `codex-rs/tui/src/bottom_pane/slash_commands.rs:72-111` |
| Atomic command token | A completed `/name ` at the start of the draft becomes an atomic element. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer/slash_input.rs:135-161` |
| User-defined prompts in the popup | Not present: the popup's item type has only `Builtin` and `ServiceTier` variants. | n/a | `codex-rs/tui/src/bottom_pane/command_popup.rs:28-33`; `codex-rs/tui/src/bottom_pane/slash_commands.rs:20-24` |
| Presets ("quick dials") | Ten numbered saved inputs (prompts or slash commands, not `!` commands; max 8,000 bytes). Leader menu: digit recalls or creates a slot, `n` new, `s` save, `e` edit, `d` delete, `Esc` cancel. | `Ctrl+X` then `p` (leader default `Ctrl+X`; `chat.open_presets`), `/presets`; config `[tui.presets.<0-9>]` `input`, `label` | `codex-rs/tui/src/chatwidget/quick_dials.rs:1-3`; `codex-rs/tui/src/chatwidget/quick_dials.rs:520-601`; `codex-rs/tui/src/keymap/leader.rs:16`; `codex-rs/tui/src/keymap/chords/leader_defaults.rs:36`; `codex-rs/config/src/types.rs:870-887`; `codex-rs/config/src/types.rs:1091-1093` |

## 10. Queueing and steering while a turn runs

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Enter = steer | While a turn runs, `Enter` submits immediately; the message is shown as a pending steer, delivered after the next tool call. | `Enter` | `codex-rs/tui/src/chatwidget/input_flow.rs:51-92`; `codex-rs/tui/src/bottom_pane/pending_input_preview.rs:99-103` |
| Tab = queue | While a turn runs, `Tab` queues the draft as a follow-up sent when the turn ends. Footer hint: "tab to queue message". | `Tab` | `codex-rs/tui/src/chatwidget/input_flow.rs:93-103`; `codex-rs/tui/src/bottom_pane/footer.rs:327` |
| Queue display | A list above the composer with three sections: "Messages to be submitted after next tool call", "Messages to be submitted at end of turn" (rejected steers), "Queued follow-up inputs"; each item shows at most 3 lines then `…`. | automatic | `codex-rs/tui/src/bottom_pane/pending_input_preview.rs:14-22`; `codex-rs/tui/src/bottom_pane/pending_input_preview.rs:38`; `codex-rs/tui/src/bottom_pane/pending_input_preview.rs:99-175` |
| Edit last queued message | Pops the most recent queued message (or rejected steer) back into the composer; hint "… edit last queued message". | `Shift+←` or `Alt+↑` (`chat.edit_queued_message`) | `codex-rs/tui/src/keymap.rs:1953`; `codex-rs/tui/src/chatwidget/interaction.rs:304-317`; `codex-rs/tui/src/chatwidget/input_restore.rs:328-361` |
| Send steers now | With pending steers, the interrupt key interrupts the turn and submits the steers immediately ("Model interrupted to submit steer instructions."). | `Esc` (`chat.interrupt_turn`) | `codex-rs/tui/src/chatwidget/interaction.rs:333-346`; `codex-rs/tui/src/chatwidget/input_restore.rs:444-548` |
| Steer during `/review` | Not supported; `Esc` with pending steers shows a warning instead. | n/a | `codex-rs/tui/src/chatwidget/interaction.rs:319-331` |
| Queued slash / shell actions | Queued items carry an action: plain, parse-as-slash on dequeue, run-shell (`!`), or literal. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer/slash_input.rs:203-215`; `codex-rs/tui/src/bottom_pane/chat_composer/slash_input.rs:131-133` |
| Queue before session ready / while only shell runs | Submissions before the session is configured, during rate-limit recovery, or while only user shell commands are running are queued instead of sent. | automatic | `codex-rs/tui/src/chatwidget/input_flow.rs:62-76`; `codex-rs/tui/src/chatwidget/input_submission.rs:170-232` |
| `steer` feature flag | `Feature::Steer` is `Stage::Removed` (default_enabled true); `set_steer_enabled` is a no-op. | n/a | `codex-rs/features/src/lib.rs:2185-2190`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:1224` |
| External queueing | A CLI path queues a message into a session through the app server (`thread/queue/add`). | CLI (`codex queue`, per the error text) | `codex-rs/tui/src/session_queue_commands.rs:31-43` |

## 11. `!` shell passthrough

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Enter shell mode | Typing or pasting a leading `!` switches the composer to shell mode: the `!` is absorbed into a red `!` prompt and the footer shows "Shell mode". Exposing a `!` by deletion does not enter shell mode. | type `!` at offset 0 | `codex-rs/tui/src/bottom_pane/chat_composer.rs:4020-4028`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:3778-3782`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:28-32` |
| Leave shell mode | `Esc` on an empty shell draft, or Backspace at cursor 0, leaves shell mode. | `Esc`, `Backspace` | `codex-rs/tui/src/bottom_pane/chat_composer.rs:3664-3672`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:3808-4018` |
| Execution | On submit, `!cmd` is not sent to the model as a prompt; the TUI sends `RunUserShellCommand`, executed by the session with the user's default shell, permission profile `Disabled` (no sandbox, described as "the explicit full-access escape hatch"), 1 hour timeout. | `!cmd` + `Enter` | `codex-rs/tui/src/chatwidget/input_submission.rs:267-278`; `codex-rs/protocol/src/protocol.rs:966-976`; `codex-rs/core/src/tasks/user_shell.rs:47`; `codex-rs/core/src/tasks/user_shell.rs:211-212` |
| Output location | Rendered in the transcript as an exec cell titled "You ran", limited to 50 output lines (vs 5 for model tool calls). | automatic | `codex-rs/tui/src/exec_cell/render.rs:43-44`; `codex-rs/tui/src/exec_cell/render.rs:521-522` |
| Model visibility | Yes: command, exit code, duration and output are recorded into conversation history as a user-role `<user_shell_command>` item (injected without a new turn if another turn is active). | automatic | `codex-rs/core/src/context/user_shell_command.rs:32-55`; `codex-rs/core/src/tasks/user_shell.rs:431-459` |
| Empty `!` | Shows help "Prefix a command with ! to run it locally" / "Example: !ls". | `!` + `Enter` | `codex-rs/tui/src/chatwidget.rs:477-478`; `codex-rs/tui/src/chatwidget/input_submission.rs:38-52` |
| Cloud conversations | Rejected: "Shell commands starting with ! are unavailable in Cloud conversations." | n/a | `codex-rs/tui/src/app/thread_routing.rs:977-991` |
| Popups in shell mode | The slash-command popup is suppressed in shell mode. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:4089-4201` |
| History | `!cmd` entries are appended to prompt history with the `!` prefix. | automatic | `codex-rs/tui/src/chatwidget/input_submission.rs:60-71`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:1891-1897` |

## 12. External editor

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Open draft in editor | Opens the draft (with pending pastes expanded) in `$VISUAL`, else `$EDITOR`, using a temp `.md` file; on close the text replaces the draft. Image attachments survive only if their `[Image #N]` placeholder is still in the text. | `Ctrl+G` (`global.open_external_editor`) | `codex-rs/tui/src/keymap.rs:1928`; `codex-rs/tui/src/app/input.rs:844-852`; `codex-rs/tui/src/external_editor.rs:40-58`; `codex-rs/tui/src/external_editor.rs:197`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:1368-1373` |
| Editor command parsing | The env value is split with `shlex` (Unix) / `winsplit` (Windows), so arguments are allowed. | env | `codex-rs/tui/src/external_editor.rs:40-58` |
| Missing editor | "Cannot open external editor: set $VISUAL or $EDITOR before starting Codex." | n/a | `codex-rs/tui/src/app/input.rs:363` |
| While open | Footer shows "Save and close external editor to continue." | automatic | `codex-rs/tui/src/app.rs:335`; `codex-rs/tui/src/app/input.rs:412-424` |

## 13. Esc / Ctrl+C / Ctrl+D, interrupt, draft restore

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Esc while a task runs | Interrupts the active turn when no popup/modal is active and Vim does not own Esc (not when the draft is `/agents` or `/subagents`). | `Esc` (`chat.interrupt_turn`) | `codex-rs/tui/src/keymap.rs:1942`; `codex-rs/tui/src/bottom_pane/mod.rs:1871-1886` |
| Esc while idle, empty draft | First Esc shows the hint "esc esc to edit previous message" (then "esc again to edit previous message"); a second Esc starts backtrack: browse earlier prompts, `Enter` reverts before the selected prompt and reopens it in the composer. | `Esc`, `Esc` | `codex-rs/tui/src/bottom_pane/chat_composer.rs:3698-3708`; `codex-rs/tui/src/bottom_pane/footer.rs:205-211`; `codex-rs/tui/src/bottom_pane/footer.rs:913-926`; `codex-rs/tui/src/app_backtrack.rs:1-14` |
| Esc with popup | Closes the active popup only (slash, mention, file). | `Esc` | `codex-rs/tui/src/bottom_pane/chat_composer/slash_input.rs:252-259`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:2502-2515` |
| Ctrl+C with a draft | Clears the draft and records it in local history so `↑` recovers it (text, images, pending pastes, mentions). In non-Vim mode the clear is also an undo step. | `Ctrl+C` | `codex-rs/tui/src/bottom_pane/mod.rs:1059-1096`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:1853-1888` |
| Ctrl+C in search | Cancels Vim search or Ctrl+R search and restores the draft; does nothing else. | `Ctrl+C` | `codex-rs/tui/src/bottom_pane/mod.rs:1084-1086` |
| Ctrl+C with empty draft | Interrupts if work is running (review mode counts); otherwise quits immediately. | `Ctrl+C` | `codex-rs/tui/src/chatwidget/interaction.rs:674-738` |
| Ctrl+D | Quits only when the composer is empty and no popup/modal is active; otherwise it is forward-delete. | `Ctrl+D` | `codex-rs/tui/src/chatwidget/interaction.rs:756-782`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:3724-3733` |
| Double-press quit | Implemented ("ctrl+c again to quit", 1 s window) but compiled off: `DOUBLE_PRESS_QUIT_SHORTCUT_ENABLED = false`. | n/a | `codex-rs/tui/src/bottom_pane/mod.rs:249-258`; `codex-rs/tui/src/bottom_pane/footer.rs:907-911` |
| Restore on interrupt | When a turn is interrupted, pending steers, rejected steers, queued follow-ups and the current draft are merged into one composer draft (image placeholders renumbered, element ranges rebased). | automatic | `codex-rs/tui/src/chatwidget/input_restore.rs:444-548`; `codex-rs/tui/src/chatwidget/input_restore.rs:551-644` |
| Per-thread draft stash | Switching threads captures the composer draft, queues and pending steers and restores them on return. | automatic | `codex-rs/tui/src/chatwidget/input_restore.rs:726-760`; `codex-rs/tui/src/chatwidget/input_restore.rs:795` |
| Startup draft | The composer is editable during startup with a provisional plain-text composer (no popups, attachments or shell mode); the draft is handed to the real composer once startup gates finish. | automatic | `codex-rs/tui/src/startup_draft.rs:1-3`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:145-155` |

## 14. Footer hints, misc composer shortcuts, voice

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Shortcut help | `?` on an empty composer (not during a paste burst) toggles a shortcut overlay above the composer; `Esc` closes it. With any text, `?` is literal. | `?` (`composer.toggle_shortcuts`) | `codex-rs/tui/src/keymap.rs:1960-1963`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:4051-4087` |
| Footer modes | Footer switches between empty-composer hints ("? for shortcuts"), draft hints (queue hint while running), Esc hint, quit reminder, history search, shortcut overlay. | automatic | `codex-rs/tui/src/bottom_pane/footer.rs:167-183`; `codex-rs/tui/src/bottom_pane/footer.rs:316-329` |
| Collaboration mode cycle | `Shift+Tab` cycles collaboration mode (Plan) when idle and no popup is open. | `Shift+Tab`; feature `CollaborationModes` (stage not recorded) | `codex-rs/tui/src/chatwidget/interaction.rs:352-366` |
| Left on empty composer | Plain `←` on an empty, active composer opens the agents view (local daemon / remote app server). | `←` | `codex-rs/tui/src/bottom_pane/chat_composer.rs:54-55` |
| Parent-owned threads | In subagent threads owned by a parent the draft stays editable but prompts, most slash commands and `!` are blocked. | automatic | `codex-rs/tui/src/bottom_pane/chat_composer.rs:193-199`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:3479-3498` |
| Voice (realtime call) | A live voice conversation over WebRTC, not dictation into the draft: no code path inserting speech into the composer was found. While connecting/active a "voice" strip renders inside the composer with status (`connecting`/`listening`/`speaking`/`heard`/`muted`), mic and codex level meters and `mute`/`unmute` + `/voice stop` hints. | `F8` toggle (`chat.toggle_voice`), `F9` mute (`chat.toggle_voice_mute`), `/voice [settings\|mute\|stop]`; shown only when WebRTC realtime is supported | `codex-rs/tui/src/keymap.rs:1939-1940`; `codex-rs/tui/src/slash_command.rs:145`; `codex-rs/tui/src/bottom_pane/voice_strip.rs:1-3`; `codex-rs/tui/src/chatwidget/realtime/recording_controls.rs:242-298`; `codex-rs/tui/src/chatwidget/session_flow.rs:119-122`; `codex-rs/tui/src/chatwidget/realtime.rs:1-4` |
| Voice and screen lock | The call ends when the OS session locks; `/voice` restarts it. | automatic | `codex-rs/tui/voice.md:1-11` |
| Ghost text / prompt suggestions | None found: `grep` for `ghost`, `prompt_suggestion`, `PromptSuggestion`, `next_prompt` matched no composer file. | n/a | `codex-rs/tui/src/bottom_pane/chat_composer.rs:1-333` (module doc lists no such feature) |

## Constants and timings

- `LARGE_PASTE_CHAR_THRESHOLD` = 1000 chars — `codex-rs/tui/src/bottom_pane/chat_composer.rs:498`
- `MAX_USER_INPUT_TEXT_CHARS` = 1 << 20 — `codex-rs/protocol/src/user_input.rs:11`
- `PASTE_BURST_MIN_CHARS` = 3 — `codex-rs/tui/src/bottom_pane/paste_burst.rs:160`
- `PASTE_ENTER_SUPPRESS_WINDOW` = 120 ms — `codex-rs/tui/src/bottom_pane/paste_burst.rs:161`
- `PASTE_BURST_CHAR_INTERVAL` = 8 ms — `codex-rs/tui/src/bottom_pane/paste_burst.rs:164`
- `PASTE_BURST_ACTIVE_IDLE_TIMEOUT` = 8 ms (non-Windows), 60 ms (Windows) — `codex-rs/tui/src/bottom_pane/paste_burst.rs:168-171`
- Recommended paste flush delay = char interval + 1 ms — `codex-rs/tui/src/bottom_pane/paste_burst.rs:214-216`
- `IMAGE_PASTE_REPEAT_WINDOW` = 250 ms — `codex-rs/tui/src/chatwidget/clipboard.rs:8`
- `MAX_POPUP_ROWS` = 8 — `codex-rs/tui/src/bottom_pane/popup_consts.rs:14`
- File search defaults: limit 20, threads 2 — `codex-rs/file-search/src/lib.rs:133-145`
- `MAX_UNDO_STEPS` = 64, `MAX_UNDO_BYTES` = 8 MiB — `codex-rs/tui/src/bottom_pane/chat_composer/edit_history.rs:19-20`
- Undo grouping: typing step closes after 1 s total or 500 ms pause; Backspace run closes after 500 ms — `codex-rs/tui/src/bottom_pane/chat_composer/edit_history.rs:211`, `:241-242`
- `QUIT_SHORTCUT_TIMEOUT` = 1 s (feature compiled off) — `codex-rs/tui/src/bottom_pane/mod.rs:249`, `:258`
- `KEY_CHORD_TIMEOUT` = 1 s, `CHORD_REVEAL_DELAY` = 350 ms — `codex-rs/tui/src/keymap/chords.rs:31-32`
- `PREVIEW_LINE_LIMIT` (queued/steer preview) = 3 lines — `codex-rs/tui/src/bottom_pane/pending_input_preview.rs:38`
- `USER_SHELL_TIMEOUT_MS` = 3,600,000 (1 h) — `codex-rs/core/src/tasks/user_shell.rs:47`
- `USER_SHELL_TOOL_CALL_MAX_LINES` = 50, `TOOL_CALL_MAX_LINES` = 5 — `codex-rs/tui/src/exec_cell/render.rs:43-44`
- Task mention search: `MAX_SEARCH_RESULTS` 50, `SEARCH_DEBOUNCE` 100 ms, `SEARCH_TIMEOUT` 10 s, `MAX_REFERENCED_TASKS` 16, `MAX_TASK_TITLE_CHARS` 160 — `codex-rs/tui/src/task_mentions.rs:32-37`
- History file: `history.jsonl`, soft-cap ratio 0.8, lock retries 10 × 100 ms — `codex-rs/message-history/src/lib.rs:52-59`
- Composer height cap (fullscreen) = max(8, 2/3 pane height) — `codex-rs/tui/src/app/side_pane.rs:449-453`
- History batch read retries = 2 — `codex-rs/tui/src/bottom_pane/chat_composer_history.rs:36`
- Sparkle fade-out = 15 s (module doc) — `codex-rs/tui/src/bottom_pane/chat_composer.rs:245`

## Notes / surprises

- Every composer key is rebindable through a typed keymap (`tui.keymap.{global,chat,composer,editor,vim_normal,vim_operator,vim_text_object,vim_search}`), with a leader prefix (`Ctrl+X`) and multi-key chords.
- Enter during a running turn steers (delivered after the next tool call); Tab queues for end of turn. The old `steer` feature flag is `Removed`.
- Double-press Ctrl+C/Ctrl+D quit exists in code but is compiled off via a `const false`; Ctrl+C with an empty composer and no running work quits at once.
- Ctrl+C on a non-empty draft is non-destructive: the draft goes to local history and is recoverable with Up.
- `!` commands run unsandboxed (`PermissionProfile::Disabled`) and their output is written into model-visible history as a user-role item.
- Vim support is broad (Replace mode, text objects, `.` repeat, `f/F/t/T`, `/ ? n N` search, `gg`/`G`) but has no numeric counts and no Visual mode in the mode enum.
- The slash popup uses exact/prefix matching, not fuzzy ranking; fuzzy matching is used only to decide whether the popup stays open.
- No user-defined prompt files in the slash popup; the replacement is ten numbered "presets" (quick dials) stored in config.
- Voice is a realtime call surface inside the composer area, not speech-to-text into the draft.
- Non-Vim undo/redo exists with typing-run grouping; it is disabled whenever Vim mode is enabled (Vim uses its own transactions).
- Multiline paste after `> ` continues the blockquote prefix.
- The module doc and code reference product codenames ("Luna Reserve", "Astra sparkle", "Daybreak") that affect prompt colour and decorative animation; not investigated.
- A selected `@` file inserts the bare path (no `@`), quoted if it contains whitespace; image files selected this way become attachments.

## NOT COVERED

Questions from the brief not reached or only partly verified before the handoff:

- Drag-and-drop: only the pasted-path route was verified; no terminal-specific drag-drop handling was searched for.
- Image formats beyond the `@`-popup extension list (png/jpg/jpeg/gif/webp); `image_decode.rs` limits; clipboard behaviour over SSH (only the right-click-paste doc comment mentions SSH).
- `mention_codec.rs` history encoding details; `/mention` command behaviour; plugin mention accent styling.
- `chatwidget/user_messages.rs` (delivery states, placeholder remapping when merging queued messages) — function list read only.
- `session_queue_commands.rs` beyond its first 50 lines (the `codex queue` CLI flags and semantics are Unverified).
- `bottom_pane/custom_prompt_view.rs` keys and behaviour (only the header was read); `user_prompt.rs` beyond the `## My request for Codex:` delimiter.
- `startup_draft*.rs` details (input handling, layout) beyond the module doc.
- `exec_command.rs` / `workspace_command.rs`: read headers only; they are command-formatting and app-server exec helpers, not the `!` path.
- Textarea wrapping rules (`textarea/wrapping.rs`), tab rendering, single-line mode, mouse selection/copy details.
- Reconnect / restricted-input mode (`chat_composer/reconnect.rs`), agents navigation, async question draft recovery.
- Shortcut overlay contents (`shortcut_overlay`), passive hint collapse order (`passive_hints.rs`), status line.
- Sparkle / effort-ignition animations.
- Feature-flag stages for `CollaborationModes`, `Goals`, `Plugins`, `Apps`, `TuiWorkspace` (only `MentionsV2` and `Steer` were looked up).
- `history.max_bytes` default and trimming behaviour beyond the soft-cap constant.
- Vim: `VimOperator`/text-object edge cases, register behaviour with rich objects (`vim_register.rs`), Replace-mode recovery.
- Exact line ranges inside `handle_input_basic_with_time` for the Backspace-exits-shell-mode branch (function range cited instead).
