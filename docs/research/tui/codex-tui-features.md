# Codex CLI terminal UI — feature study

- Status: **complete for what source reading and no-model hands-on can reach.** Everything that needs live
  model output (streaming, markdown, model-run tool cells, diffs, approval prompts, plan, compaction, review,
  subagents) is **Source-only**: it was never seen running. See §1.2 and §6.
- Date: 2026-12-01
- Subject: the interactive terminal UI of OpenAI Codex CLI (`codex`), as a reference for the Craft TUI
- Related: `docs/tui/ux-research.md` (Claude Code study, same labelling scheme),
  `docs/research/codex-architecture.md` (Codex app-server architecture),
  `docs/research/tui/handoff/codex-handoff.md` (study log and pitfalls)

Every finding carries one evidence label:

| Label | Meaning |
|---|---|
| **Observed** | Seen in a tmux pane during this study. Evidence is a file under `docs/research/tui/captures/codex/`. |
| **Source** | Read in the Codex source at the commit named in §1, written `path:line-range` (repo-root-relative, at `3d86e43`). |
| **Documented** | Stated by the binary's own `--help` or by official documentation (URL given). |
| **Unverified** | Believed, inferred, or reported by a source pass but not re-opened. Do not rely on it. |

Nothing here comes from memory of older Codex versions. Source rows were written by parallel read-only
passes and then spot-checked (§1.2); line numbers can be off by one or two, the cited function is correct.

---

## 1. Method and versions

### 1.1 Versions

| Item | Value | Evidence |
|---|---|---|
| Installed binary | `codex-cli 0.172.0` at `/root/.local/bin/codex` | Observed (`codex --version`) |
| Source read | `github.com/openai/codex`, tag `rust-v0.172.0`, commit `3d86e43b075adeba2193ec5c22ac92f55afd82e6` (2026-11-23); matches the binary | Observed (`git ls-remote --tags`, `git log -1`) |
| Source location | Shallow read-only clone `/root/.cache/craft-tui-research/codex-src` (outside the repository) | — |
| TUI crate | `codex-rs/tui`, about 322 000 lines of Rust under `src/` | Observed (`wc -l`) |
| tmux | 3.6, dedicated server `tmux -L craft-tuires-codex`, `-f /dev/null` | Observed |
| Terminal | No outer emulator. `TERM=tmux-256color` in the pane, `COLORTERM=truecolor`, locale `C.UTF-8`, 120x40 only | Observed |

### 1.2 What was hands-on, source, documentation

| Source of evidence | Achieved | Limits |
|---|---|---|
| Hands-on (tmux, 36 captures) | First run, sign-in screens (not completed), folder trust, main screen, `?` sheet, the whole `/` list, `@` mentions, `!` shell, multiline, paste, history search, mode cycling, reasoning keys, scrolling, find, activity inspection, backtrack view, `/model`, `/permissions`, `/status`, `/statusline`, `/title`, `/theme`, `/experimental`, F2 warnings, resume picker, exit and resume. | **No model turn completed** (the local gateway cannot speak the Responses API, §1.5). One terminal size (120x40). No resize or mouse test. No second hands-on pass was made in the continuation. |
| Source (six passes + continuation) | About 900 rows from six read-only passes (composer; rendering; approvals and modes; sessions and layout; chrome and motion; keymap, config, extensions), merged and deduplicated here. The continuation re-opened cited ranges for every row called "distinctive" and a sample of the rest, and closed some `NOT COVERED` gaps (see per-section notes). | Rows not individually re-opened keep the label **Source** but may have line numbers off by 1-2. Items a pass marked "counted, not re-grepped" are labelled Unverified. **Checks made:** a script confirmed that all 329 fully-qualified `codex-rs/...:line` citations point to existing files and lines inside the file; about 30 distinctive claims were re-opened and matched (keymap defaults `keymap.rs:1922-1955,2223-2236`, `DOUBLE_PRESS_QUIT_SHORTCUT_ENABLED = false`, 1 000-char paste threshold, 5/50-row output caps, 8.33 ms frame interval, reconnect delays 0/1/2/4/8 s within 120 s, 1 s approval typing-idle delay, `thread/revert` with `before_turn_id`, OSC 9 vs BEL selection, chunking thresholds, `exec` defaulting to `AskForApproval::Never`, `/goooal`, slash-command gating, 33 status-line items). No wrong claim was found; one miscount in a note (31 status items; correct is 33) was fixed. |
| Documentation | `codex --help`; source-tree docs (stubs). Official-site cross-check: see §1.6. | Web docs may describe a different version than 0.172.0. |

### 1.3 Isolation

| Concern | What was done |
|---|---|
| Codex state | Every invocation ran with `CODEX_HOME=/root/.cache/craft-tui-research/codex-home`. The real `~/.codex` was never read (only `ls`), `auth.json` never opened. |
| Shared background server | The user's own app-server daemon was running. The study always passed `--no-daemon`; the control socket path derives from the Codex home (`codex-rs/app-server-transport/src/transport/mod.rs:56-57`), so the isolated home could not reach it anyway. |
| tmux | Dedicated server on its own socket, killed at handoff. |
| Working directory | `/root/.cache/craft-tui-research/sandbox-codex`, a throwaway git repository. |
| Environment | All 13 harness `CLAUDE*` variables removed; no `OPENAI*`, `ANTHROPIC*` or cloud credentials; `HOME` unchanged. |
| Flags | No approval- or sandbox-bypass flag; no credentials entered. |
| Continuation | The continuation made **no hands-on run** (all remaining gaps were source-answerable); `~/.codex` was listed (`ls`) before and after, see `docs/research/tui/handoff/codex-handoff.md` §6. |

### 1.4 Side effects and disclosures

- **Observed** Because `HOME` was unchanged, Codex scanned the user's `~/.agents/skills` (outside `CODEX_HOME`) and listed
  those skills in the `@` popup and a startup warning. Nothing was written there; skill rows are elided from captures.
- **Observed** On first run Codex wrote to the isolated home: `config.toml` (`[tui] screen_reader_detection_done = true`,
  later `[tui.model_availability_nux]` and `[projects."<sandbox>"] trust_level = "trusted"`), `version.json` (one network
  request to the update endpoint), SQLite databases, `skills/`, `installation_id`.
- **Observed** The first plain launch opened the sign-in flow; it was left with Esc and Ctrl+C before any choice that contacts a server.

### 1.5 The local gateway cannot drive Codex

- **Observed** `POST http://127.0.0.1:18765/v1/responses` returns `404`. One probe request was sent.
- **Observed** A custom provider in the isolated `config.toml` made Codex skip sign-in and start a session, but the only turn
  attempted failed after five reconnect attempts (captures `16-turn-error.txt`, `17-turn-failed.txt`).
- **Source** Only `wire_api = "responses"` is accepted; `chat` is rejected with a removal error
  (`codex-rs/model-provider-info/src/lib.rs:112-146`).

```toml
model = "gpt-6-luna"
model_provider = "localgw"

[model_providers.localgw]
name = "Local research gateway"
base_url = "http://127.0.0.1:18765/v1"
wire_api = "responses"
requires_openai_auth = false
```

### 1.6 Official documentation

The continuation fetched two official pages (`developers.openai.com/codex/cli/slash-commands` and `/cli/features`, both
308-redirected to `learn.chatgpt.com/docs/...`). **Documented**: they name `/init /status /permissions /model /review
/plan /feedback /goal /mcp`, list the four review presets verbatim ("Review against a base branch(PR Style)", "Review
uncommitted changes", "Review a commit", "Custom review instructions"), document `-a on-request|never`, `-s`,
`--approve-for-me` (alias `--not-so-yolo`, conflicts with `--sandbox` and `--yolo`), `--yolo`, `codex --search`, `--image`,
`codex resume`, `codex exec` and `codex cloud`. This matches the source. They do **not** cover Esc Esc, `@`, `!`, fork,
plan mode, approval/sandbox mode names, AGENTS.md discovery or `/compact` (not read: the last 46 724 characters of the
commands page; config, sandbox, AGENTS.md and changelog pages). Everything else labelled `Documented` is `codex --help`.

---

## 2. Feature inventory

Captures: `docs/research/tui/captures/codex/`. Source paths: Codex repository root at `3d86e43`. "Craft notes" are
short pointers; the global mapping is §5.

### 2.1 Launch, onboarding and trust

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Launch order | `run_ratatui_app`: announcement prewarm, update prompt, login status, onboarding (welcome + auth), resume picker, **directory trust** (after the picker, so the resumed cwd is the one checked), gateway device login, GovCloud guidance, hooks review; model-migration prompt later in app startup. | Automatic | Source `codex-rs/tui/src/lib.rs:1199-2262`, `codex-rs/tui/src/app/startup.rs:516` |
| Startup preflight | Reads OS reduced-motion once; rejects `--no-daemon` with `--remote` and `--add-dir` with `--remote` before any screen; on an elevated Windows launch forces `no_daemon` with a warning. | Automatic | Source `codex-rs/tui/src/lib.rs:1116-1123`, `codex-rs/tui/src/startup_orchestration.rs:10-37` |
| One-shot terminal probe | One write, one shared 250 ms deadline: kitty keyboard query, alternate-scroll mode, DA1, cursor position, OSC 10/11 default colours, optional kitty-graphics query; consumed bytes are replayed so typed keys survive. | Automatic | Source `codex-rs/tui/src/terminal_probe.rs:1-12,27,306-352`, `tui.rs:505-560` |
| Keyboard enhancement | Pushes kitty flags DISAMBIGUATE_ESCAPE_CODES + REPORT_ALTERNATE_KEYS; adds REPORT_EVENT_TYPES except on Ghostty, iTerm2 and tmux without `csi-u`; off on WSL under VS Code. | Env `CODEX_TUI_DISABLE_KEYBOARD_ENHANCEMENT` | Source `codex-rs/tui/src/tui/keyboard_modes.rs:22-72,213-267` |
| Startup draft | The composer is editable and bottom-anchored while config and the app server start; submit shows "Waiting for startup"; if startup fails the unsent draft is printed once after the terminal is restored. | Automatic | Observed `07-main-empty-120x40.txt`; Source `codex-rs/tui/src/startup_draft.rs:1-3,46-47`, `startup_recovery.rs:1-5` |
| First-login composer delay | The provisional composer is hidden only when no credentials, config, daemon socket or managed config exist. | Automatic | Source `codex-rs/tui/src/startup_preflight.rs:21-74` |
| Sign-in chooser | Title "Welcome to Codex, OpenAI's command-line coding agent"; three numbered options: ChatGPT, device code, "Sign in another way" (shown only if the login method is allowed). Default highlight ChatGPT. Keys: Up/Down or `k`/`j`, `1`-`4`, Enter, Esc; `q`, Ctrl+C, Ctrl+D quit (fixed, not remappable). | Plain `codex` with empty home | Observed `02-welcome-signin.txt`; Source `codex-rs/tui/src/onboarding/auth.rs:110-118,420-442,598-642`, `onboarding/keys.rs:1-34` |
| Other sign-in methods | API key, Amazon Bedrock (four credential methods; Observed), Google Vertex AI and custom provider/gateway (feature-gated wizards: `bedrock_setup_wizard` Stable default on, `gcp_setup_wizard` and `gateway_setup_wizard` default off). | "Sign in another way" | Observed `03`, `04`, `05`; Source `codex-rs/tui/src/onboarding/auth.rs:643-676`, `codex-rs/features/src/lib.rs:2384-2399` |
| Browser login screen | Shimmering "Finish signing in via your browser", auth URL, `c` copies the link, Esc cancels; the whole onboarding screen stops animating while the URL/code is selectable. | ChatGPT option | Source `codex-rs/tui/src/onboarding/auth.rs:718-770`, `onboarding_screen.rs:273-281` |
| Device-code screen | URL plus one-time code in two numbered steps, "expires in 15 minutes", phishing warning. | Device-code option | Source `codex-rs/tui/src/onboarding/auth/headless_chatgpt_login.rs:85-146` |
| API key entry | Bordered field; empty key rejected ("API key cannot be empty"); detects `OPENAI_API_KEY`; `q` is text while the field has content. | Option 1 of "another way" | Observed `04-api-key-entry.txt`; Source `codex-rs/tui/src/onboarding/auth.rs:865-909`, `onboarding_screen.rs:1016-1052` |
| Welcome animation | Procedural 3D-lit braille morph between the OpenAI and Codex marks on a 60x21 stage; skipped under 64 columns or 41 rows; `Ctrl+.` replays it. | Needs `tui.animations` + `tui.effects.welcome` | Source `codex-rs/tui/src/onboarding/welcome.rs:28-57`, `empty_state_animation.rs:1-2` |
| Directory trust prompt | "Folder access" with the path, text that Codex "can read, edit, and run files here" and that folder settings can run code; options "Trust and continue" (default) and "Quit" (variants: "Back to Agent Command Center", "Open restricted"). In a git subdirectory a yellow note says trust applies to the repository root. | Untrusted or unknown folder | Observed `06-folder-trust.txt`; Source `codex-rs/tui/src/onboarding/trust_directory.rs:56-98,144-197` |
| Trust needs Enter | `1`/`y` only move the highlight; only Enter grants trust (guards against terminal response bytes); `2`/`n`/`q`/Esc/Ctrl+C quit. Untrusted folders keep config, hooks and exec policies disabled. | Keys | Source `codex-rs/tui/src/onboarding/trust_directory.rs:212-238` |
| Trust persistence and re-check | Accepting writes `[projects."<path>"] trust_level = "trusted"`; with a local daemon both the current and the resumed thread's saved cwd are checked. | Automatic | Observed (isolated `config.toml`); Source `codex-rs/tui/src/onboarding/directory_trust.rs:36-152` |
| Startup hooks review | "Hooks need review - N hooks are new or changed": "Review hooks", "Trust all and continue", "Continue without trusting (hooks won't run)". | Automatic when hooks are new or modified | Source `codex-rs/tui/src/startup_hooks_review.rs:234-276`, `lib.rs:2247-2262` |
| Model-migration prompt | "Codex just got an upgrade. Introducing ..." with "Try new model" / "Use existing model" (or acknowledge-only); acknowledgement stored in `notice.model_migrations`; retired slugs are mapped even if absent from the catalog. | Automatic on startup | Source `codex-rs/tui/src/model_migration.rs:49-130,323-339`, `app/startup_prompts.rs:116-150` |
| Resume cwd prompt | "Working directory": "Use session directory", "Use current directory", "Always use ..." (persists `tui.resume_cwd`). Esc picks session. | Resume or fork when cwds differ | Source `codex-rs/tui/src/cwd_prompt.rs:37-67,294-338` |
| Update prompt | See §2.26. | — | — |
| Header and first-run help | Session header is plain text (no box): `>_ OpenAI Codex (v0.172.0)` and the dimmed directory (centre-truncated); first session adds "To get started, describe a task or try one of these commands:" `/init /status /permissions /model /review`. Later sessions show one `Tip:` line. A `permissions: YOLO mode` line appears when approvals are Never and the sandbox is off. | Automatic; `tui.show_tooltips` | Observed `07`; Source `codex-rs/tui/src/history_cell/session.rs:44-50,216-292,381-405` |
| Tips | Pool from `assets/tooltips.txt` (47 lines) plus per-OS desktop-app tip plus announcements; remote announcement TOML fetched from GitHub with 2 s timeout; keymap-aware `{key:context.action}` placeholders; turn tips after 30 s on the working row and every 3rd completed turn (max 2 per session). | `tui.show_tooltips` | Source `codex-rs/tui/src/tooltips.rs:22-70,131-161,193-299`, `app/turn_tips.rs:1-13` |
| Startup warnings | Startup diagnostics (invalid skill or theme, project config, daemon launch, bwrap, NFS SQLite permissions, MCP startup failures with "Sign-in required.") draw no inline lines; the footer shows `⚠ N warning · f2 to view`. | F2 / `/warnings` | Observed `07`, `09-warnings-f2.txt`; Source `codex-rs/tui/src/history_cell/startup_warnings.rs:10-84`, `app/startup_warnings.rs:7-96` |
| Folder-less launch flags | `[PROMPT]`, `-i/--image`, `-m/--model`, `-p/--profile`, `-C/--cd`, `--worktree`, `--add-dir`, `--oss`, `-c`, `--enable/--disable`, `--strict-config`. | CLI | Documented (`codex --help`) |

### 2.2 Overall layout

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Alternate screen by default | tmux reported `alternate_on=1`; after exit only the resume hint remains. `tui.alternate_screen = auto\|always\|never`; `auto` resolves to inline only for Terminal.app over SSH. | Default; `--no-alt-screen`, `tui.alternate_screen` | Observed `34-exit-summary.txt`; Source `codex-rs/tui/src/lib.rs:2380-2401`, `codex-rs/config/src/types.rs:1020-1026` |
| Owned fullscreen transcript | Codex owns scrolling, selection and search of the transcript in the alt screen (`tui.fullscreen_transcript`, default true); otherwise history goes to native scrollback (inline mode). | Config | Source `codex-rs/tui/src/transcript_mode.rs:6-23`, `config/src/types.rs:981-984` |
| `/tui` picker | "TUI mode for next launch": `Scrollback` ("Native terminal copy, paste and scrollback") or `Fullscreen`; "Restart to apply." Never changes the running session. | `/tui` | Source `codex-rs/tui/src/chatwidget/tui_mode_picker.rs:11-41` |
| `/raw` | Toggles plain, copy-friendly transcript rendering (rich vs `HistoryRenderMode::Raw`); `Alt+R`; `tui.raw_output_mode`; a status-line item shows it. | `/raw [on\|off]` | Source `codex-rs/tui/src/chatwidget/slash_dispatch.rs:496-499,946-956`, `keymap.rs:1933` |
| Regions, top to bottom | Transcript; one live status row while busy; queued-message preview; composer (`› `, placeholder "Ask Codex to do anything"); status-line row (configurable); hint row. Dialogs replace the composer; popups render above it and keep the footer. | — | Observed `07`, `10`, `12`-`14`; Source `codex-rs/tui/src/bottom_pane/chat_composer.rs:67-74` |
| Empty-state logo | Settled, faded braille logo centred in a fresh conversation; hidden when motion is reduced, a draft exists, the stage is under 14 rows, or any non-metadata cell exists; click replays the spin. | Automatic | Observed `07`; Source `codex-rs/tui/src/empty_state_animation.rs:91-109,193-233`, `empty_state_animation/policy.rs:8-29` |
| Hint row | Left: `← for agents · ? for shortcuts` etc.; right: indicators (`Plan mode (shift+tab to cycle)`, `Shell mode`, `Vim: ...`, goal status, `IDE context`, `⚠ N warnings`). Collapse order on narrow widths: drop Shortcuts, shorten Plan, Warning, IDE, Action, shorten Warning, drop Agents; a second row only when a mode and an action both fit alone but not together. | Automatic | Observed `07`, `18-shell-ls.txt`; Source `codex-rs/tui/src/bottom_pane/chat_composer/passive_hints.rs:1-245` |
| Footer modes | `HistorySearch`, `QuitShortcutReminder`, `ShortcutOverlay`, `EscHint`, `ComposerEmpty`, `ComposerHasDraft`; typing resets transient modes. Context meter "N% context left" is hidden when the status line is on. | Automatic | Source `codex-rs/tui/src/bottom_pane/footer.rs:161-222,929-947` |
| Shortcut sheet | `?` on an empty composer: "Keyboard shortcuts", groups Compose / Session / Transcript, built from the live keymap; `Tab` switches to a tenkeyless keyboard diagram highlighting bound keys; footer "/keymap customize"; "... resize to see all" when clipped. | `?`; Esc closes | Observed `08-shortcuts-overlay.txt`; Source `codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:37-366` |
| Live status row | One row above the composer: activity bullet, shimmering header (default "Working", replaced by the last reasoning-summary line), `(elapsed • esc to interrupt)`, optional inline message and up to 3 `  └ ` detail lines. Elapsed `0s`..`59s`, `1m 00s`, `1h 00m 00s`. | Automatic while a turn runs | Observed `16-turn-error.txt`; Source `codex-rs/tui/src/status_indicator_widget.rs:1-115,134-214`, `status_indicator_widget/timer.rs:8-57` |
| Bottom-pane views | `/model`, `/permissions`, `/statusline`, `/title`, `/theme`, `/experimental` replace the composer with a list view; the transcript stays above; each ends with a key-hint row. | Slash commands | Observed `12`-`14`, `32`, `39`, `40` |
| In-app scrolling | PgUp/PgDn scroll the owned transcript (one-row overlap); a centred pill `↓ Back to bottom · esc` and the hint `enter/esc latest` appear when scrolled; "New activity" notice when away from latest; the prompt of the viewed turn is pinned in the first row (clicking it jumps to the entry). | PgUp/PgDn, wheel, Ctrl+Home/End | Observed `20-scrolled-transcript.txt`; Source `codex-rs/tui/src/transcript_view/input.rs:402-417,566-602`, `transcript_view/footer.rs:170-259` |
| Resize reflow | Inline mode: on width change Codex clears its scrollback and re-emits the transcript from memory (75 ms debounce, per-terminal row cap: VS Code 1 000, Windows Terminal 9 001, WezTerm 3 500, Alacritty 10 000, fallback 1 000; `tui.terminal_resize_reflow_max_rows`). Owned mode just re-lays out. Streaming cells are re-rendered at the new width. | Automatic | Source `codex-rs/tui/src/transcript_reflow.rs:1-18`, `app/resize_reflow.rs:1-18`, `resize_reflow_cap.rs:19-49` |
| Composer height | Auto-grows with wrapped rows + 2 padding; in the fullscreen layout capped at 2/3 of the pane (min 8); `↑`/`↓` margin indicators when rows are hidden. | Automatic | Source `codex-rs/tui/src/bottom_pane/chat_composer/composer_layout.rs:244-270`, `app/side_pane.rs:449-453` |
| Sidebar and panes | Fullscreen + `tui_workspace` (Stable, on): docked sidebar with tabs Chooser / Chat / Document / Subagents, resize chords under the `Ctrl+X` leader, width `tui.sidebar_width_percent`. Detail in §2.15. | `Ctrl+X ...` | Source `codex-rs/tui/src/app/sidebar.rs:28-35`, `keymap/chords/leader_defaults.rs:33-61` |
| Suspend and clear | `Ctrl+Z` suspends (Unix) and restores the viewport or alt screen; `Ctrl+L` clears the terminal UI. | Keys | Source `codex-rs/tui/src/tui/job_control.rs:23-41`, `keymap.rs:1930` |
| Terminal pet | Ambient animated sprite near the composer drawn with Kitty/Sixel graphics; eight built-in pets; unsupported in tmux and Zellij. | `/pets` | Source `codex-rs/tui/src/pets/mod.rs:1-14`, `pets/image_protocol.rs:119-202` |

Craft notes: layout, hint-row collapse and status-row composition are client-only. The "viewing a thread owned by another
client" cards (§2.10) need a daemon ownership signal.

### 2.3 Input composer

Key defaults are rebindable (§2.5). Evidence is Source unless stated; the paste, newline and history-search behaviour
was also seen hands-on.

#### Submit, newline, queue, steer

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Submit | Sends the trimmed draft; empty text without attachments is ignored; over 1 048 576 chars (`1 << 20`) the draft is restored with an error cell. | `Enter` | Observed; Source `codex-rs/tui/src/bottom_pane/chat_composer.rs:3178-3303,3236-3263`, `codex-rs/protocol/src/user_input.rs:11` |
| Newline | Inserts `\n`; continuation rows are indented two columns. The footer hint shows `Shift+Enter` only when the terminal reports enhanced keys, else the first non-Enter binding. | `Ctrl+J`, `Ctrl+M`, `Shift+Enter`, `Alt+Enter` | Observed `08-shortcuts-overlay.txt`; Source `codex-rs/tui/src/keymap.rs:1970-1976`, `chat_composer.rs:4579-4595` |
| Enter right after a fast burst | A burst of typed characters followed at once by Enter stayed in the composer (hands-on); the paste-burst detector treats Enter inside a burst as a newline. Held submit/queue keys are consumed so a held key cannot dispatch a draft. | Automatic | Observed (§4); Source `codex-rs/tui/src/bottom_pane/paste_burst.rs:1-17,160-171`, `chat_composer.rs:3709-3713` |
| Steer while a turn runs | `Enter` submits at once; the message shows as a pending steer and is delivered after the next tool call. The old `steer` feature is `Stage::Removed`. | `Enter` | Source `codex-rs/tui/src/chatwidget/input_flow.rs:51-92`, `codex-rs/features/src/lib.rs:2185-2190` |
| Queue for end of turn | `Tab` queues the draft as a follow-up sent when the turn ends (hint "tab to queue message"); with no task running `Tab` submits. Also queued: submissions before the session is configured, during rate-limit recovery, or while only user shell commands run. | `Tab` | Source `codex-rs/tui/src/chatwidget/input_flow.rs:62-103`, `bottom_pane/footer.rs:327` |
| Queue preview | List above the composer with three sections: "Messages to be submitted after next tool call", "Messages to be submitted at end of turn" (rejected steers), "Queued follow-up inputs"; max 3 lines each. | Automatic | Source `codex-rs/tui/src/bottom_pane/pending_input_preview.rs:14-175` |
| Edit queued message | Pops the newest queued message or rejected steer back into the composer. | `Shift+←`, `Alt+↑` | Source `codex-rs/tui/src/chatwidget/interaction.rs:304-317`, `input_restore.rs:328-361` |
| Interrupt and send steers | With pending steers, Esc interrupts the turn and submits them ("Model interrupted to submit steer instructions."). Not supported during `/review`. | `Esc` | Source `codex-rs/tui/src/chatwidget/interaction.rs:319-346` |
| Restore on interrupt | Pending steers, rejected steers, queued follow-ups and the current draft merge into one draft (image placeholders renumbered). Drafts, queues and steers are stashed per thread and restored on return. | Automatic | Source `codex-rs/tui/src/chatwidget/input_restore.rs:444-548,726-760` |
| Queued actions | Queued items carry an action: plain, parse as slash command on dequeue, run as shell (`!`), or literal. A CLI path can queue into another session (`thread/queue/add`). | Automatic; `codex queue` | Source `codex-rs/tui/src/bottom_pane/chat_composer/slash_input.rs:131-215`, `session_queue_commands.rs:31-43` |
| Unknown slash command | `/name` that is not a command is not sent; draft restored with "Unrecognized command '/name'". A leading space or a name containing `/` (a path) bypasses the check. | Automatic | Source `codex-rs/tui/src/bottom_pane/chat_composer.rs:3212-3234` |

#### Editing

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Emacs-style editing | Grapheme moves; visual-row up/down; word moves; line start/end (`Ctrl+A` at line start goes to the previous line start); delete char/word; kill to line start/end into a kill buffer; `Ctrl+Y` yank (buffer survives submit and `/new`). Word separators are `` `~!@#$%^&*()-=+[{]}\|;:'",.<>/? ``. | `Ctrl+B/F/P/N/A/E/H/D/W/U/K/Y`, `Alt+B/F/D`, arrows, Home/End | Source `codex-rs/tui/src/keymap.rs:1969-2040`, `bottom_pane/textarea.rs:79,1223-1338`, `chat_composer.rs:178-184` |
| Undo / redo | Whole-draft snapshots (text, attachments, mentions, pending pastes); typing grouped (closes after 1 s or a 500 ms pause), Backspace runs grouped; 64 steps / 8 MiB; disabled while Vim is on. | `Alt+Z` / `F7` (Windows `Ctrl+Z`, macOS `Cmd+Z`); redo adds Shift | Source `codex-rs/tui/src/keymap.rs:1885-1901`, `chat_composer/edit_history.rs:19-20,123-242` |
| Atomic elements | `[Image #N]`, `[Pasted Content N chars]`, mentions and a completed `/name` are single units for cursor and delete. | Automatic | Source `codex-rs/tui/src/bottom_pane/chat_composer.rs:6-7,76-85` |
| Mouse in the draft | Drag selects, double/triple click selects word/line, wheel scrolls the draft. | Mouse | Source `codex-rs/tui/src/bottom_pane/chat_composer/mouse.rs:1-6` |
| External editor | Opens the draft (pastes expanded) in `$VISUAL` else `$EDITOR` via a temp `.md` file, parsed with `shlex`; footer "Save and close external editor to continue."; error "set $VISUAL or $EDITOR". | `Ctrl+G` | Source `codex-rs/tui/src/external_editor.rs:40-58,197`, `app/input.rs:363,412-424` |
| Clickable URLs | URLs in the draft are emitted as terminal hyperlinks across wrapped rows. | Automatic | Source `codex-rs/tui/src/bottom_pane/textarea/hyperlinks.rs:1` |
| Prompt glyph and cursor | `›` bold; dim when disabled; red `!` in shell mode; colour follows the reasoning tier; steady bar cursor in Vim insert. | Automatic | Source `codex-rs/tui/src/bottom_pane/chat_composer.rs:4701-4707,4955-4983` |

#### Vim mode

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Toggle | Modal editing for the composer; footer shows "Vim: Normal/Insert/Replace" (magenta/green/cyan). Submit returns to Insert and clears undo. | `/vim`, `global.toggle_vim_mode` (unbound), `tui.vim_mode_default` | Source `codex-rs/tui/src/slash_command.rs:152`, `bottom_pane/textarea.rs:460-469`, `chat_composer.rs:3322-3341` |
| Modes | Normal, Insert, Replace (no Visual). `i a A I o O R`, `Esc` back. | Keys | Source `codex-rs/tui/src/bottom_pane/textarea/vim.rs:7-15`, `keymap.rs:2042-2060` |
| Motions and edits | `h j k l w b e 0 $ f F t T gg G`, `x r s D C Y p . u Ctrl+R`; operators `d y c` with motions and `dd yy cc`; text objects `iw aw iW ( ) b [ ] { } B " ' \``; `/ ? n N` draft search. No numeric counts. | Normal mode | Source `codex-rs/tui/src/keymap.rs:2061-2158`, `textarea/vim_commands.rs:485-578`, `keymap/vim_search.rs:15-26` |
| Interplay | `/` or `!` on an empty draft in Normal mode opens slash completion / shell mode; Esc in Insert/Replace is a Vim transition (does not interrupt a turn); Ctrl+R is redo in Normal, history search in Insert; paste-burst detection is off in Normal; chords expire after 1 s with a 350 ms hint. | Automatic | Source `codex-rs/tui/src/bottom_pane/chat_composer.rs:2088-2098,3680-3697`, `bottom_pane/mod.rs:1871-1886`, `keymap/chords.rs:31-32` |

#### Prompt history

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Up/Down recall | One merged list: persistent cross-session entries plus in-session entries. Used only when the draft is empty, or equals the last recalled entry with the cursor at either end; past the newest entry the draft clears. | `↑`/`Ctrl+P`, `↓`/`Ctrl+N` | Source `codex-rs/tui/src/bottom_pane/chat_composer_history.rs:1-17,394-477` |
| Persistence | `~/.codex/history.jsonl`, one JSON object (`session_id`, `ts`, `text`) per line under an advisory lock (10 retries x 100 ms); `history.persistence = save-all\|none`, `history.max_bytes`. Persistent entries are text only; in-session entries keep images, mentions and large-paste payloads. Adjacent duplicates are skipped; slash commands are recorded after dispatch. | Automatic | Source `codex-rs/message-history/src/lib.rs:1-59`, `config/src/types.rs:223-244`, `chat_composer_history.rs:38-54,330-351` |
| Reverse search | Footer becomes `reverse-i-search: <query>  enter accept · esc cancel`; the composer previews the match (including `!` commands). `Ctrl+R`/`↑` older, `Ctrl+S`/`↓` newer, `Ctrl+U` clears, Enter accepts only on a match, Esc/Ctrl+C restore the draft; case-insensitive substring, de-duplicated; red "no match". | `Ctrl+R` | Observed `30-history-search.txt`; Source `codex-rs/tui/src/bottom_pane/chat_composer/history_search.rs:167-414`, `chat_composer_history.rs:785-796` |

#### Paste and attachments

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Large paste placeholder | Pastes over 1 000 chars become atomic `[Pasted Content N chars]` (same size gets ` #2`); text is kept aside and expanded at submit; one Backspace deletes it; deleting drops the payload. | Bracketed paste | Observed `31-large-paste.txt`; Source `codex-rs/tui/src/bottom_pane/chat_composer.rs:498,2045-2067,2716-2782` |
| Small paste | Inserted verbatim; `\r\n` and `\r` normalised; a `> ` blockquote prefix continues on each pasted line; pasted leading `!` enters shell mode; during search the paste goes into the query. | Bracketed paste | Observed; Source `codex-rs/tui/src/bottom_pane/chat_composer/paste_input.rs:37-46,224-276` |
| Paste-burst detection | For terminals without bracketed paste: rapid plain characters (min 3, 8 ms apart, Enter suppressed 120 ms) are buffered and flushed as one paste; first fast ASCII char briefly held; IME/non-ASCII never held; literal Tab inside a burst. Opt out with `tui.disable_paste_burst`. | Automatic | Source `codex-rs/tui/src/bottom_pane/paste_burst.rs:160-216`, `paste_input.rs:286-323`, `config/src/types.rs:960-965` |
| Clipboard image | Reads the clipboard image (a copied image file wins) into a kept temp PNG `codex-clipboard-*.png` and attaches `[Image #N]`; repeats within 250 ms swallowed; WSL falls back to PowerShell; Windows falls back to text paste. Deleting the placeholder removes the attachment and renumbers. | `Ctrl+V` / `Alt+V` (WSL `Ctrl+Alt+V`), Windows `Shift+Insert` | Source `codex-rs/tui/src/chatwidget/clipboard.rs:8-57`, `clipboard_paste.rs:79-236`, `chat_composer/attachment_state.rs:80-209` |
| Pasted path becomes image | A paste that normalises to one existing image file (accepts `file://`, quoted/escaped, Windows/UNC paths) is attached; devices/FIFOs stay literal. No dedicated drag-and-drop handler exists; drag-and-drop works only as a terminal path paste. | Paste a path | Source `codex-rs/tui/src/bottom_pane/chat_composer.rs:1342-1366`, `clipboard_paste.rs:258-294` |
| Image rules | Selecting `.png/.jpg/.jpeg/.gif/.webp` in the `@` popup attaches it; a model without image input restores the draft with "Model ... does not support image inputs"; remote image rows (from history/backtrack) are selectable and deletable; thumbnails (6x3 cells) on capable terminals. | Automatic | Source `codex-rs/tui/src/chatwidget/interaction.rs:395-411`, `chat_composer.rs:2562-2677,262-283`, `transcript_image/composer.rs:1-27` |
| Right-click paste | Fullscreen only; `tui.right_click_paste = auto\|on\|off` (auto: Windows/WSL/Linux, never over SSH or VS Code). | Right click | Source `codex-rs/config/src/types.rs:1014-1018` |

#### Mentions

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Unified `@` popup | One popup "Mentions - Files, directories, plugins, skills and tasks"; rows show name, location/description and a tag (`File`, `Dir`, `Skill`); `←`/`→` cycle "All Results" / "Filesystem Only" / "Plugins"; `↑↓`, `Tab`/`Enter` insert, `Esc` closes and is remembered for that token; Enter with nothing selected submits. Feature `mentions_v2` (Stable, on); the legacy file-only popup shows 8 rows. | `@`, `/mention` | Observed `28-at-mention-popup.txt`, `29-at-mention-filter.txt`; Source `codex-rs/features/src/lib.rs:2179-2184`, `bottom_pane/mentions_v2/mod.rs:1-4`, `search_mode.rs:37-43`, `chat_composer.rs:2436-2560` |
| What is inserted | A file selection inserts the bare path (no `@`), quoted when it contains whitespace, plus a trailing space. Ranking: plugins, skills, tasks, then filesystem. | `Tab`/`Enter` | Source `codex-rs/tui/src/bottom_pane/chat_composer.rs:2935-2954`, `mentions_v2/filter.rs:13-94` |
| File search | `codex-file-search`: nucleo fuzzy matcher over an `ignore` walker; hidden files included, symlinks followed, `.gitignore` honoured only inside a git repo (hence `.git/` entries appear); 20 results, 2 threads; per-keystroke query. | Automatic | Observed `29-at-mention-filter.txt`; Source `codex-rs/file-search/src/lib.rs:7-15,133-145,461-473` |
| `$` mentions | `$` lists skills and enabled apps/connectors (`[Skill]`, `[App]`; plugins too when v2 is off); confirmed picks bias later ordering. | `$` | Source `codex-rs/tui/src/bottom_pane/chat_composer.rs:2354-2434,4392-4495` |
| Task (thread) mentions | When the server reports task tools, `@` also searches other threads (100 ms debounce, 50 results, 10 s timeout); inserts `@title` bound to `thread://<id>`; max 16 referenced tasks per message. | `@` | Source `codex-rs/tui/src/task_mentions.rs:32-39,272-311` |

#### Other composer behaviour

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Esc, Ctrl+C, Ctrl+D | Esc while a task runs interrupts; Esc on an idle empty composer shows "esc again to edit previous message" then starts backtrack (§2.10). Ctrl+C with a draft clears it and stores it in local history (recoverable with `↑`); with an empty draft interrupts running work, otherwise **quits at once**. Ctrl+D quits only on an empty composer with no popup. Double-press quit exists but `DOUBLE_PRESS_QUIT_SHORTCUT_ENABLED = false`. | Keys | Observed; Source `codex-rs/tui/src/chatwidget/interaction.rs:674-782`, `bottom_pane/mod.rs:249-258,1059-1096` |
| Presets (quick dials) | Ten numbered saved inputs (prompts or slash commands, not `!`, max 8 000 bytes). Leader menu: digit recalls or creates, `n` new, `s` save, `e` edit, `d` delete. Config `[tui.presets.<0-9>]` with `input`, `label`. This replaces user-defined prompt files. | `Ctrl+X p`, `/presets` | Source `codex-rs/tui/src/chatwidget/quick_dials.rs:1-3,520-601`, `config/src/types.rs:870-896` |
| Voice | A realtime voice conversation (WebRTC), not dictation into the draft: a "voice" strip with status and level meters appears inside the composer; call ends when the OS session locks. | `F8` toggle, `F9` mute, `/voice [settings\|mute\|stop]` | Source `codex-rs/tui/src/bottom_pane/voice_strip.rs:1-3`, `chatwidget/realtime/recording_controls.rs:242-298`, `voice.md:1-11` |
| Disabled and read-only states | Input disabled shows dim "Input disabled."; in subagent threads owned by a parent the draft stays editable but prompts, most slash commands and `!` are blocked. | Automatic | Source `codex-rs/tui/src/bottom_pane/chat_composer.rs:193-199,5022-5036` |
| No ghost text | No inline prompt suggestions exist (grep of composer files). | — | Source `codex-rs/tui/src/bottom_pane/chat_composer.rs:1-333` |

Craft notes: almost all of §2.3 is client-only. Pending-steer vs queue-for-end-of-turn needs two daemon submit modes
(steer into the running turn, enqueue after it); cross-session task mentions and the file index need a workspace
listing capability.

### 2.4 Slash commands (complete list)

Source of truth: `enum SlashCommand` in `codex-rs/tui/src/slash_command.rs:12-91` (66 variants); descriptions `:95-170`;
inline arguments `:175-204`; side-conversation availability `:207-225`; availability during a task `:256-322`; visibility
`:324-333`. Enum order is the popup order. **Counts:** 66 enum variants, 55 rows in the popup walked hands-on (54 enum
commands plus the dynamic `/fast`). "Popup" = appeared in the walk (`11-slash-list-observed.txt`). "Busy" = allowed while a
task runs. "Args" = text after the command accepted.

| Command | Description (short quote from source) | Popup | Busy | Args |
|---|---|---|---|---|
| `/model` | "choose what model and reasoning effort to use" | yes | yes | yes |
| `/fast` | "1.5x speed" (dynamic; from the model's `service_tiers`, inserted after `/model` when `service_tier_commands_enabled`; name is the lower-cased tier name) | yes | yes | no |
| `/presets` | "run or save reusable prompts and slash commands" | yes | yes | no |
| `/daybreak` | "turn Daybreak on or off" | no | yes | no |
| `/ide` | "include current selection, open files, and other context from your IDE" | yes | yes | yes |
| `/permissions` | "choose what Codex is allowed to do" | yes | yes | yes |
| `/keymap` | "remap TUI shortcuts" | yes | no | yes |
| `/vim` | "toggle Vim mode for the composer" | yes | no | no |
| `/setup-default-sandbox` | "set up elevated agent sandbox" | no | no | no |
| `/experimental` | "toggle experimental features" | yes | no | no |
| `/approve` | "approve one retry of a recent auto-review denial" | yes | yes | no |
| `/memories` | "configure memory use and generation" | yes | no | no |
| `/skills` | "use skills to improve how Codex performs specific tasks" | yes | yes | no |
| `/import` | "import setup, this project, and recent chats from Claude Code" | yes | no | no |
| `/hooks` | "view and manage lifecycle hooks" | yes | yes | no |
| `/review` | "review my current changes and find issues" | yes | no | yes |
| `/rename` | "rename the current thread" | yes | yes | yes |
| `/new` | "start a new chat during a conversation" | yes | no | yes |
| `/archive` | "archive this session" | yes | yes | no |
| `/delete` | "permanently delete this session" | yes | no | no |
| `/resume` | "resume a saved chat" | yes | yes | yes |
| `/fork` | "fork the current chat" | yes | no | yes |
| `/worktree` | "start or continue a conversation in a new worktree" | yes | no | no |
| `/app` | "continue this session in the Desktop app" (visible on macOS and Windows only) | no | yes | no |
| `/init` | "create an AGENTS.md file with instructions for Codex" | yes | no | no |
| `/compact` | "summarize conversation to prevent hitting the context limit" | yes | no | no |
| `/config` | "configure Codex preferences" | yes | no | no |
| `/recap` | "summarize the current conversation now" | yes | no | no |
| `/plan` | "switch to Plan mode" | yes | no | yes |
| `/voice` | "start or stop voice; use /voice settings to choose a voice" | yes | yes | yes |
| `/goal` | "set or view the goal for a long-running task" | yes | yes | yes |
| `/agents` | "open the agent command center" | yes | yes | no |
| `/side` | "start a side conversation" | yes | yes | yes |
| `/btw` | same as `/side` (separate variant, same description) | no | yes | yes |
| `/copy` | "copy the last response or part of it" (hidden on Android) | yes | yes | no |
| `/export` | "export the conversation as markdown" | yes | no | yes |
| `/raw` | "toggle raw scrollback mode for copy-friendly terminal selection" | yes | yes | yes |
| `/tui` | "choose the TUI mode for the next launch" | yes | no | no |
| `/diff` | "show git diff (including untracked files)" | yes | yes | no |
| `/mention` | "mention a file" | yes | yes | no |
| `/status` | "show current session configuration and token usage" | yes | yes | no |
| `/daemon` | "Manage the local background server" | yes | yes | no |
| `/rc` (alias `/remote`) | "manage remote control for the local background server" | yes | yes | yes |
| `/warnings` | "view retained warnings and diagnostic details" | yes | yes | no |
| `/cd` | "change the current working directory" | yes | no | yes |
| `/pwd` (alias `/cwd`) | "show the current working directory" | yes | yes | yes |
| `/usage` | "view account usage or use a usage limit reset" | no | yes | yes |
| `/debug-config` | "show config layers and requirement sources for debugging" | no | yes | no |
| `/title` | "configure which items appear in the terminal title" | yes | yes | yes |
| `/statusline` | "configure which items appear in the status line" | yes | yes | yes |
| `/theme` | "choose a syntax highlighting theme" | yes | no | no |
| `/pets` (alias `/pet`) | "choose or hide the terminal pet" | yes | no | yes |
| `/mcp` | "list MCP tools; /mcp verbose or /mcp login <name> [--environment <id>]" | yes | yes | yes |
| `/apps` | "manage apps" | no | yes | no |
| `/plugins` | "browse plugins" | yes | yes | no |
| `/logout` | "log out of Codex" | yes | no | no |
| `/quit` | "exit Codex" | no | yes | no |
| `/exit` | "exit Codex" | yes | yes | no |
| `/feedback` | "send logs to maintainers or save a ZIP" | yes | yes | no |
| `/rollout` | "print the rollout file path" (debug builds only) | no | yes | no |
| `/ps` | "list background terminals" | yes | yes | no |
| `/stop` (alias `/clean`) | "stop all background terminals" | yes | yes | no |
| `/clear` | "clear the terminal and start a new chat" | yes | no | yes |
| `/test-approval` | "test approval request" (debug builds only) | no | yes | no |
| `/subagents` | "switch between this session's subagents" | yes | yes | no |
| `/debug-m-drop`, `/debug-m-update` | "DO NOT USE" (memory debugging) | no | no | no |

#### Why some commands were not in the walked popup (resolved)

| Command | Gate | Evidence |
|---|---|---|
| `/quit`, `/btw` | Alias entries hidden from the unfiltered list (`ALIAS_COMMANDS`) so each action appears once; they still work typed. | Source `codex-rs/tui/src/bottom_pane/command_popup.rs:19-22` |
| `/daybreak` | Needs `daybreak_command_description` (Daybreak program offered for the account/model) and `Feature::CliDaybreak`. | Source `codex-rs/tui/src/bottom_pane/slash_commands.rs:72-111`, `chatwidget/slash_dispatch.rs:208-236` |
| `/setup-default-sandbox` | `allow_elevate_sandbox`: Windows degraded (non-admin) sandbox only. | Source `codex-rs/tui/src/bottom_pane/slash_commands.rs:72-111`, `slash_command.rs:22-23` |
| `/usage` | `token_activity_command_enabled` (Codex backend / ChatGPT auth). | Source `codex-rs/tui/src/bottom_pane/slash_commands.rs:72-111` |
| `/apps` | `connectors_enabled`. `/plugins`, `/goal`, `/worktree`, `/voice`, `/plan` have the same kind of gate (`plugins_command_enabled`, `goal_command_enabled`, `worktrees_enabled`, `voice_command_enabled`, `collaboration_modes_enabled`); they were enabled in the isolated home. | Source `codex-rs/tui/src/bottom_pane/slash_commands.rs:72-111` |
| `/app`, `/rollout`, `/test-approval`, `/copy` | `is_visible`: `/app` only on macOS and Windows; `/rollout` and `/test-approval` only in debug builds; `/copy` hidden on Android. | Source `codex-rs/tui/src/slash_command.rs:324-333` |
| `/debug-config` | Not resolved: no gate found in `slash_commands.rs`, `command_popup.rs` or `is_visible`, yet it was absent from the walk. | Unverified |
| `/fast` | Not an enum command: a `ServiceTier` item injected after `/model`. | Source `codex-rs/tui/src/bottom_pane/slash_commands.rs:20-24,119-124` |

Name lookup also accepts `/goooal` (any run of `o` between `g` and `al`) as `/goal`
(`codex-rs/tui/src/bottom_pane/slash_commands.rs:128-133`). Side-conversation filtering hides commands outside the
allow-list (`slash_command.rs:207-225`); typed commands still get an "unavailable" message.

#### Popup behaviour

| Feature | What it does | Evidence |
|---|---|---|
| Open and filter | `/` at the start of the first line opens the popup (8 rows, scrolls with a `↓` marker); filtering is exact-then-prefix, case-insensitive, not fuzzy; fuzzy matching only keeps the popup open. | Observed `10-slash-popup.txt`; Source `codex-rs/tui/src/bottom_pane/command_popup.rs:156-213`, `popup_consts.rs:14` |
| Keys | `↑`/`Ctrl+P`, `↓`/`Ctrl+N` select; `Tab` completes the name (some commands dispatch at once; with no match and a running task `Tab` queues); `Enter` dispatches and clears the draft (`/fork`, `/review` keep it for validation); `Esc` closes until the token is edited. A completed `/name ` becomes an atomic element. | Source `codex-rs/tui/src/bottom_pane/chat_composer/slash_input.rs:252-431` |
| Inline arguments | `/name args` for the commands marked Args; finite first arguments get a prefix-filtered menu (`/raw on\|off`, `/usage daily\|weekly\|cumulative`, `/goal clear\|edit\|pause\|resume`, `/voice settings\|mute\|stop`). | Source `codex-rs/tui/src/bottom_pane/chat_composer/slash_argument.rs:31-66` |
| Disabled while busy | Commands with Busy = no print "'/x' is disabled while a task is in progress." | Source `codex-rs/tui/src/bottom_pane/chat_composer.rs:3578-3593` |
| No user prompt files | The popup item type has only `Builtin` and `ServiceTier`; saved prompts are the ten numbered presets (§2.3). | Source `codex-rs/tui/src/bottom_pane/command_popup.rs:28-33` |

#### What the commands open or do

| Group | Commands | Behaviour | Evidence |
|---|---|---|---|
| Bottom-pane pickers | `/model`, `/permissions`, `/theme`, `/statusline`, `/title`, `/experimental`, `/keymap`, `/config`, `/review`, `/tui`, `/resume`, `/worktree`, `/mcp`, `/pets`, `/skills`, `/hooks`, `/plugins`, `/memories`, `/usage`, `/feedback`, `/rc`, `/daemon`, `/approve`, `/presets` | Open a list or form that replaces the composer; each has its own key hints. `/config` is a searchable settings catalogue (Theme, Effects, Notifications, Mouse scroll speed, Model providers, Copy on select, ...). | Observed `12`-`14`, `32`, `33`, `39`, `40`; Source `codex-rs/tui/src/config_panel/mod.rs:275-463` |
| Info cells | `/status`, `/pwd`, `/ps`, `/debug-config`, `/mcp` (inventory), `/goal` (bare) | Insert a card/list into the transcript (`/status` echoes the command first). | Observed `15-status-card.txt`; Source `codex-rs/tui/src/chatwidget/slash_dispatch.rs:544-599` |
| Pagers / alt-screen | `/diff` (`D I F F` pager over `git diff --color` plus untracked files), transcript overlay, resume transcript preview | Static pager with scrolling and find. | Source `codex-rs/tui/src/chatwidget/slash_dispatch.rs:501-525`, `get_git_diff.rs:51-111` |
| Turn-starting | `/review`, `/init` (bundled prompt creating AGENTS.md), `/compact`, `/recap`, `/plan <text>`, `/goal <objective>`, `/side <question>` | Submit a protocol request or prompt (`/plan <text>` switches mode and submits in one step). | Source `codex-rs/tui/src/chatwidget/slash_dispatch.rs:87-105,331-363,986-1136` |
| Session verbs | `/new`, `/clear`, `/fork`, `/rename`, `/archive`, `/delete`, `/resume`, `/cd`, `/export`, `/copy`, `/exit` | See §2.10; `/archive` and `/delete` confirm first; `/cd` is implemented as a fork or fresh thread in the new directory. | Source `codex-rs/tui/src/chatwidget/slash_dispatch.rs:244-317,559-570`, `app/working_directory.rs:1-2,452-471` |
| Settings toggles | `/vim`, `/raw`, `/ide`, `/fast`, `/voice` | Flip a setting in place and show a notice. | Source `codex-rs/tui/src/chatwidget/slash_dispatch.rs:422,496-499,576-578` |

Craft notes: a slash command is client UI over a protocol request in almost every case; the gating model ("this command is
offered when the account/model/platform supports it") needs a capability list from the daemon rather than hard-coded
client flags.

### 2.5 Keybindings (complete default keymap)

Mechanism, then one table per context. Defaults are in `codex-rs/tui/src/keymap.rs:1884-2250` (`built_in_defaults()`); the
config grammar is in `codex-rs/config/src/tui_keymap.rs`. The `?` sheet content observed hands-on
(`08-shortcuts-overlay.txt`) matches the runtime-built groups (Compose / Session / Transcript).

#### Mechanism and remapping

| Topic | Finding | Evidence |
|---|---|---|
| Contexts | `global` (app), `chat`, `composer`, `editor`, `vim_normal`, `vim_operator`, `vim_text_object`, `vim_search`, `pager`, `list`, `agents`, `approval`, plus chord/leader table. Config path `tui.keymap.<context>.<action>`. | Source `codex-rs/tui/src/keymap.rs:87-102`, `config/src/types.rs:1084-1089` |
| Precedence | context binding, then `tui.keymap.global` (only `composer.submit`, `queue`, `toggle_shortcuts` fall back), then the default. An explicit empty list unbinds with no fallback. | Source `codex-rs/tui/src/keymap.rs:1-19,3004-3040` |
| Value grammar | A string, a list, or a two-stroke chord `"ctrl-x ctrl-t"`; modifiers `ctrl alt shift super` (aliases `control`, `option`, `cmd`) joined by `-`; keys: one printable ASCII char, `enter tab backspace esc delete`, arrows, `home end page-up page-down space minus`, `f1`-`f24`. `"leader c"` binds leader + key. | Source `codex-rs/config/src/tui_keymap.rs:29-33,626-800` |
| Leader | Default `ctrl-x` (config `global.leader`); must be a single non-text key and not `ctrl-z` on Unix; the default yields if `ctrl-x` is used elsewhere. Chords expire after 1 s; a hint HUD appears after 350 ms; `esc` or the leader again cancels. | Source `codex-rs/tui/src/keymap/leader.rs:1-73`, `keymap/chords.rs:1-8,31-32` |
| Validation | Duplicate keys in one context, shadowing across scopes, reserved fixed keys, printable keys for text-input-conflicting actions and `ctrl-z` for pane/voice/undo actions are rejected with errors; defaults added in later releases are silently dropped when the user already uses that key. | Source `codex-rs/tui/src/keymap.rs:732-773,2251-3002` |
| `/keymap` | Guided remap: pick an action, pick replace/add/remove/leader/chord, capture the key; a conflict screen "Shortcut Conflict"; tabs All / common / "Customized (n)" / "Unbound (n)" / groups; "Inspect keypresses" shows the detected key, raw event and the actions it maps to. `global.choose_cloud_environment`, `global.select_transcript` and `agents.toggle_pin` are config-only; `global.open_warnings` (`F2`) is not remappable. | Source `codex-rs/tui/src/keymap_setup.rs:1-18,175-441`, `keymap_setup/picker.rs:92-335`, `keymap_setup/debug.rs:25-113` |
| Labels | macOS `⌃ ⇧ ⌥ ⌘`; Linux `^`, `shift`, `alt`, `super`; Windows `ctrl`, `shift`, `alt`, `super`. `ctrl-j` also matches raw LF; on Windows `ctrl+alt` is AltGr. | Source `codex-rs/tui/src/key_hint.rs:25-56,304-314` |
| Terminal dependence | Without enhanced key reporting (Unix) `alt+char` in Vim insert is treated as Esc + char; Shift+Enter needs the kitty protocol (Windows Terminal CSI-u decoded separately). | Source `codex-rs/tui/src/app/input.rs:41-67`, `tui/windows_key_sequence.rs:1-7` |
| Held-key guard | After a view transition the activating key is ignored while held (reported repeats, or a 1 s window). | Source `codex-rs/tui/src/activation_key_guard.rs:1-73` |

#### Global (`tui.keymap.global`) and chat

| Action | Default | Effect | Evidence |
|---|---|---|---|
| `open_transcript` | `Ctrl+T` | Detailed transcript overlay (also closes it) | Observed; Source `keymap.rs:1923` |
| `find_transcript` | `F3` | Find in the full transcript | Observed `27-transcript-find.txt`; Source `keymap.rs:1924` |
| `focus_activity` | `F4` | Inspect activity groups | Observed `22-inspect-activity-f4.txt`; Source `keymap.rs:1926` |
| `open_warnings` | `F2` | Retained warnings viewer (not remappable) | Observed `09-warnings-f2.txt`; Source `keymap.rs:1927` |
| `open_external_editor` | `Ctrl+G` | Edit draft externally | Source `keymap.rs:1928` |
| `copy` | `Ctrl+O` | Copy the last agent response | Source `keymap.rs:1929` |
| `clear_terminal` | `Ctrl+L` | Clear the terminal UI | Source `keymap.rs:1930` |
| `toggle_raw_output` | `Alt+R` | Raw scrollback mode | Source `keymap.rs:1933` |
| `toggle_side_conversation` | `Ctrl+/` (also `Ctrl+7`) | Switch side conversation and parent | Source `keymap.rs:1934` |
| `toggle_vim_mode`, `toggle_fast_mode`, `open_agents` | unbound | | Source `keymap.rs:1922,1931-1932` |
| `select_transcript` | leader `[` | Transcript keyboard selection mode | Source `keymap/chords/leader_defaults.rs:35` |
| Leader chords (workspace sessions) | `Ctrl+X` then `c` focus composer, `s` focus side pane, `t` sidebar tabs, `-` hide pane, `w` close tab, `←/h` `→/l` focus pane, `z` zoom, `r` resize, `H`/`L` move divider, `=` equalise, `,` `.` minimise/maximise, `Tab`/`j`/`↓` and `Shift+Tab`/`k`/`↑` tab down/up, `b` change host, `e` choose cloud environment, `v` mark markdown (select mode); `p` presets (always) | | Source `keymap/chords/leader_defaults.rs:33-61` |
| `chat.interrupt_turn` | `Esc` | Interrupt the active turn | Observed (hint row); Source `keymap.rs:1942` |
| `chat.decrease/increase_reasoning_effort` | `Alt+,` / `Shift+↓`; `Alt+.` / `Shift+↑` | Step reasoning effort | Observed; Source `keymap.rs:1943-1950` |
| `chat.previous/next_permission_mode` | unbound | Cycle Read Only / Ask / Approve for me | Source `keymap.rs:1951-1952` |
| `chat.edit_queued_message`, `prompt_stack_back` | `Shift+←`, `Alt+↑`; `Shift+→`, `Alt+↓` | Edit queued message / move back through pending questions | Source `keymap.rs:1953-1954` |
| `chat.skip_question` | `Ctrl+]` | Skip the focused async question | Source `keymap.rs:1955` |
| `chat.toggle_voice`, `toggle_voice_mute` | `F8`, `F9` | Voice call | Source `keymap.rs:1939-1940` |

#### Composer and editor

| Action | Default | Evidence |
|---|---|---|
| `composer.submit` / `queue` | `Enter` / `Tab` | `keymap.rs:1958-1959` |
| `composer.toggle_shortcuts` | `?` (empty draft only) | `keymap.rs:1960-1963` |
| `composer.history_search_previous` / `next` | `Ctrl+R` / `Ctrl+S` | `keymap.rs:1964-1965` |
| `composer.undo` / `redo` | `Alt+Z`, `F7` / `Alt+Shift+Z`, `Shift+F7` (Windows `Ctrl+Z`; macOS adds `Cmd+Z`) | `keymap.rs:1885-1901` |
| `editor.insert_newline` | `Ctrl+J`, `Ctrl+M`, `Enter`, `Shift+Enter`, `Alt+Enter` | `keymap.rs:1970-1976` |
| `editor.move_left/right/up/down` | `←` `Ctrl+B`; `→` `Ctrl+F`; `↑` `Ctrl+P`; `↓` `Ctrl+N` | `keymap.rs:1977-1980` |
| `editor.move_word_left/right` | `Alt+B`, `Alt+←`, `Ctrl+←`; `Alt+F`, `Alt+→`, `Ctrl+→` | `keymap.rs:1981-1990` |
| `editor.move_line_start/end` | `Home`, `Ctrl+A`, `Super+←`; `End`, `Ctrl+E`, `Super+→` | `keymap.rs:1991-2000` |
| `editor.delete_backward/forward` | `Backspace`, `Shift+Backspace`, `Ctrl+H`; `Delete`, `Shift+Delete`, `Ctrl+D` | `keymap.rs:2001-2010` |
| `editor.delete_backward_word/forward_word` | `Alt+Backspace`, `Ctrl+Backspace`, `Ctrl+Shift+Backspace`, `Ctrl+W`, `Ctrl+Alt+H`; `Alt+Delete`, `Ctrl+Delete`, `Ctrl+Shift+Delete`, `Alt+D` | `keymap.rs:2011-2032` |
| `editor.kill_line_start/end`, `yank`, `kill_whole_line` | `Ctrl+U`, `Super+Backspace`; `Ctrl+K`; `Ctrl+Y`; unbound | `keymap.rs:2033-2039` |

All `keymap.rs` ranges above are in `codex-rs/tui/src/keymap.rs`.

#### Vim (Normal / operator / text object / search)

| Context | Defaults | Evidence |
|---|---|---|
| `vim_normal` | `i`/`Insert`, `a`, `A`, `I`, `o`, `O`, `R`; `h j k l` + arrows, `w b e 0 $`, `f F t T`, `g g` (chord), `G`; `x r s D C Y p .`; `d y c` start operators; `u` undo, `Ctrl+R` redo; `Esc` cancel operator. `!` on an empty composer enters shell mode (hard-coded). | Source `keymap.rs:2041-2102`, `chat_composer.rs:3679-3697` |
| `vim_operator` | `d`/`y` (linewise `dd`, `yy`), motions `h l k j w b e 0 $ f F t T gg G`, `i`/`a` select text objects, `Esc` cancel | Source `keymap.rs:2104-2131` |
| `vim_text_object` | `w`, `W`, `( ) b`, `[ ]`, `{ } B`, `"`, `'`, backtick, `Esc` | Source `keymap.rs:2132-2158` |
| `vim_search` | `/` forward, `? ` backward, `n`, `N` | Source `keymap/vim_search.rs:15-26` |

#### Pager and transcript overlay, lists, agents, approval

| Context | Defaults | Evidence |
|---|---|---|
| `pager` | `↑`/`k`, `↓`/`j`; page up `PgUp`, `Shift+Space`, `Ctrl+B`; page down `PgDn`, `Space`, `Ctrl+F`; half page `Ctrl+U`/`Ctrl+D`; `Home`/`End`; close `q`, `Ctrl+C`; `Ctrl+T` closes the transcript; find `F3`, `/` | Source `keymap.rs:2159-2181` |
| `list` (all popups, pickers) | up `↑ Ctrl+P Ctrl+K k`; down `↓ Ctrl+N Ctrl+J j`; left `← Ctrl+H`; right `→ Ctrl+L`; page `PgUp/Ctrl+B`, `PgDn/Ctrl+F`; `Home`/`End`; accept `Enter`; cancel `Esc`. Searchable lists do not treat plain-character bindings as navigation. | Source `keymap.rs:2182-2204,395-402` |
| `agents` (command center) | `Shift+↓/J`, `Shift+↑/K` next/previous group; `o` resume; `F3`, `/` search; `n` new; `w` new worktree; `f` fork; `r` rename; `x` stop; `a` archive; `Backspace` delete; `h` hide; `p` pin; `g` cycle grouping; fixed `?` help and `Tab` | Source `keymap.rs:2205-2221`, `app/agent_center/input.rs:70-92` |
| `approval` | `Ctrl+A`/`Ctrl+Shift+A` fullscreen detail; `o` open source thread; `y` approve; `a` approve for session; `p` approve with prefix; `d` deny; `Esc`/`n` decline with guidance; `c` cancel an elicitation | Source `keymap.rs:2222-2238` |

#### Fixed (not remappable) keys

| Key(s) | Effect | Evidence |
|---|---|---|
| `Ctrl+C` | Dismiss a modal/popup; else interrupt cancellable work; else quit immediately | `chatwidget/interaction.rs:674-738` |
| `Ctrl+D` | Quit on an empty composer with no popup; else forward delete | `chatwidget/interaction.rs:740-782` |
| `Ctrl+V`, `Ctrl+Alt+V` (+ `Shift+Insert` Windows) | Paste image | `chatwidget/clipboard.rs:23-57` |
| `Shift+Tab` | Cycle collaboration mode (idle, no popup) | `chatwidget/interaction.rs:352-366` |
| `Esc` Esc | Backtrack: prime, browse, `Enter` confirms | `app/input.rs:734-771` |
| `Left` on an empty composer; `Alt+←`/`Alt+→` (macOS also `Alt+B/F`) | Agents view; previous/next subagent | `bottom_pane/chat_composer/agents_navigation.rs:29-31`, `multi_agents.rs:109-156` |
| `/`, `!`, `@`, `$`, `?` | Start slash command, shell mode, file mention, skill/app mention, shortcut sheet | `keymap.rs:2976-2982` |
| `Ctrl+Space`, `Ctrl+Home`/`Ctrl+End`, `Alt+<`/`Alt+>`, `Alt+Shift+,`/`.` | Transcript selection start; jump to top/latest | `transcript_view/input.rs:59-106,326` |
| Copy keys | `Ctrl+C`, `Super+C`, `Ctrl+Shift+C`, `Ctrl+Insert` copy the transcript selection | `text_selection.rs:68-78` |
| Select mode | `h j k l`, `w b e`, `0 $`, `g G`, `Ctrl+B/F/U/D`, `v`/`Space` mark, `V` lines, `o`, `y`/`Enter` copy, `/` find, `n N`, `q`/`Esc` | `transcript_view/select_mode.rs:196-310` |
| Copy mode (fullscreen `/copy`) | `↑↓/j/k`, `g/G`, `Enter` copy, `Esc` | `transcript_view/copy_mode.rs:69-85` |
| Resume picker | `Ctrl+T` preview, `Ctrl+E` expand, `Ctrl+O` density, `Ctrl+A` archive, `Tab`/`Shift+Tab` toolbar, `←/→` change value, `Esc` clear query or start new, `Ctrl+C` quit | `resume_picker.rs:1633-1850` |
| Question overlay | `↑↓/k/j` option, `Space`, `1`/`2`, `Enter`, `Tab` notes, `←/→/h/l` or `Ctrl+P/N`/`PgUp/PgDn` question, `Esc`, `Ctrl+C` | `bottom_pane/request_user_input/mod.rs:1136-1367` |
| Read-only thread | `Esc` agents overview, `q`/`Ctrl+C` quit, `f` fork, `r` retry, `u` unarchive | `app/input.rs:500-545` |
| Provider-error state | `c` continue, `n` new session, `Esc` resume picker | `app/input.rs:474-499` |
| Onboarding | Up/`k`, Down/`j`, `1`-`4`, `y`/`n`, Enter, Esc, `c` copy link, `q`/`Ctrl+C`/`Ctrl+D` quit, `Ctrl+.` replay logo | `onboarding/keys.rs:1-41` |

Conflicts to note for a multiplexer user: `Ctrl+L` clears, `Ctrl+Z` suspends (also reserved as leader), `Alt+<` chords differ
for Zellij (`Alt+Shift+,`), `Ctrl+/` is also reachable as `Ctrl+7`, and `Shift+Enter` only works with enhanced key
reporting (tmux needs `csi-u`). Esc is overloaded (interrupt, close popup, backtrack, Vim, cancel approval).

### 2.6 Conversation rendering

All rows are **Source** unless stated: no model output was available hands-on.

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| History cell model | Every transcript entry is a `HistoryCell` with separate renderings: main view, compact owned-transcript view, Ctrl+T detailed lines, and raw lines. | Always | Source `codex-rs/tui/src/history_cell/mod.rs:201-370` |
| User message | `› ` (bold dim) then the text, continuation indented two columns; the whole block (plus a blank padded line above and below) gets a fill (white blended 16% on dark, black 2% on light); typed prompts are rendered as Markdown; CSI/control characters stripped; oversized URLs split inside the gutter keeping the OSC 8 target. | Every user message | Observed `17-turn-failed.txt` (glyph); Source `codex-rs/tui/src/history_cell/messages.rs:40-102,262-328,377-396`, `style.rs:103-127` |
| Assistant message | First line `• ` (dim), later lines two-space indent, rendered at `width - 2`. After streaming, the stream cells are replaced by one source-backed cell holding the raw Markdown, re-rendered on resize. | Every assistant message | Source `codex-rs/tui/src/history_cell/messages.rs:538-557,591-617,723-772` |
| Turn separator | Dim `Worked for 1m 05s • 17:45` (no rule line) after the final answer; `<1s` when zero; `Mon d at` prefix for other days. | After the final answer | Observed `18-shell-ls.txt`; Source `codex-rs/tui/src/history_cell/separators.rs:12-19,106-160` |
| Notices | `• info` (+ dim hint); `■ error` (red); `⚠ warning` hidden live but kept for transcript and the footer count; `■ Conversation interrupted - use /feedback if something went wrong`; `✨ Update available! current -> latest` with release notes URL; `↳ Recap:` block. | Events | Observed `16`, `17`; Source `codex-rs/tui/src/history_cell/notices.rs:21-59,96-109,316-368,397-464`, `warnings.rs:1-78` |
| Reasoning | Never in the main scrollback: reasoning drives the live status header (last non-empty summary line, bold stripped; default `Working`) and is stored as a transcript-only cell shown dim italic with `• ` in `Ctrl+T`. Raw reasoning only with `show_raw_agent_reasoning`; `hide_agent_reasoning` exists in config but no reference was found in `codex-rs/tui/src`. | Automatic | Source `codex-rs/tui/src/history_cell/messages.rs:448-498,888-903`, `chatwidget/streaming.rs:16-68,416-479`, `config/src/config_toml.rs:405-412` |
| Markdown elements | `pulldown-cmark` with tables and strikethrough. Headings keep their `#` markers (H1 bold underlined, H2 bold, H3 bold italic, H4-H6 italic); `•` bullets, `{n}.` ordered; task lists `☑ ☐`; blockquote `> ` (green); `---` renders as `———`; raw HTML printed verbatim; footnotes unsupported; image syntax is a no-op. Colours come from the syntax theme's markup scopes. | Automatic; `tui.rendering.lists` | Source `codex-rs/tui/src/markdown_render.rs:137-212,484-506,677-702,792-925,1147-1186` |
| Tables | Borderless grid: bold header, `━` rule under it, `─` between body rows, 2-column gap, 1-column padding; columns classed TokenHeavy / Narrative / Compact and shrunk in that priority (soft floor 16, hard min 3); falls back to key/value records when the grid cannot fit, and to raw pipe rows for header-only tables; ` ```md ` fences holding a table are unwrapped. | `tui.rendering.tables` | Source `codex-rs/tui/src/markdown_render.rs:1549-1812`, `markdown_render/table_key_value.rs:18-35`, `markdown.rs:9-22` |
| Math | `$..$`, `$$..$$`, `\(..\)`, `\[..\]` converted to Unicode layout (fractions, stacked sum/int limits, matrices, `aligned`, `\boxed`); unsupported input restored verbatim; max 4 096 bytes. | `tui.rendering.math` | Source `codex-rs/tui/src/markdown_render/math.rs:1-18,82-107`, `math/render.rs:1-11,81-94` |
| Mermaid | Completed fences become a box-drawing diagram (flowchart, sequence, state, class, ER subsets; 16 nodes, 24 edges, 16 KiB); fallback is a dim notice plus the highlighted source. The renderer self-describes as a prototype. | `tui.rendering.mermaid` | Source `codex-rs/tui/src/markdown_render/mermaid.rs:39-87`, `codex-rs/mermaid/README.md:7-15`, `mermaid/src/lib.rs:20-24` |
| Links | Web links show the label plus ` (url)`; on terminals assumed OSC 8 capable (Ghostty, iTerm2, WezTerm, Kitty, VS Code, Alacritty, Windows Terminal, Konsole, GNOME Terminal, VTE) only the styled label with an OSC 8 hyperlink; tmux, screen, dumb, Apple Terminal, Warp and unknown keep the URL. Local file links keep the label and append ` (path)` relative to the cwd; `:line`, `:line:col`, `#L12C3-L14C9` accepted; `codex://threads/<id>` is handled inside the TUI. Destinations over 8 KiB stay plain text. | Automatic | Source `codex-rs/tui/src/markdown_render/web_links.rs:57-104`, `markdown_render.rs:2361-2431`, `local_links.rs:16-28`, `terminal_hyperlinks.rs:43-44,821-848`, `thread_links.rs:1-10` |
| Assistant directives | `::git-stage/commit/create-branch/push/create-pr` are stripped and parsed as actions; `::code-comment{...}` becomes `- [Pn] title — file:start-end` plus body (review output); `:codex-followup[label]` shows just the label; `codex-file-citation{path=..}` becomes a file link; `::codex-inline-vis{...}` becomes "Open <name> visualization in the browser". | Assistant-authored | Source `codex-rs/tui/src/git_action_directives.rs:59-136`, `markdown_render/inline_directives.rs:22-248`, `inline_visualization.rs:29-33,231-275` |
| Code blocks and highlighting | `syntect` + `two_face` (about 250 languages); only foreground and bold are kept from themes; code is not word-wrapped; highlighting is skipped above 512 KiB, 10 000 lines or any 4 KiB line. Open fences are highlighted append-only while streaming. | Automatic | Source `codex-rs/tui/src/render/highlight.rs:1-28,576-667`, `render/highlight_streaming.rs:1-36`, `markdown_render.rs:2930` |
| Session header and help | See §2.1/§2.2. `permissions: YOLO mode` marker; "model changed:" notice when the server substituted a model. | Automatic | Source `codex-rs/tui/src/history_cell/session.rs:44-50,259-292` |
| Hook cells | Quiet by design: hidden for the first 300 ms, no row for successful silent hooks; `↳ Hook · <message>` on success with a message, `• Hook failed / Blocked by hook / Hook stopped` otherwise. | Feature `hooks` (Stable, on) | Source `codex-rs/tui/src/history_cell/hook_cell.rs:1-40,271-342` |
| Raw mode | `/raw` and `Alt+R` switch every cell to plain copy-friendly lines (diffs rendered at width 10 000). | `/raw` | Source `codex-rs/tui/src/history_cell/mod.rs:102,164-169` |
| Inline images | Decoded local images drawn with Kitty graphics, Kitty local-file (recent iTerm2) or Sixel in the owned transcript only; tmux and Zellij unsupported; MCP image results are text only (`Returned image`). | Viewed/generated image cells | Source `codex-rs/tui/src/transcript_image.rs:1-166`, `pets/image_protocol.rs:119-202`, `history_cell/mcp_result.rs:77-93` |

Craft notes: all client-only; the one protocol dependency is that item types are rich enough to render (command, patch,
MCP, plan, hook, collab, approval-decision items) and that final-message items carry duration and timestamps.

### 2.7 Streaming behaviour

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Newline-gated commits | Deltas are buffered; Markdown source is committed to the renderer only at newline boundaries; the stable region is queued for scrollback, a mutable tail is shown in the active-cell slot; only the last top-level block is re-rendered per delta. | Always | Source `codex-rs/tui/src/markdown_stream.rs:1-9`, `streaming/controller.rs:1-10,150-179`, `streaming/render.rs:1-41` |
| Commit tick and chunking | A commit tick every 8.33 ms (120 FPS cap) drains one queued line per tick (smooth); catch-up drains the whole queue when depth >= 8 lines or the oldest line is >= 120 ms; exit when depth <= 2 and age <= 40 ms held 250 ms; re-entry suppressed 250 ms unless severe (>= 64 lines or >= 300 ms); each delta also runs a catch-up-only tick. History replay drains everything at once. | Automatic | Source `codex-rs/tui/src/streaming/chunking.rs:82-260`, `app.rs:489`, `streaming/commit_tick.rs:29-93` |
| Live partial line | The unterminated last line is previewed (max 8 192 bytes) and never enters scrollback; skipped for pipe, indented, `>` and fence-start lines; unfinished link destinations withheld. | Outside tables and fences | Source `codex-rs/tui/src/streaming/prose_preview.rs:1-80`, `controller.rs:181-203` |
| Table holdback | From a header row onward the table stays in the mutable tail until its block is stable, so new rows can reflow columns. | Agent and plan streams | Source `codex-rs/tui/src/streaming/table_holdback.rs:1-99` |
| Math and mermaid mid-stream | An unfinished display equation is previewed as wrapped source; a mermaid fence stays mutable until closed. | Automatic | Source `codex-rs/tui/src/streaming/controller.rs:23-26,184-197` |
| Resize and finalize | On resize the stream is re-rendered at the new width and the queue rebuilt from the emitted line count; at the end the full source is rendered once and handed to consolidation. | Automatic | Source `codex-rs/tui/src/streaming/controller.rs:28-34,205-223` |
| Status row during streaming | The status row is hidden while lines commit and restored when queues go idle; approval events are deferred until the answer stream finishes. | Automatic | Source `codex-rs/tui/src/chatwidget/streaming.rs:782-851` |
| Reconnect state | `• Reconnecting... 4/5 (3s • esc to interrupt)` with the transport error on a `└` line; five attempts then an error cell. | Stream failure | Observed `16-turn-error.txt`, `17-turn-failed.txt` |
| No per-character animation | Reveal is line-at-a-time only. | — | Source `codex-rs/tui/src/streaming/chunking.rs:1-7` |

Craft notes: Craft receives live deltas through `stream.notify`; Codex's newline gating, holdback and catch-up are pure
client policy over a delta stream and could be copied as is. Persisted items remain the source of truth after
consolidation.

### 2.8 Tool, command, diff and MCP display

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Command cell | `• Running <cmd>` then `• Ran <cmd>` (user shell: `• You ran`); bullet green on exit 0, red otherwise, animated while running; `bash -lc` wrapper stripped and the command highlighted; extra command lines prefixed `  │ ` (max 2). Duration and the `✓`/`✗` result appear only in the Ctrl+T transcript (`$ cmd`, full output, `✓ • 171ms`). | Shell tool call | Observed `18`, `21`, `23-activity-expanded.txt`; Source `codex-rs/tui/src/exec_cell/render.rs:503-619`, `exec_cell/transcript.rs:17-70` |
| Output preview | Model-run commands show only the first 3 screen rows then `+N lines (<ctrl+t> to view transcript)` (a partly shown logical line counts as hidden; lines bounded to 16 KiB). User shell commands get up to 50 screen rows with middle truncation `… +N lines`: the 60-line hands-on output showed 24 head, `… +11 lines (^t to view transcript)`, 25 tail. Empty output is `(no output)`. | Automatic | Observed `21-shell-folded-tail.txt`; Source `codex-rs/tui/src/tool_output.rs:1-36,113-128`, `exec_cell/render.rs:43-44,194-201,625-677` |
| Exploring group | Consecutive read/list/search commands merge into one cell `Exploring` / `Explored` with rows `Read a, b`, `List path`, `Search q in path`; the group stays open across adjacent exploring calls even after a failure; non-zero exit appended in red. Reasoning between them is kept inside the group. | Automatic | Source `codex-rs/tui/src/exec_cell/model.rs:182-263`, `exec_cell/render.rs:213-220,362-496` |
| Live output | Output deltas append to the active cell; everything is kept to 1 MiB, then first and last 50 lines. An interrupted command is marked failed (exit 1) and flushed. | While running | Source `codex-rs/tui/src/exec_cell/live_output.rs:5-28`, `chatwidget/command_lifecycle.rs:59-78`, `chatwidget.rs:1499-1516` |
| Compact rows (owned transcript) | One clipped header (`Ran`, `Running`, `Exited (status N)`, `Background output`) plus the last 3 output lines; cells report whether hidden detail exists so `F4` can expand them in place. `tui.collapse_turn_details` summarises a completed turn ("Ran N commands", "Explored files · ran N commands"). | Fullscreen transcript | Observed `22-inspect-activity-f4.txt`; Source `codex-rs/tui/src/exec_cell/compact.rs:20-131`, `transcript_view/turn_details.rs:139-143` |
| Patch (apply_patch) cell | `• Edited path (+N -M)` or `• Edited N files (+N -M)` with `  └ path (+N -M)` per file, right-aligned line-number gutter, `+`/`-` signs, `⋮` between hunks, tabs as 4 spaces, syntax highlighting by file extension, renames `old → new`, hard wrap with a blank gutter on continuation rows. Dark fills `#213A2B` / `#4A221D`, light `#dafbe1` / `#ffebe9`, 16-colour terminals foreground-only; theme `markup.inserted/deleted` backgrounds override. Failure: `✘ Failed to apply patch` plus 5 head + 5 tail stderr lines. | Patch result | Source `codex-rs/tui/src/diff_render.rs:57-79,432-516,660-688,884-953,1176-1199`, `history_cell/patches.rs:126-177` |
| `/diff` | Pager `D I F F` over `git diff --color` plus `--no-index` diffs for untracked files; hooks disabled, textconv/ext-diff off, 30 s per-command timeout; "No changes detected.". It does not use the patch renderer. | `/diff` | Source `codex-rs/tui/src/get_git_diff.rs:18-111`, `chatwidget/slash_dispatch.rs:501-525` |
| MCP call | `• Calling` / `• Called` + `server.tool(json-args)`; the invocation wraps under `  └ ` when too long; result blocks share one 3-row preview; `Error: <message>` dim; non-text content summarised (`Returned image`, `<audio content>`, `embedded resource: uri`). | MCP tool | Source `codex-rs/tui/src/history_cell/mcp.rs:127-301`, `mcp_result.rs:77-93` |
| Dynamic tool, computer use | `• Calling/Called/Failed/Interrupted <ns.tool> · Nms` with a 3-line output tail; computer-use calls grouped as `Used computer · N actions · N failed`. | Dynamic tools | Source `codex-rs/tui/src/history_cell/dynamic.rs:139-241`, `computer_activity.rs:181-237` |
| Web search, images | `• Searching the web` / `Searched the web for q` / `Opened url`; `• Viewed image <name>`; `• Generated Image:` with `Saved to: file://`; image tool feature on by default. | Tools | Source `codex-rs/tui/src/history_cell/search.rs:83-162`, `patches.rs:189-304` |
| Background terminals | `Interacted with \`cmd\`, sent \`input\`` / `Waited for \`cmd\``; footer "N background terminal(s) running · /ps to view · /stop to close"; `/ps` lists up to 16 with 80-grapheme snippets and recent output; `/stop` stops all. | `/ps`, `/stop` | Source `codex-rs/tui/src/exec_cell/render.rs:82-110`, `history_cell/exec.rs:147-274`, `bottom_pane/unified_exec_footer.rs:45-66` |
| Subagent (collab) cells | `• Spawned <agent> [role] (model effort)`, `Sent input to`, `Waiting for`, `Finished waiting`, `Closed`, `Resumed`; status `Pending init / Running / Interrupted / Completed - <preview> / Error / Shutdown`; previews capped at 160/160/240 graphemes. | Multi-agent tools | Source `codex-rs/tui/src/multi_agents.rs:33-35,320-673` |
| Unsupported | Dynamic tool-call requests from the server show "Not available in TUI yet." | — | Source `codex-rs/tui/src/chatwidget/protocol_requests.rs:51-59` |

Craft notes: Craft already persists items with identifiers; the Codex split between main-view preview limits (3 rows),
user-shell limit (50) and transcript detail is a client policy. Per-item expansion (F4) needs only stable item ids.

### 2.9 Approval and sandbox modes

**Approval prompt anatomy** (bottom-pane modal `ApprovalOverlay`; one modal handles `Exec`, `Permissions`, `ApplyPatch` and
`McpElicitation`; `codex-rs/tui/src/bottom_pane/approval_overlay.rs:74-79`). The **first option is highlighted by default**
(`SelectionViewParams::picker()` sets no initial index: `approval_overlay.rs:335-341`,
`list_selection_view.rs:254,318`).

| Request kind | Title and header | Options (key) → decision | Evidence |
|---|---|---|---|
| Shell command | "Would you like to run the following command?" with optional `Thread:`, `Environment:`, `Reason:` (italic), `Permission rule:` and `$ <command>` (bash-highlighted). No cwd line (the request carries none). | "Yes, proceed" (`y`) → Approved; "Yes, and don't ask again for commands that start with `<prefix>`" (`p`) → ApprovedExecpolicyAmendment (dropped when the prefix has a newline); "Yes, and don't ask again for this command in this session" (`a`) → ApprovedForSession; "No, continue without running it" (`d`) → Denied; "No, and tell Codex what to do differently" (`Esc`/`n`) → Abort (agent stops until the next user message). Options come from the server's `available_decisions`; fallbacks in `approval_events.rs:56-111`. | Source `codex-rs/tui/src/bottom_pane/approval_overlay.rs:276-286,728-773,852-959`, `codex-rs/protocol/src/protocol.rs:4615-4647` |
| Terminal stdin | "Would you like to send input to terminal {id}?" with `Input: "<text>"`. | Same options | Source `approval_overlay.rs:269-275,759-761` |
| Network access | "Do you want to approve network access to \"{host}\"?" (command lines hidden) | "Yes, just this once" (`y`); "Yes, and allow this host for this conversation" (`a`); "Yes, and allow this host in the future" (`p`, NetworkPolicyAmendment); "No, and block this host in the future" (`d`); cancel | Source `approval_overlay.rs:277-285,882-946` |
| File change (apply_patch) | "Would you like to make the following edits?" with `Description:` (reason or "Apply proposed file edits") and one `Destination:` line per path. **No inline diff**; `Ctrl+A` opens the fullscreen `P A T C H` view. | "Yes, proceed" (`y`); "Yes, and don't ask again for these files" (`a`); "No, and tell Codex what to do differently" (`Esc`/`n`) | Source `approval_overlay.rs:301-304,1056-1074`, `apply_patch_header.rs:11-73` |
| Extra permissions | "Would you like to grant these permissions?" with the reason and `Permission rule:` such as `network; read ...; write ...; deny read ...` | "Yes, grant these permissions for this turn" (`y`); "Yes, grant for this turn with strict auto review" (`r`); "Yes, grant these permissions for this session" (`a`); "No, continue without permissions" (`d`; Esc removed here) | Source `approval_overlay.rs:297-300,774-801,961-1108` |
| MCP elicitation (fallback) | "{server} needs your approval." with `Server:` and the message | "Yes, provide the requested info" (`y`); "No, but continue without it" (`n`); "Cancel this request" (`Esc`/`c`) | Source `approval_overlay.rs:305-314,803-825,1117-1149` |
| MCP tool-call form | Message-only elicitation tagged as a tool call | "Allow", "Allow for this session", "Always allow" (only when the server advertises persistence), "Cancel" (non-tool variant adds "Deny"); field forms support `Select` and `Text` (optionally secret) | Source `codex-rs/tui/src/bottom_pane/mcp_server_elicitation.rs:216-292,1524-1625` |

**Behaviour around the modal**

| Feature | What it does | Evidence |
|---|---|---|
| Esc / Ctrl+C | The list cancel key is checked before option shortcuts. It sends Cancel (exec, patch, elicitation) or Deny (permissions) for the **current request and then clears the whole queue**. | Source `codex-rs/tui/src/bottom_pane/approval_overlay.rs:522-558,584-587,618-621` |
| Queue | New requests join the open overlay's queue and show one by one; requests resolved elsewhere are removed. | Source `approval_overlay.rs:223-242,514-520,634-644` |
| Typing-idle delay | The modal waits until the composer has been idle for 1 s so stray keystrokes do not answer it; delayed requests show FIFO. | Source `codex-rs/tui/src/bottom_pane/mod.rs:251,810-855,2118-2153` |
| Deferral and signals | Approval events wait while an answer stream is being written; the terminal title becomes `[ ! ] Action Required`, OSC 7501 state `blocked`, a desktop notification is sent. | Source `chatwidget/streaming.rs:828-851`, `approval_overlay.rs:126-136`, `chatwidget/tool_requests.rs:284-339` |
| Footer and origin | "{Enter} to confirm / {Esc} to cancel", plus "{o} to open thread" for requests raised by another agent thread. | Source `approval_overlay.rs:673-697,574-582` |
| Decision trace | `✔ You approved codex to run <cmd> this time` / `... every time this session` / `... to always run commands that start with <prefix>`; `✗ You did not approve ...`; `✗ You canceled the request to run ...`; network and permission variants; **patch and elicitation decisions leave no trace line**. Snippet is the first line, max 80 graphemes. | Source `codex-rs/tui/src/history_cell/approvals.rs:6-265`, `approval_overlay.rs:390-512` |
| Auto-review ("Approve for me") | A guardian subagent (`approvals_reviewer = auto_review`) decides escalated requests; status "Reviewing approval request(s)"; approval is silent; denial writes `✗ Request denied for codex to run <cmd>`; timeout (`auto_review.timeout_ms` default 90 000) writes `✗ Review timed out before codex could run <cmd>`; decisions are attributed to "Auto-reviewer". `/approve` re-authorises one retry of a recent denial (up to 10 kept; the retry is still reviewed). | Source `codex-rs/tui/src/chatwidget/tool_requests.rs:99-253`, `history_cell/approvals.rs:171-344`, `auto_review_denials.rs:7-37`, `config/src/config_toml.rs:601-611` |
| `request_user_input` | A question overlay for the model: pick one option and/or add notes; header "Question i/N (k unanswered)"; "None of the above" when `is_other`; secret answers masked; "Submit with unanswered questions?"; non-blocking requests auto-resolve with an empty answer after 60 s hidden + 60 s visible countdown; allowed in Plan mode only by default; trace `• Questions k/N answered`. A second inline "async questions" surface never steals focus (`Ctrl+]` skips). | Source `codex-rs/tui/src/bottom_pane/request_user_input/mod.rs:1-8,270-324,971-979,1203-1378`, `history_cell/request_user_input.rs:33-124`, `protocol/src/config_types.rs:700-702` |

**Policies, sandbox, permissions**

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Approval policy | `on-request` (default), `never`, `granular` (per category: sandbox, rules, skill, request_permissions, mcp_elicitations), `untrusted` (derived from project trust only; an explicit config value is an error); `on-failure` is a serde alias of `on-request`. `-a` accepts only `on-request` and `never`. Trusted project gives `on-request`, untrusted gives `untrusted`. | `approval_policy`, `-a` | Source `codex-rs/protocol/src/protocol.rs:1205-1246`, `core/src/config/mod.rs:4126-4144`, `utils/cli/src/approval_mode_cli_arg.rs:7-25` |
| Sandbox modes | `read-only` (default), `workspace-write` (`writable_roots`, `network_access`, `exclude_tmpdir_env_var`, `exclude_slash_tmp`), `danger-full-access`, plus `external-sandbox`; named permission profiles via `default_permissions` / `[permissions]` (built-ins start with `:`). | `-s`, `sandbox_mode` | Source `codex-rs/protocol/src/config_types.rs:104-114`, `protocol.rs:1292-1340`, `config/src/config_toml.rs:244-254` |
| No `--full-auto` | Replaced by `--approve-for-me` (alias `--not-so-yolo`): auto-review reviewer + `on-request` + `workspace-write`; `--yolo` is `--dangerously-bypass-approvals-and-sandbox` (`never` + full access). Both conflict with `-a`/`-s`. | Flags | Source `codex-rs/utils/cli/src/shared_options.rs:38-93`, `tui/src/cli.rs:148-153` |
| `/permissions` | "Update Model Permissions": rows "Ask for approval", "Approve for me" (if `guardian_approval`), "Full Access", "Read Only", then custom profiles; disabled rows show the managed-requirement reason; selecting Full Access first shows "Enable full access?" with only "Yes, continue anyway" / "Cancel" (no "don't ask again": `notices.hide_full_access_warning` exists but is unused in the TUI). Applies a turn-context override and prints "Permissions updated to {label}". Inline `/permissions <profile-id> [--approval-policy=..] [--reviewer=..]`. | `/permissions` | Observed `14-permissions-popup.txt`; Source `codex-rs/tui/src/chatwidget/permissions_menu.rs:148-255`, `permission_popups.rs:19-516`, `permission_discovery.rs:33-62` |
| Mode cycling | `chat.next/previous_permission_mode` cycle Read Only / Ask / Approve for me (never Full Access); unbound by default. | Keymap | Source `codex-rs/tui/src/chatwidget/permission_shortcuts.rs:6-146` |
| Mode display | Optional status-line items `permissions` and `approval-mode`; `/status` shows `Permissions: Workspace (Ask for approval)`; header marks YOLO. | `/statusline`, `/status` | Observed `15-status-card.txt`; Source `codex-rs/tui/src/chatwidget/status_surfaces.rs:1255-1296` |
| Execpolicy | `p` appends `prefix_rule(pattern=.., decision="allow")`; rule decisions `allow`, `prompt`, `prompt-user`, `forbidden`; `codex execpolicy check`, `codex sandbox`. | Approval option | Source `codex-rs/execpolicy/src/amend.rs:65-79`, `decision.rs:9-19`, `cli/src/main.rs:199-206` |
| Resume keeps permissions | Saved approval policy, reviewer, profile and workspace roots are kept unless flags override. | Resume | Source `codex-rs/tui/src/resume_permissions.rs:8-44` |
| Platform sandboxes | Windows: enable prompt ("Set up default sandbox (requires Administrator permissions)" / "Use non-admin sandbox (higher risk if prompt injected)"), `/setup-default-sandbox`; Linux: bubblewrap startup warning. | Platform | Source `codex-rs/tui/src/chatwidget/windows_sandbox_prompts.rs:16-308`, `app/startup_prompts.rs:103-114` |
| Cyber models | "Cyber models default to \"Approve for me\" for safety reasons." | Automatic | Source `codex-rs/tui/src/app/event_dispatch.rs:3100-3104` (Unverified: range counted, not re-grepped) |

Craft design implications for approvals:
- Decision kinds are richer than allow/deny: approve once, approve for session, approve with a persisted rule (command prefix, host, file set), deny-and-continue, deny-and-abort, cancel, timed-out. A Craft approval API with scopes maps to once/session/persistent; "abort until the user speaks" is a separate turn-level outcome.
- The server decides which options exist (`available_decisions`); the client renders them. Craft should do the same so clients stay equivalent.
- Persistent rules need a policy listing/editing capability (execpolicy amendments, network allow/deny) that Craft lacks.
- Esc cancels the current request and clears the queue; a daemon needs a "cancel pending approvals for this turn" operation.
- The 1 s typing-idle delay is client-side but needs the daemon to keep the request pending without timing it out.
- The patch approval carries paths, not diffs; the diff view is a separate fetch. Craft should expose the patch item for the approval.
- Decision attribution (user versus auto-reviewer) belongs in the persisted item.

### 2.10 Sessions, resume, fork, backtrack, transcript

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Resume picker | Full-screen list "Resume a previous session" (or "Fork a previous session"). Toolbar: `Filter: Cwd / Repo / All` (default Cwd unless `--all`), `Status: Active / Archived` (Enter unarchives in Archived), `Sort: Updated / Created`; always type-to-search ("Searching…", "No results for your search", "Search scanned first N sessions; more may exist"); pages of 25, loads more within 5 rows of the end. | `codex resume`, `/resume`, `codex fork` | Observed `35-resume-picker.txt`; Source `codex-rs/tui/src/resume_picker.rs:101-102,144-308,1665-1851` |
| Picker views | Dense (date column + title; default) or comfortable (two rows: title, then age and git branch); `Ctrl+E` expands the row (session name and id, created, updated, directory, branch, first prompt, "Conversation:" preview); `Ctrl+O` toggles density (persisted as `tui.session_picker_view`). | Keys | Observed `36-resume-picker-comfortable.txt`; Source `resume_picker.rs:310-343,1690-1725,3941-3979` |
| Picker transcript preview and archive | `Ctrl+T` opens the selected session's full transcript in the shared pager ("/ T R A N S C R I P T /", `f3` find, `Ctrl+Space` select); `Ctrl+A` archives; `Esc` clears the query, with an empty query starts a new session; `Ctrl+C` quits. | Keys | Observed `37-resume-picker-transcript.txt`; Source `resume_picker.rs:1669-1702,1834-1838` |
| CLI verbs | `codex resume [ID or name] [--last] [--all] [--include-non-interactive]`; `codex fork` (same flags); `archive`, `unarchive`, `delete [--force]` (confirm `Continue? [y/N]`; `--force` needs a UUID); `queue` (message into an existing session); `migrate-rollouts`. Session names resolve through the server (ambiguity: "Multiple sessions match ... use a session UUID"). | Subcommands | Documented (help); Source `codex-rs/cli/src/main.rs:212-234,363-446`, `tui/src/named_session_lookup.rs:22-36` |
| Resume details | Cwd prompt when the session directory differs (§2.1); "This conversation is archived" with "Unarchive and resume/fork"; the reopened session restores transcript, thread title, reasoning level and (unless overridden) saved permissions. First prompt becomes the thread name. | Resume | Observed (resume); Source `codex-rs/tui/src/unarchive_prompt.rs:172-190`, `resume_permissions.rs:8-44` |
| Exit summary | Prints token usage line, then `To continue this session, run: codex resume <id>` and for named threads `Or run codex resume and select <name>.`; daemon variant: "Disconnected from this task. Any running work continues." plus a reconnect command. | On exit | Observed `34-exit-summary.txt`; Source `codex-rs/tui/src/app/exit_summary.rs:106-166`, `token_usage.rs:78-103` |
| `/new`, `/clear` | `/new [name]` starts a chat (in a git repo first asks "Use current Git worktree" or "Create new Git worktree"); `/clear [name]` clears the screen and starts a fresh session. | Slash | Source `codex-rs/tui/src/chatwidget/slash_dispatch.rs:244-246,309-311,969-979`, `worktree_picker.rs:20-98` |
| `/fork` | Forks the current thread (history preserved), shows "Fork created. You can continue here."; error "A thread must contain at least one turn before it can be forked." | `/fork [name]` | Source `codex-rs/tui/src/chatwidget/slash_dispatch.rs:315-317,980-985`, `app/event_dispatch.rs:747-870` |
| `/rename`, `/archive`, `/delete` | `/rename` prompts with an auto-generated title suggestion; `/archive` confirms ("stops a running turn"); `/delete` confirms "Also deletes subagents and saved side chats. Cannot be undone." Archived threads open read-only ("Press U to unarchive"). | Slash | Source `codex-rs/tui/src/chatwidget/slash_dispatch.rs:247-308,957-968`, `chatwidget/read_only.rs:13-83` |
| Backtrack (Esc Esc) | First Esc on an idle empty composer shows "esc again to edit previous message"; the second opens a compact transcript with the latest user prompt highlighted (`←→/hl` choose prompts, `↑↓/jk` scroll, `Ctrl+T` details, `Esc` back). **`Enter` sends `thread/revert` with `before_turn_id`: the selected turn and every later turn are removed from the same thread and the prompt returns to the composer. It is not a fork and it does not revert file changes** (protocol doc: "This only changes persisted conversation history. It does not revert local file changes."). Steers and in-progress turns cannot be edited; waits up to 10 s for `ThreadReverted`. | `Esc Esc` | Observed `24-backtrack-preview.txt`; Source `codex-rs/tui/src/app_backtrack.rs:10-190`, `app/event_dispatch.rs:872-1010`, `codex-rs/app-server-protocol/src/protocol/v2/thread.rs:1354-1364` |
| Transcript overlay | `Ctrl+T`: detailed history (commands as `$ cmd` with output and result, reasoning shown dim italic); fullscreen sessions reuse the viewport, inline sessions open an alt-screen pager; two hint rows; "Loading earlier messages…", "Earlier messages available." (older pages of 100 items via `thread/items/list`). | `Ctrl+T` | Observed `23-activity-expanded.txt`; Source `codex-rs/tui/src/app/input.rs:692-712`, `pager_overlay/transcript.rs:1-4,594-617`, `app/history_pagination.rs:21-48` |
| Find | Incremental, case-folded literal search over the full transcript (independent of collapsing), bounded chunks per frame, requests older pages at the oldest loaded entry; footer "Find:", "Searching…", "No more matches". | `F3`, `/` in pagers; `Ctrl+P`/`Ctrl+N` | Observed `27-transcript-find.txt`; Source `codex-rs/tui/src/transcript_view/search.rs:1-26,195-231`, `search_footer.rs:18-63` |
| Select and copy | Mouse drag/double/triple click/Shift+click selection, right-click copy, `Ctrl+Space` keyboard selection, vim-like caret mode via `Ctrl+X [`; `/copy` picker (whole response, per code block, blockquote) or fullscreen copy mode; clipboard goes native first, forwards through tmux, OSC 52 over SSH (100 000-byte cap); "Copy unconfirmed; /export saves chat" when no acknowledgement. | Mouse; `/copy`; `Ctrl+O` | Source `codex-rs/tui/src/transcript_view/input.rs:444-664`, `select_mode.rs:185-311`, `chatwidget/copy_picker.rs:10-116`, `clipboard_copy.rs:1-108` |
| `/export` | "Export conversation": Copy to clipboard or Save to file (default `codex-session-{thread_id}.md`); loads the full history; Markdown only. | `/export [path]` | Source `codex-rs/tui/src/chatwidget/transcript_export.rs:8-66`, `app/transcript_export.rs:32-77` |
| Side conversation | `/side` or `/btw`: a fork for a quick question with hidden developer instructions (history is reference only, avoid mutations and subagents); one at a time; label "Side from main thread · {parent status} · {key} to switch · ctrl+c to close/archive"; `Ctrl+/` toggles with the parent; only 14 commands allowed inside. | `/side [q]`, `Ctrl+/` | Source `codex-rs/tui/src/app/side.rs:1-50,231-288`, `slash_command.rs:206-225` |
| Single-writer UX | A thread open in another client shows "This conversation is open in another app" with `r` retry and `f` fork; composer disabled. | Automatic | Source `codex-rs/tui/src/chatwidget/read_only.rs:19-31`, `app/input.rs:524-539` |
| Rollout storage | `~/.codex/sessions/YYYY/MM/DD/rollout-<timestamp>-<uuid>.jsonl`; archived sessions in a separate directory; `/rollout` prints the path but is debug-build only. | n/a | Source `codex-rs/rollout/src/list.rs:427`, `metadata.rs:115-117`, `slash_command.rs:163,329` |
| Recap | `/recap` (and automatic recaps when the terminal was unfocused 30 min, after at least 3 completed turns and 2 turns apart) produces a summary plus "Next:" action (700/200 chars). | `/recap`, `tui.auto_recap` | Source `codex-rs/tui/src/app/recap.rs:34-44,116-120`, `config/src/types.rs:956-959` |

Craft notes: Codex's backtrack is truncate-in-place; Craft already has fork, so "edit previous message" could be fork-from-turn
(non-destructive) with an explicit note about files. History paging (`thread/items/list`, 100) and a transcript search
capability matter for any client that does not hold the whole history.

### 2.11 Context management

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Context meter | Footer "N% context left" (or "<tokens> used"); status-line items `context-remaining`, `context-used`, `context-window-size`, `used-tokens`, `total-input/output-tokens`. Remaining % is computed against `context_window − 12 000` baseline tokens from the last turn's total. | Automatic; `/statusline` | Observed `32-statusline-items.txt`; Source `codex-rs/tui/src/token_usage.rs:9,58-68`, `bottom_pane/footer.rs:929-946` |
| `/status` card | Fields: Server, Model (with reasoning/summary), Model provider, Directory, Permissions, `Agents.md`, Account, Thread name, Collaboration mode, Session, Forked from, Token usage `N total (in + out)`, Context window `N% left (used / window)`, then rate limits (`5h limit`, weekly, credits as 20-segment bars; stale after 15 min). | `/status` | Observed `15-status-card.txt`; Source `codex-rs/tui/src/status/card.rs:428-505,780-894`, `status/rate_limits.rs:24-66` |
| Manual compaction | `/compact` ("summarize conversation to prevent hitting the context limit"); status "Compacting context" / "Making room to continue."; then "Context compacted · {elapsed}". Not available while a task runs. | `/compact` | Source `codex-rs/tui/src/chatwidget/slash_dispatch.rs:335-353`, `chatwidget/compaction.rs:6-56` |
| Automatic compaction | Config `model_auto_compact_token_limit` (+ scope) and fallback prompt/buffer keys exist; the TUI shows the same compaction status; no TUI-side "context low" warning threshold was found. | Config | Source `codex-rs/core/src/config/mod.rs:675-679,1307-1308` |
| AGENTS.md | Walks up from the cwd to the project root (marker `.git` by default; `project_root_markers` configurable; no walk past the root), concatenates every `AGENTS.md` from root down to the cwd (an `AGENTS.override.md` is also recognised), capped by `project_doc_max_bytes` (default 32 KiB), with `project_doc_fallback_filenames`. `/init` submits a bundled prompt that writes a "Repository Guidelines" `AGENTS.md` and does not overwrite one. `/status` shows the `Agents.md` line. | Automatic; `/init` | Observed `15`; Source `codex-rs/core/src/agents_md.rs:1-47`, `config/src/config_toml.rs:76,345-351`, `tui/assets/prompt_for_init_command.md:1-2` |
| IDE context | When on, each outgoing turn fetches the IDE selection and open tabs and prepends "# Context from my IDE setup:" (caps: 40 000 selection chars, 100 tabs, 20 000 tab chars); the hint row shows `IDE context`. | `/ide on\|off\|status` | Source `codex-rs/tui/src/chatwidget/ide_context.rs:34-88`, `ide_context/prompt.rs:7-112` |
| Memories | `/memories`: "Use memories", "Generate memories", "Reset all memories" (confirmation); feature `memories` is Stable but default off. | `/memories` | Source `codex-rs/tui/src/bottom_pane/memories_settings_view.rs:84-140`, `features/src/lib.rs:1505-1510` |
| Mentions as context | `@` file/task mentions and `$` skills/apps attach references (§2.3); `/mention` inserts `@`. | — | Source `codex-rs/tui/src/chatwidget/slash_dispatch.rs:526-528` |
| Rate-limit awareness | Warnings at 50/75/90/95% used and a model-switch nudge at 90%; `/usage` shows analytics. | Automatic | Source `codex-rs/tui/src/chatwidget/rate_limits.rs:15-70` |

Craft notes: manual compaction and an AGENTS.md-aware session status need daemon support; the meter formula (reserve a
12 000-token baseline) is a client choice that needs `context_window` and last-turn usage in the protocol.

### 2.12 Model, reasoning effort, profiles, providers

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Model picker | "Select Model and Effort": cached catalogue first, refreshed from the server; optional first step with `codex-auto-fast/balanced/thorough` presets and "All models"; numbered list, one-line descriptions, `(current)`. | `/model` | Observed `12-model-picker.txt`; Source `codex-rs/tui/src/chatwidget/model_popups.rs:17-237` |
| Reasoning step | "Select Reasoning Level for <model>": levels from the model's supported efforts (labels None, Minimal, Low, Medium, High, Extra high, Max, Ultra, Persistent); default marked; skipped if one choice; "More reasoning…" opens Max/Ultra ("⚠ Consumes usage limits faster"). | After picking a model | Observed `13-model-effort-step.txt`; Source `codex-rs/tui/src/chatwidget/model_popups.rs:516-808` |
| Default versus session | `Enter` saves as default (`model`, `model_reasoning_effort` written to config); `s` applies to this session only. Inline `/model [<model>] [--reasoning=<level>] [--speed=<tier>]` is session-only. | Picker; inline | Observed (hint row); Source `codex-rs/tui/src/chatwidget/session_model_selection.rs:57-104`, `app/model_defaults.rs:22-87`, `model_command.rs:25-183` |
| Reasoning shortcuts | Step down/up through the model's levels without persisting; never steps into Ultra; in Plan mode adjusts the Plan override; Max/Ultra changes play a status-line transition. | `Alt+,` / `Alt+.`, `Shift+↓/↑` | Observed; Source `codex-rs/tui/src/chatwidget/reasoning_shortcuts.rs:55-150` |
| Plan-mode scope | In Plan mode a change asks "Apply to Plan mode override" or "Apply to global default and Plan mode override"; `plan_mode_reasoning_effort` config; mode switch prints "Model changed to ... for Plan mode." | Picker in Plan mode | Observed (notice); Source `codex-rs/tui/src/chatwidget/settings.rs:175-189,767-803`, `model_popups.rs:369-388` |
| Service tiers (`/fast`) | A model's `service_tiers` become dynamic slash commands that toggle the tier and persist `service_tier`; status line shows `fast`. `fast_mode` and `ultrafast_mode` Stable, on. | `/fast`, `chat.toggle_fast_mode` (unbound) | Observed `11`, `17`; Source `codex-rs/tui/src/chatwidget/service_tiers.rs:1-159`, `features/src/lib.rs:2413-2424` |
| Nudges | At 90% usage: "Approaching rate limits" with "Switch to {model}", "Keep current model", "Keep current model (never show again)". Warnings at 50/75/90/95% ("Heads up, you have less than N% of your {limit} limit left. Run /status for a breakdown."). A red warning shows when the OpenAI base URL is overridden. | Automatic | Source `codex-rs/tui/src/chatwidget/rate_limits.rs:15-70,409-632`, `model_popups.rs:81-87` |
| Mid-turn change | The picker opens during a task; cloud sessions say "Accepted for future turns"; the exact application point for local sessions was not traced. | — | Unverified |
| Profiles | `-p <name>` layers `$CODEX_HOME/<name>.config.toml` over the user config; legacy `profile = "x"` is rejected. | `-p/--profile` | Documented (help); Source `codex-rs/cli/src/main.rs:2081-2108`, `core/src/config/mod.rs:3668` |
| Providers | Built-ins `openai`, `amazon-bedrock`, `amazon-bedrock-runtime`, `gcp`, `ollama`, `lmstudio`; `[model_providers.<id>]` with `base_url`, `env_key`, `auth`, `wire_api = "responses"` (only value), headers, retries; `--oss`/`--local-provider` (auto-selects when exactly one local server runs, otherwise a picker). `/config` > Model providers edits them ("Default for new chats"). | Config; flags | Observed (§1.5); Source `codex-rs/model-provider-info/src/lib.rs:86-220`, `tui/src/oss_selection.rs:68-320`, `app/provider.rs:265-343` |
| Auth-free custom provider | `requires_openai_auth = false` skips sign-in. | Config | Observed (§1.5) |

Craft notes: durable model switching with a default-vs-session scope needs a protocol operation (session setting update
with scope); the model catalogue and per-model effort lists need a daemon listing.

### 2.13 Plan and todo display

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Collaboration modes | Only `Plan` and `Default` remain (`code`, `pair_programming`, `execute`, `custom` deserialize to `Default`); presets come from the server's `collaborationMode/list` (2 s timeout); the old feature flag is `Removed` yet the TUI treats modes as always on. | Automatic | Source `codex-rs/protocol/src/config_types.rs:674-698`, `collaboration_modes.rs:70-103`, `features/src/lib.rs:2365-2370` |
| Switching | `Shift+Tab` cycles Plan/Default only when idle and no popup (reserved key); `/plan` switches; `/plan <text>` switches and submits; indicator "Plan mode (shift+tab to cycle)" in magenta (none for Default). | `Shift+Tab`, `/plan` | Observed (hint row, notice); Source `codex-rs/tui/src/chatwidget/interaction.rs:352-366`, `slash_dispatch.rs:87-105,986-1030`, `footer.rs:135-160` |
| What Plan mode changes | A prompt template: non-mutating exploration only, prefer `request_user_input`, final plan inside `<proposed_plan>`; `update_plan` errors in Plan mode; may switch model/effort. | Mode template | Source `codex-rs/collaboration-mode-templates/templates/plan.md:7-108` |
| Proposed plan cell | `• Proposed Plan` header, Markdown body indented 2 on the same shaded fill as user messages, streamed by its own controller then consolidated. | Plan reply | Source `codex-rs/tui/src/history_cell/plans.rs:94-176`, `streaming/controller.rs:745-911` |
| Acceptance prompt | After a Plan-mode turn that produced a plan: "Implement this plan?" with "Yes, implement this plan" (switch to Default, sends "Implement the plan."), "Yes, clear context and implement" (fresh thread; shows context usage), "No, stay in Plan mode". Suppressed with queued follow-ups, open popups or a pending rate-limit prompt. | Automatic at turn end | Source `codex-rs/tui/src/chatwidget/plan_implementation.rs:9-106`, `turn_runtime.rs:248-288` |
| `update_plan` checklist | `• Updated Plan · k/N complete` with `✔` (completed, struck through, dim), `□` (in progress, accent bold; pending dim); also status-line and title item `task-progress` ("Tasks 2/5"). | `update_plan` tool | Source `codex-rs/tui/src/history_cell/plans.rs:235-375`, `chatwidget/status_surfaces.rs:1115-1122` |
| `/goal` | A long-running objective: `/goal <text>` sets it Active (asks "Replace goal?" if one exists), `edit`, `pause`, `resume`, `clear`; statuses active, paused, stalled, usage limited, limited by budget, complete; footer "Pursuing goal (usage)" / "Goal paused (/goal resume)" ...; interrupting a goal turn pauses it; resuming a thread with a paused goal asks "Resume paused goal?"; objective limit 4 000 chars (longer text becomes a goal file); continuation engine is outside the TUI (Unverified). | `/goal` | Source `codex-rs/tui/src/chatwidget/slash_dispatch.rs:1031-1136`, `goal_menu.rs:13-120`, `goal_status.rs:45-104`, `app/thread_goal_actions.rs:54-328`, `goal_files.rs:1-22` |

Craft notes: plan mode needs daemon support (mode that restricts tools and a proposed-plan item); the acceptance prompt is a
client flow over "set mode + submit" and "start fresh session seeded with the plan".

### 2.14 Review mode

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Presets | "Select a review preset": "Review against a base branch (PR Style)" (searchable local branches, subtitle "Current branch: ..."), "Review uncommitted changes", "Review a commit" (searchable, 100 recent commits), "Custom review instructions". Blocked while a turn runs or follow-ups are queued. | `/review`, `/review <instructions>` | Source `codex-rs/tui/src/chatwidget/review_popups.rs:15-158`, `slash_dispatch.rs:147-165,1155-1159` |
| Protocol targets | `UncommittedChanges`, `BaseBranch`, `Commit`, `Custom`. A `review_model` config key picks the reviewer model. | Protocol | Source `codex-rs/protocol/src/protocol.rs:3927-3949`, `config/src/config_toml.rs:183` |
| Banners | `>> Code review started: {hint} <<` ... `<< Code review finished >>`; pre-review token info is restored afterwards. Steering is rejected ("Steer messages aren't supported during /review. Press Ctrl+C now to cancel the review."). | Automatic | Source `codex-rs/tui/src/chatwidget.rs:1337-1363`, `interaction.rs:319-331` |
| Findings | Rendered as assistant Markdown; `::code-comment{...}` directives become `- [Pn] title — file:start-end` plus an indented body. A dedicated findings view was not found. | Automatic | Source `codex-rs/tui/src/git_action_directives.rs:92-136` |
| Headless | `codex review` runs a review non-interactively. | CLI | Documented (help) |

Craft notes: review is a turn kind with a target; Craft needs a "review" turn type or a prompt convention plus a git
diff listing capability.

### 2.15 Subagents, background tasks, cloud tasks

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Agent command center | "Agent command center": recent and locally retained sessions across backends, columns Tasks / Status / Updated; filters All, Needs you, Working, Ready, Inactive; grouping by Project / Directory / Status / Model (`g`, persisted `tui.agents_overview_grouping`); keys `o` resume, `/` search, `n` new, `w` new worktree, `f` fork, `r` rename, `x` stop, `a` archive, `Backspace` delete, `h` hide, `p` pin, `?` help; states "Loading tasks…", "No tasks yet", "Reconnecting — agent list is stale". | `/agents`, `codex agents`, `←` on an empty composer | Source `codex-rs/tui/src/app/agents_overview.rs:1-39`, `agent_center/{mod,render,rows,hints}.rs`, `keymap.rs:2205-2221` |
| Subagent switching | `/subagents` picker ("Select an agent to watch. {prev} previous, {next} next."); `Alt+←`/`Alt+→` cycle in first-seen spawn order; labels `{nickname} [{role}]`, primary "Main [default]"; selecting a closed agent replays its saved transcript. | `/subagents` | Source `codex-rs/tui/src/app/agent_navigation.rs:449-460`, `multi_agents.rs:94-160`, `app/session_lifecycle.rs:980-983` |
| Subagent tool-call rows | See §2.8; features `multi_agent` (Deprecated, on) and `multi_agent_v2` (Stable, off). | Automatic | Source `codex-rs/features/src/lib.rs:1711-1722` |
| Delegated messages | `• Sent by Codex from task <thread id>` followed by the body. Approvals raised by another thread offer `o` to open that thread. | Automatic | Source `codex-rs/tui/src/history_cell/delegated_message.rs:13-46` |
| Sidebar | Docked sidebar tabs Chooser / Chat / Document / Subagents ("Side chats N", "Subagents N", "Markdown files"); closing a tab confirms what is lost; document preview limit 1 MiB. | `Ctrl+X` leader chords | Source `codex-rs/tui/src/app/sidebar.rs:28-35`, `sidebar_chooser.rs:689-776`, `app/sidebar_close.rs:88-138` |
| Background terminals | `/ps` and `/stop`; footer counter (§2.8). | Slash | Source `codex-rs/tui/src/history_cell/exec.rs:147-274` |
| Worktrees | `--worktree` runs the session in a managed Git worktree; `/worktree` menu "Continue current conversation" (fork into a new checkout), "Start new conversation", "Browse worktrees" (actions Resume owner thread, Copy working directory, Delete worktree). | `/worktree` | Source `codex-rs/tui/src/chatwidget/worktree_picker.rs:100-377`, `utils/cli/src/shared_options.rs:70-72` |
| Daemon exit choice | With a local daemon, Ctrl+C on an empty composer during a running task opens "Task is still running": "Cancel task", "Run in background" (TUI exits, task continues), "Exit". | `Ctrl+C` | Source `codex-rs/tui/src/app/input.rs:602-670` |
| Cloud tasks | `codex cloud` (EXPERIMENTAL; alias `cloud-tasks`): a separate TUI "Cloud Tasks" (`a` apply, `o` set env, `n` new task, `q` quit, `Tab`/`[ ]` attempts; apply modal "Press Y to apply, P to preflight, N to cancel."); `cloud exec --env <ID> --attempts 1-4 --branch`; subcommands `status`, `list`, `apply`, `diff`. | `codex cloud` | Source `codex-rs/cloud-tasks/src/cli.rs:16-56`, `ui.rs:206-486` |
| Goals | See §2.13. | `/goal` | Source `codex-rs/tui/src/chatwidget/slash_dispatch.rs:1031-1136` |

Craft notes: Craft has a session tree and child agents, so the command center is a client view over a session-list query
with status classes ("needs you" = pending approval or input) that the daemon must derive and push.

### 2.16 MCP, plugins, skills, hooks, presets

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| `/mcp` | "MCP Tools" cell: per-server status, auth status, tools; `verbose` adds command/cwd/env or URL; empty state "No MCP servers configured." with a docs link; a "Loading MCP inventory" spinner. | `/mcp`, `/mcp verbose` | Source `codex-rs/tui/src/history_cell/mcp.rs:445-482,647-830` |
| MCP login | Starts OAuth for a server (`StartMcpLogin`); needs an active session; completion arrives as an event. | `/mcp login <name> [--environment <id>]` | Source `codex-rs/tui/src/chatwidget/slash_dispatch.rs:879-925` |
| MCP startup | Status "Booting MCP server: <name>" or "Starting MCP servers (done/total)"; failures become retained warnings; `mcp_lazy_stdio_startup` Stable, on. Config keys `mcp_servers`, `mcp_oauth_credentials_store` (`auto`/`file`/`keyring`), `mcp_oauth_callback_port/url`. | Automatic | Source `codex-rs/tui/src/chatwidget/mcp_startup.rs:207-232`, `config/src/config_toml.rs:310-338` |
| MCP elicitation and approvals | See §2.9. | Automatic | Source `codex-rs/tui/src/bottom_pane/mcp_server_elicitation.rs:216-292` |
| CLI | `codex mcp` (add/list/get/remove/login), `codex plugin`. | Subcommands | Documented (help) |
| Plugins | `/plugins` browser with marketplace tabs (OpenAI Curated, Workspace, Shared with me, Shared with me (link), Local); install/uninstall progress; add/remove/upgrade marketplaces ("Examples: owner/repo, git URL, ./marketplace"); post-install "App setup n/total". Feature `plugins` Stable, on. | `/plugins` | Source `codex-rs/tui/src/chatwidget/plugins.rs:288-1004`, `plugin_catalog.rs:526-548` |
| Apps / connectors | `/apps` searchable directory ("Installed", "Can be installed"), per-app link view (Install/Manage on ChatGPT, Enable/Disable); `$` inserts installed apps. | `/apps`, `$` | Source `codex-rs/tui/src/chatwidget/slash_dispatch.rs:612-614`, `connector_mentions.rs:1-12` |
| Skills | `/skills` menu ("List skills", "Enable/Disable Skills" with search; saved automatically); `$skill` popup; skill scopes User, Repo, System, Admin; built-in skills (Image Gen, OpenAI Docs, Review Agent, Skill Creator, Skill Installer) appear in `@`; an invalid `SKILL.md` becomes a startup warning with the file path and YAML error. | `/skills`, `$` | Observed `09-warnings-f2.txt`, `28-at-mention-popup.txt`; Source `codex-rs/tui/src/chatwidget/skills.rs:34-64`, `bottom_pane/skills_toggle_view.rs:37-71`, `protocol/src/protocol.rs:4347-4352` |
| Hooks | `/hooks` browser: "Lifecycle hooks from config and enabled plugins", columns Installed / Active / Review, detail rows Matcher, Source, Command or MCP tool or handler, Timeout, Context; trust states Managed, Trusted, "New hook - review required", "Modified since last trusted - review required"; events `PreToolUse`, `PermissionRequest`, `PostToolUse`, `PreCompact`, `PostCompact`, `PreModelRequest`, `PostModelRequest`, `SessionStart`, `SessionEnd`, `UserPromptSubmit`, `SubagentStart`, `SubagentStop`, `Stop`, `Interrupt`; handler types `command`, `mcp_tool`, `prompt`, `agent`; startup review prompt (§2.1); `--dangerously-bypass-hook-trust`. | `/hooks` | Source `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:551-706`, `protocol/src/protocol.rs:1842-1900`, `protocol/src/hooks.rs:9-188`, `config/src/hook_config.rs:14-38` |
| Presets | Ten numbered saved prompts or slash commands (§2.3). | `/presets`, `Ctrl+X p` | Source `codex-rs/tui/src/chatwidget/quick_dials.rs:1-601` |
| Custom prompts | No user-defined prompt files in the slash popup in this version. | — | Source `codex-rs/tui/src/bottom_pane/command_popup.rs:28-33` |
| `/import` | Imports setup from Claude Code (the source chooser also lists Cursor): instructions, settings, skills, plugins, MCP servers, subagents, hooks, slash commands, memory, and chats of the last 30 days; review screen "Import selected / Customize selection / Cancel". Not exercised (reads the other tool's data). | `/import` | Source `codex-rs/tui/src/external_agent_config_migration/model.rs:42-93`, `source.rs:25-48`, `flow.rs:20-235` |
| Experimental menu | `/experimental` checklist of six user-toggleable features: Analytics plan history, Custom status line (MCP provider), Bundled tools in login shells, Network proxy, System proxy, Prevent sleep while running. | `/experimental` | Observed `40-experimental.txt`; Source `codex-rs/features/src/lib.rs:1156-2472`, `tui/src/experimental_features.rs:1-60` |

Craft notes: an MCP/skills/plugins surface would need daemon listing and toggle operations; hook trust is a daemon-side
policy with a client review UI.

### 2.17 `!` shell passthrough

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Shell mode | A leading `!` becomes a red `!` prompt and "Shell mode" in the hint row; exposing a `!` by deletion does not enter it; the slash popup is suppressed. Esc on an empty shell draft or Backspace at cursor 0 leaves it. | `!` at offset 0 | Observed `18-shell-ls.txt`; Source `codex-rs/tui/src/bottom_pane/chat_composer.rs:3664-3672,3778-3782,4020-4028` |
| Execution | Not sent as a prompt; the TUI sends `RunUserShellCommand`, run by the session in the user's shell with permission profile `Disabled` (no sandbox: "the explicit full-access escape hatch") and a 1 hour timeout. | `!cmd` + Enter | Source `codex-rs/tui/src/chatwidget/input_submission.rs:267-278`, `codex-rs/protocol/src/protocol.rs:966-976`, `core/src/tasks/user_shell.rs:47,211-212` |
| Model visibility | **Yes**: command, exit code, duration and output are written into history as a user-role `<user_shell_command>` item (injected without a new turn if one is active). | Automatic | Source `codex-rs/core/src/context/user_shell_command.rs:32-55`, `tasks/user_shell.rs:431-459` |
| Display | "You ran" cell; output limited to 50 screen rows (head and tail with `… +N lines`) versus 3 rows for model commands. | Automatic | Observed `21-shell-folded-tail.txt`; Source `codex-rs/tui/src/exec_cell/render.rs:44,625-677` |
| Edge cases | Empty `!` shows "Prefix a command with ! to run it locally / Example: !ls"; rejected in Cloud conversations; entries are recorded in history with `!`; queued while a turn runs (§2.3). | Automatic | Source `codex-rs/tui/src/chatwidget/input_submission.rs:38-71`, `app/thread_routing.rs:977-991` |

Craft notes: user shell commands run outside the sandbox but still enter the model context; Craft needs a "user shell
command" request that bypasses the approval broker explicitly and records an item the model can see.

### 2.18 Theming and colours

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Syntax theme picker | "Select Syntax Theme": filter field, list with `(current)`, live preview of a numbered Rust diff beside the list (side panel at 44+ columns, else a 4-line stacked snippet); moving the cursor previews, Esc restores, Enter persists. | `/theme`, `tui.theme` | Observed `39-theme-picker.txt`; Source `codex-rs/tui/src/theme_picker.rs:1-410` |
| Themes | 32 bundled themes (ansi, base16 family, catppuccin, coldark, dracula, github, gruvbox, monokai-extended, nord, one-half, solarized, two-dark, zenburn, ...), six extra model-named themes (ada, babbage, curie, cushman, dali, davinci), and any `.tmTheme` in `$CODEX_HOME/themes/` (listed as "(custom)"). Default: `catppuccin-latte` on a light terminal background, else `catppuccin-mocha`. A missing theme becomes a startup warning. | Config / `/theme` | Source `codex-rs/tui/src/render/highlight.rs:132-216,433-470`, `render/model_themes.rs:7-28` |
| Light/dark detection | OSC 10/11 default colours from the startup probe; a background is light when luma `0.299r+0.587g+0.114b` > 128; fallback colours when the probe fails. | Automatic | Source `codex-rs/tui/src/terminal_palette.rs:105-213`, `color.rs:1-5` |
| Colour depth | TrueColor / Ansi256 / Ansi16 / Unknown from `supports_color`; Windows Terminal promoted to TrueColor unless `FORCE_COLOR`; RGB to nearest xterm colour by Lab distance on 256-colour; terminal default on 16-colour. | Env `FORCE_COLOR`, `WT_SESSION` | Source `codex-rs/tui/src/terminal_palette.rs:6-90`, `color.rs:14-75` |
| Contrast and accent | Informative foregrounds are resolved against their real background to a 4.5 contrast minimum; secondary text is a measured 60% blend instead of the DIM attribute; accent ChatGPT blue (99,168,248), darker on light backgrounds, overridable by theme scope `codex.accent`; per-thread name colours derived from the thread id. | Automatic | Source `codex-rs/tui/src/style/contrast.rs:1-60`, `style.rs:21-30,139-228`, `thread_color.rs:1-60` |
| Style guide | ANSI green for success/additions, red for errors/deletions, magenta for Codex; avoid blue, yellow, black, white. | — | Source `codex-rs/tui/styles.md:1-44` |
| `NO_COLOR` | Not referenced in `codex-rs/tui/src` (grep); only `codex doctor` reports it; any effect would come from the `supports_color` crate. | — | Unverified |

### 2.19 Status line and terminal title customisation

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| `/statusline` editor | "Configure Status Line": searchable checklist, `space` toggle, `←/→` reorder, `Enter` save, `Esc` cancel, live preview under the list; first row "Use theme colors" (`tui.status_line_use_colors`). Items joined with ` · `; the PR number is an underlined hyperlink; wraps across rows or ellipsis-truncates. | `/statusline` | Observed `32-statusline-setup.txt`; Source `codex-rs/tui/src/bottom_pane/status_line_setup.rs:1-412`, `status_line.rs:119-200` |
| Status-line items | 33 (the picker walked hands-on and the source enum agree; a source-pass note that said 31 had miscounted): `model-with-reasoning`, `current-dir`, `thread-name` on by default; others `model`, `reasoning`, `project-name`, `hostname`, `git-branch`, `pull-request-number`, `branch-changes`, `run-state`, `permissions`, `approval-mode`, `context-remaining`, `context-used`, `five-hour-limit`, `weekly-limit`, `codex-version`, `context-window-size`, `used-tokens`, `total-input-tokens`, `total-output-tokens`, `thread-credits`, `estimated-thread-cost`, `thread-id`, `fast-mode`, `daybreak`, `raw-output`, `thread-title`, `workspace-headline`, `task-progress`, `profile`, `provider`. Omission rules: git items outside a repo, limits unless known, tokens when zero, thread id until the thread starts, credits/cost/headline Enterprise only. | `tui.status_line` | Observed `32-statusline-items.txt`; Source `codex-rs/tui/src/bottom_pane/status_line_setup.rs:45-241`, `chatwidget.rs:483` |
| Custom provider | An MCP tool advertising `_meta["openai/ui"].entrypoints[]` with `type: "statusline"` and a `ui://` resource, polled and rendered as a UI tree (state handed over: account, app, config, thread). Experimental, default off (`tui_extensions_statusline`); `tui.status_line_provider = { server, tool }`. | `/statusline` | Source `codex-rs/tui/src/statusline_provider/descriptor.rs:22-67`, `chatwidget/statusline_state.rs:23-40`, `config/src/types.rs:899-916` |
| `/title` editor | Same interaction for the window/tab title, applied live while browsing. 25 items; defaults `activity`, `thread-name`, `project-name`. Idle title e.g. `say hello | sandbox-codex`; `activity` is a braille spinner (10 frames, 100 ms) prefixed during a turn, or `[ ! ] Action Required` blinking with `[ . ]` every 1 s when blocked. `task-progress` shows "Tasks 2/5". | `/title`, `tui.terminal_title` | Observed `33-title-items.txt`; Source `codex-rs/tui/src/bottom_pane/title_setup.rs:24-301`, `chatwidget/status_surfaces.rs:31-43,1048-1122` |
| Title write path | OSC 0 with BEL; control and bidi/invisible characters stripped (Trojan-Source class), whitespace collapsed, 240-character cap; forced to ASCII under GNU Screen; cleared on exit (previous title not restored). | Automatic | Source `codex-rs/tui/src/terminal_title.rs:1-140` |
| Lifecycle status protocols | OSC 7501 `state=idle,working,blocked,done,error` with `kind=permission,question,auth` (skipped on VTE older than 0.54); in direct iTerm2 sessions also OSC 21337 status, indicator colour and detail text. | Automatic | Source `codex-rs/tui/src/terminal_program_status.rs:1-272` |
| Effort transition | On changing to Max or Ultra the status line slides out, the letters `M A X` / `U L T R A` assemble and fade, then the new line fades in (620 + 700 + 360 + 340 + 480 ms); a one-shot composer "ignition" animation (Wave, Aurora or Pulse; 900-1600 ms) plays. | `tui.effects.effort` | Source `codex-rs/tui/src/bottom_pane/effort_status_line.rs:34-45`, `effort_ignition.rs:41-93` |

Craft notes: the item vocabulary is a ready list of session facts for a Craft status line; thread usage, limits and cost
items need daemon data. The MCP-provided status line is an unusual extension idea.

### 2.20 Notifications

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Events | `AgentTurnComplete` (first 200 graphemes of the reply, else "Agent turn complete"), `ExecApprovalRequested`, `EditApprovalRequested` ("Codex wants to edit <file or N files>"), `ElicitationRequested`, `PlanModePrompt`, `AsyncQuestion`. | Automatic | Source `codex-rs/tui/src/chatwidget/notifications.rs:26-131` |
| Filter and condition | `tui.notifications` = `true`/`false` or a list (`agent-turn-complete`, `approval-requested`, `plan-mode-prompt`, `async-question`); `tui.notification_condition` = `unfocused` (default) or `always`; one pending notification per frame, approvals/questions outrank turn-complete. | Config; `/config` "Notify when" | Source `codex-rs/config/src/types.rs:751-793`, `chatwidget/notifications.rs:5-96` |
| Method | `tui.notification_method` = `auto` (default), `osc9`, `osc777`, `bel`. `auto` picks OSC 9 on Ghostty, iTerm2, Kitty, Warp, WezTerm and a bare BEL everywhere else (so VS Code, Windows Terminal, Alacritty and Apple Terminal get a sound/flash with no text). OSC 777 only when set. Ghostty bodies capped at 255 bytes; tmux DCS passthrough. | Config | Source `codex-rs/tui/src/notifications/mod.rs:20-67`, `osc.rs:13-85`, `bel.rs:11-24` |
| Failure handling | One write error disables notifications for the rest of the process. | Automatic | Source `codex-rs/tui/src/tui.rs:1127-1143` |
| Test and external program | `/config` "Test notification" fires after 5 s ignoring the focus filter; top-level `notify = ["prog", "arg"]` spawns a program after each completed turn with a JSON payload (`agent-turn-complete`). | `/config`, `notify` | Source `codex-rs/tui/src/app/config_panel.rs:157`, `core/src/config/mod.rs:806-827`, `hooks/src/legacy_notify.rs:16-45` |

### 2.21 Animations

All gated by `tui.animations` (default true; also ANDed with the OS reduced-motion preference) and per-effect switches
`tui.effects.{starfield,shimmer,welcome,effort,progress,title}`.

| Effect | Timing and behaviour | Reduced-motion fallback | Evidence |
|---|---|---|---|
| Frame scheduler | Redraw requests coalesced, clamped to 120 FPS (8.33 ms). | — | Source `codex-rs/tui/src/tui/frame_rate_limiter.rs:1-31`, `tui.rs:106` |
| Loading spinner | 10 braille frames, 100 ms each. | Static `◌` | Source `codex-rs/tui/src/motion.rs:41-71` |
| Activity bullet | Truecolor: shimmering `•`; otherwise `•`/`◦` blink every 600 ms. | Hidden or static dim `•` | Source `codex-rs/tui/src/motion.rs:73-115` |
| Working-header shimmer | 600 ms delay, then a 1 s sweep every 4 s, band half-width max(10% of width, 3); needs truecolor and known fg/bg; RTL text never shimmered. Status row redraws every 32 ms animated, 1 000 ms clock-only. | Plain dim text | Source `codex-rs/tui/src/summary_shimmer.rs:1-66`, `status_indicator_widget.rs:301-381` |
| Generic shimmer | 2 s sweep, cosine band half-width 5 cells, up to 90% blend; used in login banners and hook status. | DIM/normal/BOLD steps | Source `codex-rs/tui/src/shimmer.rs:21-80` |
| Welcome / empty-state logo | 50 ms frames; spin 10.8 s then settles; focus fade 400 ms to 18% opacity; click replays; lighting adapts to the terminal colours. | Hidden | Source `codex-rs/tui/src/empty_state_animation.rs:32-34`, `empty_state_animation/sequence.rs:5-18` |
| Effort ignition and status-line transition | See §2.19. | Static | Source `codex-rs/tui/src/bottom_pane/effort_ignition.rs:1-93` |
| Composer starfield | Braille "stars" in blank composer cells for a new task with an untouched prompt; 150 ms tick, 15 s idle timeout, 1 s fade. | Off | Source `codex-rs/tui/src/bottom_pane/chat_composer/sparkle.rs:1-39` |
| Title spinner and action-required blink | 100 ms spinner; 1 s blink. | Static | Source `codex-rs/tui/src/chatwidget/status_surfaces.rs:31-43` |
| Streaming commit | 8.33 ms tick, one line per tick (§2.7). | — | Source `codex-rs/tui/src/app.rs:489` |
| Backtrack overlay | 50 ms animation tick. | — | Source `codex-rs/tui/src/app_backtrack.rs:470` |
| Pets | Sprite sheets 8x9 frames of 192x208 px, up to 60 fps; bubbles Running ("Thinking"), Waiting ("Needs input"), Review ("Ready"), Failed ("Blocked"). | Frames stop | Source `codex-rs/tui/src/pets/ambient.rs:41-213`, `pets/catalog.rs:10-74` |

### 2.22 Mouse, scrolling, vim/emacs modes

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Mouse capture policy | `Inherit` (default): capture only when the TUI owns the screen (fullscreen transcript); sequences `?1000h ?1002h ?1003h` plus SGR `?1006h`. When not capturing in the alt screen it enables alternate-scroll `?1007h` so the wheel sends arrow keys. Suppressed when tmux reports mouse off. Hands-on at default settings: tmux mouse flags were 0. | Automatic | Observed (07); Source `codex-rs/tui/src/tui.rs:281-287,701-720,916-930`, `tui/alternate_screen.rs:59-141`, `tui/tmux.rs:1-27` |
| Wheel | One row per event times `tui.mouse_scroll_speed` (default 1.0, fractional remainders accumulate). | Mouse | Source `codex-rs/tui/src/transcript_view/input.rs:444-470`, `config/src/types.rs:995-999` |
| Selection and copy | Drag, double/triple click, Shift+click, auto-copy on release (`tui.copy_on_select = auto\|always\|never`; `auto` off in terminals that forward native copy), `copy_on_select_clear_selection`, right-click copy; click opens links, Ctrl/Super+click explicitly. | Mouse | Source `codex-rs/tui/src/transcript_view/input.rs:472-664`, `config/src/types.rs:1001-1012` |
| Emacs-style and Vim editing | Emacs keys by default; Vim modal editing optional (§2.3, §2.5). Pager and select mode use `hjkl`. | `/vim` | Source `codex-rs/tui/src/keymap.rs:1969-2158` |

### 2.23 Accessibility

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Screen-reader detection | One-time probe (450 ms budget): macOS VoiceOver, Windows `SPI_GETSCREENREADER`/Narrator, Linux AT-SPI or Orca D-Bus. If found and `tui.animations` is unset it writes `tui.animations = false`; it always writes `tui.screen_reader_detection_done = true`. No other behaviour change was found. | Automatic on first run | Observed (isolated `config.toml`); Source `codex-rs/tui/src/screen_reader.rs:1-185` |
| Reduced motion | The OS "reduce motion" preference (macOS, Windows, Linux portal, 250 ms timeout) disables everything under `tui.animations` for the session without changing the config. | OS setting | Source `codex-rs/tui/src/system_motion.rs:1-83` |
| Contrast, sanitisation, clocks | 4.5 contrast minimum; control/bidi characters stripped from titles and status items; host 12/24 h clock format; narrow-width guards that fall back to prefix-only rendering. | Automatic | Source `codex-rs/tui/src/style/contrast.rs:1-33`, `clock_format.rs:1-23`, `width.rs:1-24` |
| Copy-friendly output | `/raw` and `tui.raw_output_mode`; inline mode (`--no-alt-screen`) keeps native selection and scrollback. | `/raw` | Source `codex-rs/tui/src/history_cell/mod.rs:164-169` |
| Gap | No explicit screen-reader-oriented layout (linear output, announcements) was found; the only automatic change is disabling animations. | — | Unverified (negative finding from grep of `screen_reader`) |

### 2.24 Non-interactive and headless modes

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| `codex exec` | Runs one task without the TUI (alias `e`; `exec resume`, `exec review`). **Approval policy defaults to `Never`** in headless mode (rebuilt only for the bypass flag), so nothing can prompt. | `codex exec [PROMPT]` | Documented (help); Source `codex-rs/exec/src/lib.rs:643-646`, `cli/src/main.rs:157-158` |
| Output | Human event processor by default; `--json` prints events as JSONL: `thread.started`, `turn.started`, `turn.completed`, `turn.failed`, `item.started`, `item.updated`, `item.completed`, `error`; `-o/--output-last-message <FILE>`; `--output-schema <FILE>` constrains the final response; `--color`. | Flags | Source `codex-rs/exec/src/cli.rs:83-100`, `exec/src/exec_events.rs:11-35`, `event_processor_with_jsonl_output.rs` |
| Isolation flags | `--ephemeral` (no session files), `--ignore-user-config`, `--ignore-rules` (execpolicy), `--skip-git-repo-check`, `--strict-config`, `--thread-source`, `--remote`/`--remote-auth-token-env` (run against a remote app server). | Flags | Source `codex-rs/exec/src/cli.rs:15-100` |
| `codex review` | Non-interactive review with `--uncommitted`, `--base <BRANCH>`, `--commit <SHA>` (+ `--title`). | CLI | Source `codex-rs/exec/src/cli.rs:323-346`, `cli/src/main.rs:161` |
| `codex apply` | Applies the latest agent diff with `git apply` (alias `a`). | CLI | Documented (help) |
| Remote and server | `--remote ws://|wss://|unix://` for the TUI; `codex app-server` (subcommands daemon, proxy, generate-ts, generate-json-schema); `codex remote-control`; `codex exec-server`; `codex tcp-tunnel`. | CLI | Source `codex-rs/cli/src/main.rs:977-989,649-702` |

Craft notes: a headless client should consume the same item stream; the JSONL event vocabulary (thread/turn/item with
started/updated/completed) is a ready model for a Craft `--json` mode, and "approval Never" in headless shows that
approval-less operation must be an explicit execution mode.

### 2.25 Diagnostics and usage

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| `/status` | See §2.11. | `/status` | Observed `15-status-card.txt` |
| Warnings viewer | "Warnings · 1 of 1 · Startup"; `k` keep and next, `Esc` dismiss and close, `^o` copy, `←/→` previous/next; warnings keep stable identities and are deduplicated across replay. | `F2`, `/warnings` | Observed `09-warnings-f2.txt`; Source `codex-rs/tui/src/history_cell/warnings.rs:1-23`, `app/input.rs:804-808` |
| `/usage` | "Usage — Account usage and resets": "View analytics" (overlay with Usage, Plugins, Credits, Chats, Activity, Skills, Plan, Summary reports; daily/weekly/cumulative views) and "Redeem reset". Needs ChatGPT auth. | `/usage [daily\|weekly\|cumulative]` | Source `codex-rs/tui/src/chatwidget/usage.rs:17-71`, `analytics/sections.rs:11-20` |
| `/debug-config` | Prints the config layer stack (lowest precedence first), requirements (allowed approval policies, sandbox modes, managed hooks, residency, network) and session runtime proxies. | `/debug-config` | Source `codex-rs/tui/src/debug_config.rs:24-376` |
| `/feedback` | Category step (bug, bad result, good result, safety check, other), then a consent step listing the files that would be attached (`codex-logs.log`, rollout, connectivity diagnostics); send or save a ZIP. Never submitted in this study. | `/feedback` | Source `codex-rs/tui/src/bottom_pane/feedback_view.rs:146-317` |
| `codex doctor` | "Diagnose local Codex installation, config, auth, and runtime health"; reports `NO_COLOR`. | CLI | Documented (help); Source `codex-rs/cli/src/doctor.rs:1993-2012` |
| Logs and recording | Log dir `<codex_home>/log` (`log_dir`); opt-in TUI event recording `CODEX_TUI_RECORD_SESSION=1` to `session-<UTC>.jsonl` (mode 0600). | Env | Source `codex-rs/tui/src/session_log.rs:29-119`, `core/src/config/mod.rs:4528` |
| Feature flags | `codex features list/enable/disable`; `--enable/--disable`. | CLI | Documented (help) |

### 2.26 Update flow

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Check | Release builds only; cached in `$CODEX_HOME/version.json` (`latest_version`, `last_checked_at`, `dismissed_version`); refreshed in the background when older than 20 hours, so a new release shows on the **next** launch; sources GitHub `releases/latest` (tag `rust-v*`), Homebrew cask API, npm dist-tag checks; skipped when `check_for_update_on_startup = false`, in source builds and for daemon-managed installs. | Automatic | Observed (`version.json`); Source `codex-rs/tui/src/updates.rs:1-148`, `updates_cache.rs:9-48` |
| Prompt | Full-screen "Update available · current → latest" with release-notes URL: "Update now (runs `<command>`)", "Skip", "Skip until next version" (persists `dismissed_version`). Runs before login and is skipped when a prompt was given on the CLI. Esc/Ctrl+C/Ctrl+D = Skip. | Automatic | Source `codex-rs/tui/src/update_prompt.rs:42-250`, `lib.rs:1213-1237` |
| Commands | npm `npm install -g @openai/codex`, bun, pnpm, Vite+, `brew upgrade --cask codex`, standalone `install.sh` / `install.ps1`, daemon `codex app-server daemon update`; unknown install method: no action. The update runs after the TUI exits. In-transcript notice "✨ Update available!". `codex update` exists. | "Update now"; `codex update` | Documented (help); Source `codex-rs/tui/src/update_action.rs:8-206`, `history_cell/notices.rs:21-59` |

#### Config keys for §2.1-2.2, 2.18-2.26 (`[tui]` and related)

| Key | Type / values | Default | Effect | Evidence |
|---|---|---|---|---|
| `tui.animations` | bool | true | Master animation switch | Source `codex-rs/config/src/types.rs:930-933` |
| `tui.effects.{starfield,shimmer,welcome,effort,progress,title}` | bool | true | Per-effect switches | Source `codex-rs/config/src/tui_effects.rs:7-37` |
| `tui.alternate_screen` | auto/always/never | auto | Alt screen or inline | Source `config/src/types.rs:1020-1026` |
| `tui.fullscreen_transcript` | bool | true | Owned transcript | Source `config/src/types.rs:981-984` |
| `tui.collapse_turn_details` | bool | false | Collapse completed turns | Source `config/src/types.rs:986-988` |
| `tui.raw_output_mode` | bool | false | Start in raw mode | Source `config/src/types.rs:976-979` |
| `tui.rendering.{mermaid,math,tables,lists}` | bool | true | Markdown renderers | Source `config/src/tui_rendering.rs:7-30` |
| `tui.theme` | kebab string | auto | Syntax theme | Source `config/src/types.rs:1052-1057` |
| `tui.status_line`, `tui.status_line_provider`, `tui.status_line_use_colors` | list / `{server, tool}` / bool | defaults / unset / true | Status line | Source `config/src/types.rs:1028-1041` |
| `tui.terminal_title` | list | `activity, thread-name, project-name` | Title | Source `config/src/types.rs:1043-1050` |
| `tui.notifications`, `notification_method`, `notification_condition` | bool or list; auto/osc9/osc777/bel; unfocused/always | true; auto; unfocused | Notifications | Source `config/src/types.rs:753-793` |
| `tui.show_tooltips`, `show_server_version_notice`, `auto_recap` | bool | true | Tips, version notice, recaps | Source `config/src/types.rs:946-959` |
| `tui.disable_paste_burst`, `vim_mode_default`, `question_esc_back` | bool | false, false, true | Composer | Source `config/src/types.rs:961-974` |
| `tui.mouse_scroll_speed`, `copy_on_select`, `copy_on_select_clear_selection`, `right_click_paste` | float; auto/always/never; bool; auto/on/off | 1.0; auto; false; auto | Mouse | Source `config/src/types.rs:995-1018` |
| `tui.sidebar_width_percent` | 1-99 | one third | Sidebar width | Source `config/src/types.rs:990-993` |
| `tui.session_picker_view`, `agents_overview_grouping`, `resume_cwd` | dense/comfortable; project/status/model; current/session | dense; project; prompt | Pickers | Source `config/src/types.rs:1071-1082` |
| `tui.keymap`, `tui.presets`, `tui.pet`, `tui.pet_anchor`, `tui.terminal_resize_reflow_max_rows`, `tui.default_hosts`, `tui.screen_reader_detection_done`, `tui.model_availability_nux` | see §2.5, §2.3 | | Misc | Source `config/src/types.rs:922-1104` |
| `notify`, `history.persistence`, `history.max_bytes`, `check_for_update_on_startup`, `file_opener`, `hide_agent_reasoning`, `show_raw_agent_reasoning`, `log_dir`, `project_doc_max_bytes`, `project_doc_fallback_filenames` | | | Top-level keys touching the TUI | Source `config/src/config_toml.rs:255-558` |
| `notice.*` | bool/map | unset | Acknowledged prompts: `hide_full_access_warning`, `hide_rate_limit_model_nudge`, `model_migrations`, `hide_gov_cloud_guidance`, ... | Source `config/src/types.rs:1131-1155` |

### 2.27 App-server, daemon and IDE integration

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Targets | The TUI connects to an Embedded, Cloud, LocalDaemon (embedded fallback) or Remote app server. | Automatic | Source `codex-rs/tui/src/lib.rs:344-354` |
| Shared daemon | Eligible interactive launches auto-start and attach to a per-home background daemon (`daemon_auto_start`, Stable, on); excluded: WSL DrvFS homes, custom-provider sign-in, CLI config overrides, elevated Windows. `--no-daemon` opts out; incompatible feature settings prompt "Run without daemon this time" / "Restart with these settings (recommended)". | Default; `--no-daemon` | Source `codex-rs/tui/src/daemon_startup.rs:1-117`, `daemon_recovery.rs:113-195` |
| `/daemon` | Menu showing "Running daemon: {version}"; update source "Install latest public stable" / "Use this CLI build"; "Restart background server" with confirmation ("Active or queued work in other chats may be interrupted."). | `/daemon` | Source `codex-rs/tui/src/app/daemon_menu.rs:44-157` |
| Remote control | `/rc` (alias `/remote`): enable/disable remote control of the local daemon and "Add device" (pairing code); needs the daemon and ChatGPT sign-in; 30 s timeout. | `/rc`, `codex remote-control` | Source `codex-rs/tui/src/app/remote_control.rs:1-360` |
| Remote TUI | `--remote ws://host:port`, `wss://`, `unix://PATH` with a bearer token read from an environment variable. | `--remote`, `--remote-auth-token-env` | Documented (help); Source `codex-rs/cli/src/main.rs:977-989` |
| Reconnect | On connection loss retries at 0, 1, 2, 4, then 8 s repeating within a 120 s budget, building a fresh client and rejoining threads by normal resume. UX: status "Reconnecting to server…", queued sends suppressed, "Couldn't confirm whether \"…\" was sent. It hasn't been resent.", failure "Reconnect failed — check the endpoint, then relaunch" with the draft still editable. | Automatic | Source `codex-rs/tui/src/app/reconnect.rs:1-74,321`, `chatwidget/reconnect.rs:41-118` |
| IDE context | Unix socket `<codex_home>/ipc/ipc.sock` (Windows named pipe), client id `codex-tui`, 5 s timeout, 256 MiB frame cap; hint "Open this project in VS Code or Cursor with the Codex extension active." | `/ide` | Source `codex-rs/tui/src/ide_context/ipc.rs:16-30,178-195` |
| Desktop handoff | `/app` opens `codex://threads/{id}` ("Opened this session in the Desktop app."), macOS and Windows only. | `/app`, `codex app` | Source `codex-rs/tui/src/chatwidget/slash_dispatch.rs:321-330`, `app/history_ui.rs:11-524` |
| Multi-backend | Choosing where a new conversation runs (`Ctrl+X b`, `Ctrl+X e`); feature `tui_multi_backend` is under development, off. | Leader | Source `codex-rs/features/src/lib.rs:1184-1189`, `keymap/chords/leader_defaults.rs:34,60` |
| `/cd`, `/pwd` | `/cd` changes the working directory by forking the thread into the new directory (or starting a fresh thread); requires idle, no queued input, no background terminals; not for remote workspaces. | Slash | Source `codex-rs/tui/src/chatwidget/working_directory.rs:7-45`, `app/working_directory.rs:48-646` |

Craft notes: this is the closest architectural match to Craft. The reconnect state machine (backoff schedule, "uncertain
send" message, stale agent list) and the single-writer card are directly reusable client behaviours; the daemon
must give a clear "send acknowledged or not" signal and an ownership/lock indicator per session.

### 2.28 Appendix: CLI subcommands and feature flags that touch the TUI

| Subcommand | Purpose | Evidence |
|---|---|---|
| (none) / `[PROMPT]` | Interactive TUI; flags `-i`, `-m`, `-p`, `-C`, `-a on-request\|never`, `-s`, `--yolo`, `--approve-for-me`, `--add-dir`, `--worktree`, `--oss`, `--local-provider`, `--search` (live web search), `--no-alt-screen`, `--no-daemon`, `--remote`, `-c`, `--enable/--disable`, `--strict-config`, `--dangerously-bypass-hook-trust` | Documented (help); Source `codex-rs/tui/src/cli.rs:69-153`, `utils/cli/src/shared_options.rs:21-93` |
| `exec` (`e`), `review`, `apply` (`a`) | Headless run, headless review, apply the latest diff | Source `codex-rs/cli/src/main.rs:157-210` |
| `resume`, `fork`, `archive`, `unarchive`, `delete`, `queue` | Session verbs (§2.10) | Source `codex-rs/cli/src/main.rs:212-234` |
| `agents`, `cloud` (`cloud-tasks`) | Agent command center; Codex Cloud tasks TUI | Source `codex-rs/cli/src/main.rs:149-150,236-238` |
| `login`, `logout`, `git-credential` | Auth | Source `codex-rs/cli/src/main.rs:164-171` |
| `mcp`, `plugin`, `features` | Extension and flag management | Source `codex-rs/cli/src/main.rs:174-177,248` |
| `app-server` (`daemon`, `proxy`, `generate-ts`, `generate-json-schema`), `remote-control`, `exec-server`, `tcp-tunnel`, `responses-api-proxy`, `app` | Server and integration surfaces | Source `codex-rs/cli/src/main.rs:154,180-187,242-245,649-702` |
| `doctor`, `update`, `completion`, `sandbox`, `execpolicy check`, `debug` (models, app-server, prompt-input, trace-reduce, clear-memories), `migrate-rollouts`, `migrate-nfs-db` | Diagnostics, maintenance | Source `codex-rs/cli/src/main.rs:190-206,225-228,267-281` |

Feature flags that shape the TUI (stage, default): `mentions_v2` (Stable, on), `steer` (Removed), `collaboration_modes`
(Removed, on), `guardian_approval` (Stable, on), `goals` (Stable, on), `hooks` (Stable, on), `plugins`, `apps`
(Stable, on), `fast_mode`, `ultrafast_mode` (Stable, on), `tui_workspace` (Stable, on), `tui_multi_backend` (Under
development, off), `daemon_auto_start` (Stable, on), `multi_agent` (Deprecated, on), `multi_agent_v2` (Stable, off),
`memories` (Stable, off), `image_generation` (Stable, on), `bedrock_setup_wizard` (Stable, on), `gcp_setup_wizard` and
`gateway_setup_wizard` (Stable, off), `cli_daybreak` (Stable, on), `tool_call_mcp_elicitation` (Stable, on),
`runtime_metrics`, `terminal_visualization_instructions`, `apply_patch_streaming_events` (Under development, off),
`transcript_v2` (Removed). Evidence: Source `codex-rs/features/src/lib.rs` (ranges in the section rows above).

---

## 3. Distinctive features worth considering for Craft

Ranked by value for a daemon-backed, multi-client agent. "Why" is the argument for Craft; the mapping is in §5.

| # | Feature | Why it matters for Craft |
|---|---|---|
| 1 | **Approval modal built from server-supplied decisions** with scoped options (once, session, persisted prefix, host, files), a decision trace line, an "Approve for me" auto-reviewer and a 1 s typing-idle guard (§2.9). | Directly informs Craft's approval-with-scopes API: the daemon lists the allowed decisions, every client renders the same set. The idle guard prevents stray keystrokes answering a prompt. |
| 2 | **Reconnect state machine** for a daemon-backed TUI: backoff 0/1/2/4/8 s within 120 s, queued sends suppressed, "Couldn't confirm whether ... was sent. It hasn't been resent.", draft stays editable, stale agent list (§2.27). | Craft is a daemon; this is the UX it must have, including the honest "uncertain send" state. |
| 3 | **Steer versus queue** while a turn runs: Enter steers (delivered after the next tool call), Tab queues for end of turn; a three-section pending preview; Esc interrupts and sends steers; restore of drafts on interrupt (§2.3). | Two distinct submit semantics Craft's turn API should expose. |
| 4 | **Default-versus-session scope when choosing a model** (`Enter` / `s`) plus one-key reasoning stepping and per-mode (Plan) overrides (§2.12). | Makes persistence explicit at the moment of choice; needs durable model switching. |
| 5 | **Esc-Esc backtrack as `thread/revert`** that is explicit about not reverting files (§2.10). | A cautionary design: Craft has fork, so a non-destructive "edit from here" is possible; file rewind is still missing. |
| 6 | **Plan mode with an acceptance prompt** ("Implement this plan?": implement, clear context and implement, stay) and a proposed-plan item (§2.13). | A complete plan workflow over mode + submit + fresh session. |
| 7 | **Status-line and terminal-title editors** with a live preview, 33 and 25 named items, and lifecycle signals to the terminal (OSC 0, OSC 7501, iTerm2 status, `[ ! ] Action Required`) (§2.19). | Customisation without scripts; the item names are a public vocabulary of session facts; title/OSC signals help users with many sessions. |
| 8 | **Agent command center** with status classes ("Needs you", Working, Ready, Inactive), grouping and stop/fork/archive/pin keys (§2.15). | The natural client of Craft's session tree and child agents. |
| 9 | **Per-cell activity inspection (F4)**, fold lines with the key that reveals more, find in transcript with older-history paging, selection/copy modes, `/export` (§2.8, §2.10). | Item-level UI that needs only stable ids and paged history. |
| 10 | **Unified `@` popup** (files, directories, skills, plugins, tasks) with filter tabs and a nucleo-based index; cross-thread task mentions (§2.3). | One entry point; requires a workspace file listing capability. |
| 11 | **Streaming policy**: newline-gated commits, live partial-line preview, table holdback, smooth versus catch-up chunking with explicit thresholds (§2.7). | Fits Craft's `stream.notify` deltas; pure client policy worth copying. |
| 12 | **Permission presets plus `/permissions` inline args and custom profiles**, with a stronger confirmation for full access and a visible YOLO marker (§2.9). | Approval modes and policy listing for Craft. |
| 13 | **Full keymap system**: every action rebindable, leader and chords, conflict and shadow validation, reserved keys, a guided `/keymap` UI with a keypress inspector, tips that follow rebinding (§2.5). | A model for a client-side keymap contract that works across terminals. |
| 14 | **Single-writer "open in another app" card** with retry and fork; archived read-only thread card (§2.10). | Ownership UX that a multi-client daemon needs. |
| 15 | **Unsandboxed `!` shell whose output enters model context**, with explicit warning in the source ("full-access escape hatch") (§2.17). | A deliberate trade-off Craft must decide on, with the approval broker. |
| 16 | **Terminal-adaptive behaviour**: OSC 8 only where safe, OSC 9 vs BEL, kitty/Sixel images by detection, a startup probe with a 250 ms budget, reduced-motion from the OS, screen-reader detection (§2.2, §2.20-2.23). | A checklist of terminal capabilities a Craft TUI should negotiate. |

---

## 4. Weaknesses and complaints

Labels: **Observed** = hands-on; **Source** = code. No issue-tracker or discussion search was performed (the official
docs pages were fetched through a redirect and are thin: §1.6). Complaints from users are therefore **not covered**.

| Weakness | Evidence |
|---|---|
| Enter immediately after a fast burst of typed characters is swallowed (paste-burst heuristic), which hurts scripted input and very fast typing. | Observed (§2.3); Source `codex-rs/tui/src/bottom_pane/paste_burst.rs:160-171` |
| `@` file results include `.git/` internals in a small repository (hidden files indexed, ignore rules only inside a git repo). | Observed `29-at-mention-filter.txt` |
| Alternate screen: after exit nothing of the conversation remains in the terminal except the resume hint (inline mode is opt-in). | Observed `34-exit-summary.txt` |
| Esc is overloaded (interrupt, close popup, backtrack, Vim, cancel approval) and cancelling one approval **clears the whole queue**. | Source `codex-rs/tui/src/bottom_pane/approval_overlay.rs:522-558` |
| Double-press Ctrl+C/Ctrl+D quit is implemented but compiled off; Ctrl+C on an idle empty composer quits immediately with no confirmation. | Source `codex-rs/tui/src/bottom_pane/mod.rs:249-258` |
| Dead or half-wired settings: `hide_agent_reasoning` has no TUI reference; `notices.hide_full_access_warning` is unused by the full-access confirmation; `tui.copy_on_select` auto depends on terminal detection. | Source `codex-rs/config/src/config_toml.rs:405-408`, `permission_popups.rs:494-509` |
| Approval modal shows paths, not the diff; the diff needs `Ctrl+A`. Exec approvals have no cwd line. Patch and elicitation decisions leave no trace line. | Source `approval_overlay.rs:301-304`, `apply_patch_header.rs:11-73`, `approval_overlay.rs:479-512` |
| Notifications: only five terminals get OSC 9; everything else (VS Code, Windows Terminal, Alacritty, Apple Terminal) gets a bare BEL with no text; a single write error disables notifications for the process. | Source `codex-rs/tui/src/notifications/mod.rs:20-67`, `tui.rs:1127-1143` |
| Colour: `NO_COLOR` is not referenced in the TUI; Windows Terminal is forced to truecolor unless `FORCE_COLOR`. | Source (grep), `terminal_palette.rs:43-76` |
| Accessibility is thin: screen-reader detection only turns animations off. | Source `codex-rs/tui/src/screen_reader.rs:33-99` |
| Discoverability: 66 commands, many gated by feature, account, platform or build; `/rollout` (print the session file path) exists only in debug builds; the popup uses prefix matching, not fuzzy ranking. | Source `slash_command.rs:324-333`, `command_popup.rs:156-213` |
| Backtrack destroys history in place and does not revert files, which can mislead users into thinking the workspace was rewound. | Source `codex-rs/app-server-protocol/src/protocol/v2/thread.rs:1354-1364` |
| Unsandboxed `!` commands whose output enters the model context are a prompt-injection and secret-leak surface. | Source `codex-rs/core/src/tasks/user_shell.rs:211-212,431-459` |
| Source-tree docs are stubs; behaviour is learned from the code and the website; the web docs fetched were light on TUI specifics (Esc Esc, `@`, `!`, plan mode, fork are not on the CLI overview page). | Documented (§1.6) |
| Terminal-feature fragmentation: Shift+Enter needs enhanced key reporting, images do not work in tmux/Zellij, mouse capture is skipped when tmux has mouse off, OSC 8 hiding depends on a hard-coded terminal list. | Source `keymap.rs:4579-4595` (hint logic), `pets/image_protocol.rs:119-202`, `markdown_render/web_links.rs:57-104` |

---

## 5. Mapping hints for Craft

Craft has: sessions, turns, items, approvals with scopes, session tree and child agents, processes, execution mode,
capability negotiation, live `stream.notify` deltas, fork. It lacks: plan mode, approval modes, manual compaction,
durable model switching, workspace file listing, policy listing, rewind/restore of file changes.

| Codex feature | Client-only | Needs daemon / protocol | Notes |
|---|---|---|---|
| Layout, hint-row collapse, status row, shortcut sheet, themes, animations, fold lines, F4 inspection, selection/copy modes, `/raw` | Yes | — | Stable item ids needed; pure client work |
| Status-line / title editors and item set | Layout and config | Items that show limits, cost, PR number, branch changes, task progress need daemon data | Reuse the 33/25 item vocabulary |
| Composer (editing, Vim, paste placeholders, history search, presets) | Yes | Persistent prompt history store (client or daemon) | Atomic placeholders must survive submit expansion |
| Steer vs queue | UI | Two submit modes: steer-into-turn, enqueue-after-turn; queued-message listing | |
| `@` popup, `$` mentions, task mentions | UI | **Workspace file listing**, skill/plugin/app listing, cross-session search | Codex does file search in the TUI process; with a remote daemon the index must be daemon-side |
| `!` shell | UI | User-shell request that bypasses approval explicitly and records a model-visible item | Decide on sandboxing |
| Approval modal, decision trace, queue, Ctrl+A detail, notifications | UI | Server-provided decision list with scopes (once/session/persistent), persisted rules (**policy listing/editing**), cancel-all, auto-reviewer subagent, decision attribution | See §2.9 design implications |
| Permission presets, `/permissions`, mode cycling | Picker | **Approval modes and sandbox profiles** as session settings, with policy listing and managed-requirement reasons | |
| Plan mode, acceptance prompt, `update_plan` display, `/goal` | Rendering | **Plan mode** (tool restriction, proposed-plan item), goal state machine | |
| Model/effort picker, default vs session, fast tier, nudges | Picker | **Durable model switching** with scope, model catalogue with efforts/tiers, usage limits | |
| `/compact`, `/recap`, context meter | Meter UI | **Manual compaction**, recap, context window and last-turn usage in the protocol | |
| Resume picker, filters, preview, archive/delete/rename | UI | Session list query (cwd/repo/status/sort/search), transcript paging, archive/delete/rename ops | |
| Fork / side conversation / worktree / `/cd` | UI | Fork exists; side conversation = fork with developer instructions; worktree and cwd change need execution-mode support | |
| Backtrack / edit previous message | UI | Truncate-in-place is Codex's choice; Craft can use fork-from-turn; **file rewind/restore** is missing | |
| Agent command center, subagent switching | UI | Session tree query with status classes ("needs you") and push updates | |
| Reconnect and "uncertain send" | UI | Acknowledged-send semantics and replay from cursor | Already in Craft's cursor model |
| Single-writer card | UI | Session ownership/lock signal, retry and fork | |
| Hooks, MCP, plugins, skills browsers | UI | Listing/toggle/trust operations | Trust policy daemon-side |
| `/status`, `/usage`, `/debug-config`, warnings queue, `/feedback` | UI | Diagnostics endpoint (config layers, startup warnings, limits) | Warnings need stable identities for dedupe |
| `codex exec` JSONL | — | Same item stream rendered headless; explicit "approval never" execution mode | |
| IDE context, `/app` handoff | — | Context injection capability | |

---

## 6. Open questions and unverified items

1. Everything model-output dependent was never seen running: streaming cadence, tool cells, diffs, approval prompts, plan
   acceptance, compaction, review output, subagent rendering. A Responses-compatible endpoint (or a canned-SSE mock) would
   let a hands-on pass confirm §2.6-2.9, §2.13-2.15.
2. Why `/debug-config` was absent from the walked popup (no gate found).
3. Whether a model/effort change applies mid-turn for local sessions.
4. Whether `NO_COLOR` is honoured inside the TUI (the `supports_color` crate).
5. The goal continuation engine and `codex review` findings view (server side).
6. Official docs: the CLI overview and commands pages were fetched via redirect and carry little TUI detail; config,
   sandbox, AGENTS.md and changelog pages were not read. Complaints from the issue tracker were not searched.
7. Behaviour at other terminal sizes, on resize, with `--no-alt-screen`, with the mouse enabled, and with an external
   terminal emulator (all untested).
8. Source rows not individually re-opened may have line numbers off by one or two (§1.2).

---

## 7. Feature counts per area

Rows in the inventory tables of this document (merged and deduplicated), counted by script after assembly.
Notes: 2.4 counts the 66 enum rows plus the gating, popup and behaviour rows; 2.5 counts keymap actions per context;
2.26 includes the 16-row config-key table that covers the whole `[tui]` surface for sections 2.1-2.26.

| Area | Feature rows |
|---|---|
| 2.1 Launch, onboarding and trust | 23 |
| 2.2 Overall layout | 17 |
| 2.3 Input composer | 42 |
| 2.4 Slash commands (complete list) | 85 |
| 2.5 Keybindings (complete default keymap) | 62 |
| 2.6 Conversation rendering | 17 |
| 2.7 Streaming behaviour | 9 |
| 2.8 Tool, command, diff and MCP display | 13 |
| 2.9 Approval and sandbox modes | 25 |
| 2.10 Sessions, resume, fork, backtrack, transcript | 18 |
| 2.11 Context management | 9 |
| 2.12 Model, reasoning effort, profiles, providers | 11 |
| 2.13 Plan and todo display | 7 |
| 2.14 Review mode | 5 |
| 2.15 Subagents, background tasks, cloud tasks | 10 |
| 2.16 MCP, plugins, skills, hooks, presets | 13 |
| 2.17 `!` shell passthrough | 5 |
| 2.18 Theming and colours | 7 |
| 2.19 Status line and terminal title customisation | 7 |
| 2.20 Notifications | 5 |
| 2.21 Animations | 12 |
| 2.22 Mouse, scrolling, vim/emacs modes | 4 |
| 2.23 Accessibility | 5 |
| 2.24 Non-interactive and headless modes | 6 |
| 2.25 Diagnostics and usage | 8 |
| 2.26 Update flow | 22 |
| 2.27 App-server, daemon and IDE integration | 10 |
| 2.28 Appendix: CLI subcommands and feature flags that touch the TUI | 8 |
| **Total** | **465** |

