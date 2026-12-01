# Codex CLI terminal UI — feature study (INCOMPLETE, handed off)

- Status: **partial**. The study was stopped mid-way by the coordinator and handed to another
  agent. Sections marked `TODO` are not written. Read
  `docs/research/tui/handoff/codex-handoff.md` before continuing.
- Date: 2026-12-01
- Subject: the interactive terminal UI of OpenAI Codex CLI (`codex`), as a reference for the
  Craft TUI
- Related: `docs/tui/ux-research.md` (Claude Code study, same labelling scheme),
  `docs/research/codex-architecture.md` (Codex app-server architecture)

Every finding carries one evidence label:

| Label | Meaning |
|---|---|
| **Observed** | Seen in a tmux pane during this study. Evidence is a file under `docs/research/tui/captures/codex/`. |
| **Source** | Read in the Codex source at the commit named in §1. Given as `path:line-range`. |
| **Documented** | Stated by official documentation or by the binary's own `--help`. |
| **Unverified** | Believed, inferred, or reported by an unfinished source pass. Do not rely on it. |

Nothing here comes from memory of older Codex versions. Where an observation and its
interpretation differ in certainty, the interpretation is labelled separately.

---

## 1. Method and versions

### 1.1 Versions

| Item | Value | Evidence |
|---|---|---|
| Installed binary | `codex-cli 0.172.0` at `/root/.local/bin/codex` | Observed (`codex --version`) |
| Source read | `github.com/openai/codex`, tag `rust-v0.172.0`, commit `3d86e43b075adeba2193ec5c22ac92f55afd82e6` (commit date 2026-11-23). The tag matches the binary. | Observed (`git ls-remote --tags`, `git log -1`) |
| Source location | Shallow clone at `/root/.cache/craft-tui-research/codex-src` (outside the repository) | — |
| TUI crate | `codex-rs/tui`, about 322 000 lines of Rust under `src/` (snapshots excluded) | Observed (`wc -l`) |
| tmux | 3.6, dedicated server `tmux -L craft-tuires-codex`, started with `-f /dev/null` | Observed |
| Terminal | No outer emulator. `TERM=tmux-256color` inside the pane, `COLORTERM=truecolor`, locale `C.UTF-8`, 120x40 only | Observed |

### 1.2 What was hands-on, what was source, what was documentation

| Source of evidence | Achieved | Limits |
|---|---|---|
| Hands-on (tmux) | Yes, for everything that needs no model: first run, sign-in screens (not completed), folder trust, main screen, `?` sheet, `/` list (walked in full), `@` mentions, `!` shell commands, multiline, paste, history search, mode cycling, reasoning shortcuts, in-app scrolling, find, activity inspection, backtrack view, `/model`, `/permissions`, `/status`, `/statusline`, `/title`, `/theme`, `/experimental`, warnings viewer, resume picker, exit and resume. | **No model turn ever completed.** Streaming, markdown rendering, model-initiated tool cells, diffs, approval prompts, plan display, compaction, review, subagents and goals were not seen. Only one terminal size (120x40). No resize test. No mouse test. |
| Source | Only `codex-rs/tui/src/slash_command.rs` was read in full by the author of this file. Six parallel source passes (composer; rendering; approvals and modes; sessions and layout; chrome and motion; keymap, config and extensions) were started and then stopped at handoff. Whatever they wrote is in `/root/.cache/craft-tui-research/notes/` and is **not reviewed**. | Almost every row that should carry a `Source` label is still `TODO`. |
| Documentation | Only `codex --help`. | The official site and changelog were not fetched. The repository `docs/*.md` files are stubs that point to `developers.openai.com/codex` (for example `docs/slash_commands.md` is three lines). |
| Issues and discussions | Not searched. | §4 is `TODO`. |

### 1.3 Isolation

| Concern | What was done |
|---|---|
| Codex state | Every invocation ran with `CODEX_HOME=/root/.cache/craft-tui-research/codex-home`. The real `~/.codex` was never read (apart from `ls`) and never passed to Codex. `auth.json` was never opened. |
| Shared background server | A Codex app-server daemon belonging to the user was already running from `~/.codex/packages/...`. The study always passed `--no-daemon`, so the TUI under study never connected to it and never started a second daemon. The control socket path is derived from the Codex home (`codex-rs/app-server-transport/src/transport/mod.rs:56-57`, **Source**), so the isolated home would not have reached it in any case. |
| tmux | Dedicated server on its own socket. Killed with `tmux -L craft-tuires-codex kill-server` at handoff. |
| Working directory | `/root/.cache/craft-tui-research/sandbox-codex`, a throwaway git repository (README, Makefile, two source files, one commit). |
| Environment | The tmux server was started with all 13 harness `CLAUDE*` variables removed (`env -u ...`). No `OPENAI*`, `ANTHROPIC*` or cloud-credential variable was present. `HOME` was left unchanged. |
| Flags | No approval- or sandbox-bypass flag was used. No credentials were entered on any sign-in screen. |

### 1.4 Side effects and disclosures

- **Observed** Because `HOME` was unchanged, Codex scanned the user's `~/.agents/skills`
  directory (outside `CODEX_HOME`) and listed those skills in the `@` popup and in a startup
  warning. Nothing was written there. Skill rows are elided from the saved captures.
- **Observed** On first run Codex wrote to the *isolated* home: `config.toml`
  (`[tui] screen_reader_detection_done = true`, later `[tui.model_availability_nux]` and
  `[projects."<sandbox>"] trust_level = "trusted"`), `version.json` (a latest-version check,
  so one network request to the update endpoint was made), several SQLite databases, a
  `skills/` directory and an `installation_id`.
- **Observed** The first plain launch (no provider configured) opened the sign-in flow. It was
  left with Esc and Ctrl+C before any choice that contacts a server.

### 1.5 The local gateway cannot drive Codex

- **Observed** `POST http://127.0.0.1:18765/v1/responses` returns `404` with
  `No route for POST /v1/responses`. One probe request was sent.
- **Observed** A custom provider in the isolated `config.toml` (below) made Codex skip sign-in
  and start a session, but the only turn attempted failed after five reconnect attempts with the
  same 404 (captures `16-turn-error.txt`, `17-turn-failed.txt`).

```toml
model = "gpt-6-luna"
model_provider = "localgw"

[model_providers.localgw]
name = "Local research gateway"
base_url = "http://127.0.0.1:18765/v1"
wire_api = "responses"
requires_openai_auth = false
```

Consequence: everything that needs a model response has to come from source or documentation
unless a Responses-compatible endpoint becomes available.

---

## 2. Feature inventory

Captures are under `docs/research/tui/captures/codex/`. Source paths are relative to the Codex
repository root at commit `3d86e43`.

### 2.1 Launch, onboarding and trust

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Sign-in chooser | First screen without a configured provider. Title "Welcome to Codex, OpenAI's command-line coding agent"; three numbered options: ChatGPT sign-in, device-code sign-in, "Sign in another way". First option preselected. | Plain `codex` with an empty home | Observed `02-welcome-signin.txt` |
| "Sign in another way" | Second-level menu: OpenAI API key, Amazon Bedrock. Esc goes back. | Option 3 of the chooser | Observed `03-signin-another-way.txt` |
| API key entry | Bordered single-line field titled "API key" with placeholder; Enter saves, Esc goes back. | Option 1 of the second menu | Observed `04-api-key-entry.txt` |
| Bedrock setup | Detects missing AWS credentials, then offers four methods: AWS profile, access keys, environment variables, Bedrock API key. | Option 2 of the second menu | Observed `05-bedrock-setup.txt` |
| Sign-in skipped for custom provider | With `requires_openai_auth = false` on the active provider no sign-in screen appears. | `model_provider` + `[model_providers.<id>]` in `config.toml` | Observed (§1.5) |
| Folder trust prompt | Full-screen prompt "Folder access" with the path, an explanation that folder settings can run code automatically, and two options: "Trust and continue" (default) and "Back to Agent Command Center". Hint row `enter continue · esc back`. | First session in an untrusted directory | Observed `06-folder-trust.txt` |
| Trust persistence | Accepting writes `[projects."<path>"] trust_level = "trusted"` to `config.toml`. | — | Observed (isolated `config.toml`) |
| Composer visible before onboarding finishes | For the first seconds of a launch the header, logo and an empty composer are drawn; the sign-in or trust screen replaces them afterwards. | — | Observed (capture `07-main-empty-120x40.txt` shows the same frame) |
| Screen-reader detection flag | First run records `[tui] screen_reader_detection_done = true`. | Automatic | Observed (isolated `config.toml`). What the detection does: TODO (source `codex-rs/tui/src/screen_reader.rs`) |
| Startup warnings | Problems found at startup (here: an invalid skill file) are counted in the footer as `⚠ 1 warning · f2 to view`. | Automatic; F2 or `/warnings` opens the viewer | Observed `07-main-empty-120x40.txt`, `09-warnings-f2.txt` |
| Update check | A `version.json` with `latest_version`, `last_checked_at`, `dismissed_version` is written on launch. | Automatic | Observed (isolated home). Prompt UI: TODO |
| Initial prompt, image, model, profile, cwd, worktree | `codex [PROMPT]`, `-i/--image`, `-m/--model`, `-p/--profile`, `-C/--cd`, `--worktree`, `--add-dir` | CLI flags | Documented (`codex --help`) |
| Model-migration prompt, hooks review, cwd prompt, tips | TODO | TODO | Unverified |

### 2.2 Overall layout

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Alternate screen by default | tmux reported `alternate_on=1` on every screen. After exit the transcript is gone from the terminal; only the resume hint remains. | Default | Observed `34-exit-summary.txt` |
| Inline mode | "Runs the TUI in inline mode, preserving terminal scrollback history." | `--no-alt-screen` | Documented (`codex --help`); not exercised |
| TUI mode chooser | "choose the TUI mode for the next launch" | `/tui` | Source `codex-rs/tui/src/slash_command.rs:116`; modes TODO |
| Raw scrollback mode | "toggle raw scrollback mode for copy-friendly terminal selection" | `/raw` | Source `codex-rs/tui/src/slash_command.rs:115`; behaviour TODO |
| Header | Two rows at the top of the transcript: `>_ OpenAI Codex (v0.172.0)` and the working directory. | — | Observed `07-main-empty-120x40.txt` |
| Empty-state logo | Large braille-art logo in the empty transcript. It disappears when a popup opens or the transcript has content. Animation, if any, was not measured. | — | Observed `07-main-empty-120x40.txt`, `10-slash-popup.txt` |
| Composer row | Prompt glyph `› `, placeholder "Ask Codex to do anything". | — | Observed |
| Status line row | Directly under the composer: `GPT-6-Luna default · <cwd>`, later `GPT-6-Luna default fast · <cwd> · <thread name>`. | Configurable with `/statusline` (§2.19) | Observed `07`, `17-turn-failed.txt` |
| Hint row | Last row. Left: `← for agents · ? for shortcuts`. Right: mode or warning indicator (`Plan mode (shift+tab to cycle)`, `Shell mode`, `⚠ 1 warning · f2 to view`). The row is replaced by context hints (find, browse, inspect). | — | Observed `07`, `18-shell-ls.txt`, `27-transcript-find.txt` |
| Bottom-pane views | `/model`, `/permissions`, `/statusline`, `/title`, `/theme`, `/experimental` replace the composer with a list view; the transcript stays above. Each view ends with a key-hint row. | Slash commands | Observed `12`–`14`, `32`, `39`, `40` |
| In-app transcript scrolling | PgUp / PgDn scroll the transcript inside the alternate screen. A centred pill `↓ Back to bottom · esc` appears and the hint row becomes `enter/esc latest · ? shortcuts`. The first row shows the user prompt of the turn being viewed. | PgUp / PgDn | Observed `20-scrolled-transcript.txt`. Whether the first row is a sticky header: Unverified |
| Mouse | No mouse reporting mode was enabled by the TUI (tmux mouse flags all 0). | — | Observed (120x40, default config). Config that enables mouse: TODO |
| Sidebar, side pane, pet | Source modules exist (`codex-rs/tui/src/app/sidebar.rs`, `app/side_pane.rs`, `pets/`). | TODO | Unverified |
| Resize and reflow | TODO (`codex-rs/tui/src/app/resize_reflow.rs`, `transcript_reflow.rs`) | — | Unverified; not exercised |

### 2.3 Input composer

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Newline | Inserts a line break; continuation lines are indented two columns under the text. | Ctrl+J; Alt+Enter | Observed (three-line draft; `08-shortcuts-overlay.txt` lists `^j New line`) |
| Submit | Sends the message. The shortcut sheet also lists `tab Send message`. | Enter; Tab | Enter Observed; Tab Documented by the sheet only (queue/steer semantics TODO) |
| Enter right after fast typing is not a submit | Text sent as one burst followed immediately by Enter stayed in the composer; a second Enter submitted it. A 0.3 s gap before Enter submitted normally. | — | Observed. Interpretation (paste-burst detection, `codex-rs/tui/src/bottom_pane/paste_burst.rs`): Unverified |
| Clear draft | Removes the whole draft. | Ctrl+C with text | Observed |
| Quit | The next Ctrl+C on the now-empty composer exited at once; no confirmation was captured. The sheet lists `^c Quit`. | Ctrl+C on empty composer; `/exit`, `/quit` | Observed once (sequence: clear, then quit). Whether a first Ctrl+C in a fresh session asks to confirm: Unverified |
| Large paste placeholder | A 1 492-character bracketed paste appeared as `[Pasted Content 1492 chars]`. One Backspace removed the whole placeholder. | Bracketed paste | Observed `31-large-paste.txt`. Threshold: TODO |
| Small paste | A three-line paste was inserted verbatim as three lines. | Bracketed paste | Observed |
| Reverse history search | Hint row becomes `reverse-i-search: <query>  enter accept · esc cancel`; the composer previews the match (including `!` commands). | Ctrl+R | Observed `30-history-search.txt` |
| Unified mention popup | `@` opens "Mentions — Files, directories, plugins, skills and tasks". Rows show name, location or description, and a type tag (`File`, `Dir`, `Skill`). Filter tabs: `All Results`, `Filesystem Only`, `Plugins`. Keys: `enter/tab insert · esc close · ↑/↓ select · ←/→ filter`. | `@`, or `/mention` | Observed `28-at-mention-popup.txt`, `29-at-mention-filter.txt` |
| Mention search scope | Typing filters across all types. In the toy repository the file results included paths inside `.git/`. | Type after `@` | Observed `29-at-mention-filter.txt` |
| Shell passthrough | A leading `!` switches the prompt glyph to `!` and shows `Shell mode` in the hint row. The command runs at once without a model turn (§2.8). | `!` | Observed `18-shell-ls.txt` |
| Slash popup | Typing `/` lists commands with descriptions, eight rows at a time, scrolling with a `↓` marker. | `/` | Observed `10-slash-popup.txt` |
| Image paste | Listed as `^v Paste image`. | Ctrl+V; `-i/--image` flag | Documented (sheet, `--help`); not exercised |
| External editor | Listed as `^g External editor`. | Ctrl+G | Documented (sheet); not exercised |
| Voice | Listed as `f8 Voice`; `/voice` "start or stop voice". | F8, `/voice` | Documented (sheet); Source `codex-rs/tui/src/slash_command.rs:145`; not exercised |
| Vim mode | "toggle Vim mode for the composer" | `/vim` | Source `codex-rs/tui/src/slash_command.rs:152`; not exercised |
| Editing keys, kill/yank, undo, history Up/Down, queueing while a turn runs, steer, drag-and-drop, `$` mentions, presets | TODO (`codex-rs/tui/src/bottom_pane/textarea.rs`, `chat_composer.rs`, `chat_composer_history.rs`, `chatwidget/input_submission.rs`, `chatwidget/quick_dials.rs`) | — | Unverified |

### 2.4 Slash commands (complete list)

Source of truth: `enum SlashCommand` in `codex-rs/tui/src/slash_command.rs:12-91`; descriptions
`:95-170`; inline-argument support `:175-204`; side-conversation availability `:207-225`;
availability during a running task `:256-322`; visibility `:324-333`. Enum order is the popup
order (comment at `:13-14`). The enum has 66 variants.

"Popup" says whether the command appeared when the whole list was walked hands-on (55 rows,
capture `11-slash-list-observed.txt`). "Busy" says whether the command is allowed while a task
runs. "Args" says whether text after the command is accepted.

| Command | Description (short quote from source) | Popup | Busy | Args |
|---|---|---|---|---|
| `/model` | "choose what model and reasoning effort to use" | yes | yes | yes |
| `/fast` | "1.5x speed" — **not in the enum**; added dynamically (service tier). Origin TODO | yes | ? | ? |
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

Notes:

- **Source** Usable inside a side conversation: `/copy`, `/agents`, `/export`, `/raw`, `/diff`,
  `/mention`, `/status`, `/daemon`, `/rc`, `/warnings`, `/pwd`, `/usage`, `/ide`, `/rename`
  (`slash_command.rs:207-225`).
- **Source** Usable when the current thread is unavailable but the server is connected: `/new`,
  `/clear`, `/resume`, `/agents`, `/subagents`, `/quit`, `/exit`, `/status`, `/rc`,
  `/warnings`, `/debug-config`, `/pwd`, `/rollout`, `/copy`, `/raw` (`:234-253`).
- **Unverified** Why `/daybreak`, `/setup-default-sandbox`, `/btw`, `/usage`, `/debug-config`,
  `/apps` and `/quit` were absent from the popup. `is_visible` only hides `/app`, `/rollout`,
  `/test-approval` and (on Android) `/copy`; the rest must be filtered elsewhere (feature
  flags, account type or alias de-duplication in
  `codex-rs/tui/src/bottom_pane/command_popup.rs`). TODO.
- TODO: what each command opens, from `codex-rs/tui/src/chatwidget/slash_dispatch.rs`.

### 2.5 Keybindings

Only what the built-in `?` sheet shows and what was pressed. The complete default keymap
(`codex-rs/tui/src/keymap.rs`, `keymap/bindings.rs`, `keymap/chords.rs`, `keymap/leader.rs`)
is **TODO**. "O" means pressed and observed; "S" means listed by the sheet
(`08-shortcuts-overlay.txt`) and not pressed.

| Key | Context | Effect | Evidence |
|---|---|---|---|
| `/` | Composer | Commands popup | O |
| `@` | Composer | Mention popup | O |
| `!` | Empty composer | Shell command mode | O |
| Ctrl+J, Alt+Enter | Composer | New line | O |
| Enter | Composer | Submit | O |
| Tab | Composer | "Send message" | S |
| Ctrl+V | Composer | Paste image | S |
| Ctrl+G | Composer | External editor | S |
| Ctrl+R | Composer | Search history | O |
| Ctrl+C | Composer with text / empty | Clear draft / quit | O |
| Esc Esc | Empty composer | First Esc shows `esc again to edit previous message`; the next opens the browse view | O `24-backtrack-preview.txt` |
| Shift+Tab | Composer | Change mode (Default ↔ Plan) | O |
| Alt+, / Alt+. | Composer | Less / more reasoning | O |
| F8 | Composer | Voice | S |
| Left | Empty composer | Agents | S |
| Alt+Left / Alt+Right | Empty composer | Subagents | S |
| F4 | Anywhere | Inspect activity (`↑ previous · ↓ next · enter expand · esc back`) | O `22-inspect-activity-f4.txt` |
| F2 | Anywhere | Warnings viewer (`k keep & next · esc dismiss & close · ^o copy · ←/→ warning`) | O `09-warnings-f2.txt` |
| `?` | Empty composer | Shortcut sheet; `Tab: Keyboard` switches sheet tabs; `? / esc close` | O |
| Ctrl+T | Anywhere | "Open transcript": switches the transcript to the detailed form (`$ command`, full output) | O `23-activity-expanded.txt` (same form) |
| F3 | Transcript | Find text | O `27-transcript-find.txt` |
| Ctrl+P / Ctrl+N | Find active | Older / newer match | S (hint row) |
| PgUp / PgDn | Transcript | Scroll | O |
| Ctrl+Space | Transcript | Start selection | S |
| Ctrl+Home / Ctrl+End, Shift+Alt+, / Shift+Alt+. | Transcript | Top / latest | S |
| Up/Down or j/k, Left/Right or h/l, Enter, Esc | Browse view after Esc Esc | Scroll, previous/next prompt, rewind, back | S (hint row) |
| Enter, `s`, Esc | Reasoning step of `/model` | Save as default, session only, back | S (hint row `13-model-effort-step.txt`) |
| Space, Left/Right, Enter, Esc | `/statusline`, `/title` | Toggle, reorder, save, cancel | S (hint row) |
| Remapping | — | `/keymap customize` | S (sheet footer); TODO |

### 2.6 Conversation rendering

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| User message | `› ` followed by the text. | — | Observed `17-turn-failed.txt` |
| Notice lines | `• Model changed to gpt-6-luna medium for Plan mode.` | Mode change | Observed |
| Error cell | `■ ` followed by the error text. | Failed turn | Observed `17-turn-failed.txt` |
| Turn separator | `Worked for <1s • 17:45` (duration and wall-clock time) after a finished activity. | — | Observed `18-shell-ls.txt` |
| Markdown, code highlighting, tables, math, mermaid, links, reasoning display | TODO (`codex-rs/tui/src/markdown_render.rs`, `markdown_render/`, `render/highlight.rs`, `terminal_hyperlinks.rs`, `codex-rs/mermaid`) | — | Unverified; no model output was available |

### 2.7 Streaming behaviour

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Working row | `• Working (0s • esc to interrupt)` above the composer while a turn runs. | — | Observed `16-turn-error.txt` |
| Reconnect state | `• Reconnecting... 4/5 (3s • esc to interrupt)` with a `└` detail line carrying the transport error. Five attempts, then the error cell. | Stream failure | Observed `16-turn-error.txt` |
| Commit cadence, chunking, table holdback, code-fence handling | TODO (`codex-rs/tui/src/streaming/controller.rs`, `chunking.rs`, `commit_tick.rs`, `table_holdback.rs`, `code_fence.rs`) | — | Unverified |

### 2.8 Tool and command execution display

Only user shell commands (`!`) could be run.

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| User shell cell | `• You ran ls -la`, output under a `└` gutter, indented four columns. | `!command` | Observed `18-shell-ls.txt` |
| Output folding | 60 output lines were shown as 24 head lines, `… +11 lines (^t to view transcript)`, 25 tail lines. | Automatic | Observed `21-shell-folded-tail.txt`. Limits for model-run commands: TODO |
| "Show details" row | A `+ Show details` row closes a folded cell. | — | Observed `21-shell-folded-tail.txt` |
| Activity inspection | F4 selects activities one by one; Enter expands the selected cell in place to `$ seq 1 60` plus the full output; Enter again collapses. | F4, Up/Down, Enter, Esc | Observed `22-inspect-activity-f4.txt`, `23-activity-expanded.txt` |
| Detailed transcript | Ctrl+T shows every command in the expanded form; a finished command carries `✓ • 171ms`. | Ctrl+T | Observed (`37-resume-picker-transcript.txt` shows the same form in the resume preview) |
| Model exec cells, exploration grouping, diffs, MCP calls, web search, hooks | TODO (`codex-rs/tui/src/exec_cell/`, `diff_render.rs`, `history_cell/`) | — | Unverified |

### 2.9 Approval and sandbox modes

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Permission presets | "Update Model Permissions" with four presets: "Ask for approval" (workspace read/edit/run; approval for internet or outside edits), "Approve for me" ("Only ask for actions detected as potentially unsafe"), "Full Access", "Read Only". Current preset is marked. | `/permissions` | Observed `14-permissions-popup.txt` |
| Current permissions in `/status` | `Permissions: Workspace (Ask for approval)` | `/status` | Observed `15-status-card.txt` |
| Sandbox flag | `read-only`, `workspace-write`, `danger-full-access` | `-s/--sandbox` | Documented (`codex --help`) |
| Approval policy flag | Help lists `on-request` and `never` | `-a/--ask-for-approval` | Documented (`codex --help`) |
| Automatic review | "Route approval requests through automatic review using the workspace-write sandbox" | `--approve-for-me`; preset 2; `/approve` retries one denial | Documented (`codex --help`); Source `slash_command.rs:155` |
| Bypass | Skips prompts and sandbox | `--dangerously-bypass-approvals-and-sandbox` | Documented; never used |
| Hook trust bypass | Runs hooks without persisted trust | `--dangerously-bypass-hook-trust` | Documented; never used |
| Approval prompt anatomy, options, scopes, trace lines, network and MCP approvals, question UI | TODO (`codex-rs/tui/src/bottom_pane/approval_overlay.rs`, `chatwidget/permission_popups.rs`, `bottom_pane/request_user_input/`, `bottom_pane/mcp_server_elicitation.rs`) | — | Unverified |

### 2.10 Sessions

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Resume picker | Full-screen list. Controls: `Filter: Cwd / All`, `Status: Active / Archived`, `Sort: Updated / Created`, type-to-search. Dense rows show age and title; position indicator `1 / 1 · 100%`. Keys: `enter resume`, `^a archive`, `esc start new`, `^c quit`, `tab focus sort/filter`, `←/→ change option`, `^o comfortable view`, `^t transcript`, `^e expand`, `↑/↓ browse`. | `codex resume`, `/resume` | Observed `35-resume-picker.txt` |
| Comfortable view | Two-row entries: title, then age and git branch. | Ctrl+O in the picker | Observed `36-resume-picker-comfortable.txt` |
| Expanded entry | Session name and id, created, updated, directory, branch, first prompt. | Ctrl+E in the picker | Observed `36-resume-picker-comfortable.txt` |
| Transcript preview | Pager titled `/ T R A N S C R I P T /` over the picker. Keys: `↑/↓ to scroll · pgup/pgdn to page · home/end to jump`, `q close · f3 find · esc browse prompts`, `^space select`. | Ctrl+T in the picker | Observed `37-resume-picker-transcript.txt` |
| Resume | The session reopened with its transcript, thread title and reasoning level. | Enter in the picker | Observed |
| Exit hint | `To continue this session, run: codex resume <id>` and `Or run codex resume and select <name>.` | On exit | Observed `34-exit-summary.txt` |
| Automatic thread name | The first prompt became the thread name (status line, terminal title, picker). | Automatic | Observed |
| Edit a previous message | Esc Esc opens "Browsing transcript" with `↑↓/jk scroll · ←→/hl prompts · ^t details · ↵ rewind · esc back`. | Esc Esc | Observed `24-backtrack-preview.txt`. What rewind does (fork, file state): TODO (`codex-rs/tui/src/app_backtrack.rs`) |
| CLI session commands | `resume` (`--last`), `fork` (`--last`), `archive`, `unarchive`, `delete`, `queue` ("Queue a message for an existing session"), `agents`, `migrate-rollouts` | Subcommands | Documented (`codex --help`) |
| In-session commands | `/new`, `/clear`, `/fork`, `/rename`, `/archive`, `/delete`, `/export`, `/copy`, `/recap`, `/side`, `/worktree` | Slash commands | Source §2.4; behaviour TODO |
| Find in transcript | F3 opens `Find:`; `enter accept · ^p older · ^n newer · full transcript · esc cancel`. | F3 | Observed `27-transcript-find.txt` |

### 2.11 Context management

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Token usage | `Token usage: 0 total (0 input + 0 output)`, `Limits: data not available yet` | `/status` | Observed `15-status-card.txt` |
| Agents file | `Agents.md: <none>` line in `/status` | `/status` | Observed |
| Context meters | Status-line items `context-remaining`, `context-used`, `context-window-size`, `used-tokens` | `/statusline` | Observed `32-statusline-items.txt` |
| Manual compaction, recap, `/init`, memories | `/compact`, `/recap`, `/init`, `/memories` | Slash commands | Source §2.4; UI TODO |

### 2.12 Model, reasoning effort, profiles, providers

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Model picker | "Select Model and Effort": numbered list with one-line descriptions, `(current)` marker, scroll marker. | `/model` | Observed `12-model-picker.txt` |
| Reasoning step | "Select Reasoning Level for <model>": Low, Medium (default), High, Extra high, "More reasoning…". Hint row `enter default · s session · esc back`: the choice can be saved as the default or applied to this session only. | Second step of `/model` | Observed `13-model-effort-step.txt` |
| Reasoning shortcuts | Alt+. raises and Alt+, lowers the level; the status line updates at once. | Alt+. / Alt+, | Observed |
| Per-mode model settings | Switching mode printed `Model changed to gpt-6-luna medium for Plan mode.` and back `... default for Default mode.` | Shift+Tab | Observed |
| Fast tier | `/fast` "1.5x speed"; the status line showed `fast` after the first turn. | `/fast` | Observed (list and status line); mechanism TODO |
| Profiles | "Layer $CODEX_HOME/<name>.config.toml on top of the base user config" | `-p/--profile` | Documented (`codex --help`) |
| Local providers | `--oss`, `--local-provider <lmstudio|ollama>` | Flags | Documented (`codex --help`) |
| Custom provider | `[model_providers.<id>]` with `base_url`, `wire_api = "responses"`, `requires_openai_auth` | `config.toml` | Observed (§1.5) |
| Config overrides | `-c key=value`, `--enable/--disable <FEATURE>`, `--strict-config` | Flags | Documented (`codex --help`) |

### 2.13 Plan and todo display

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Plan mode | A collaboration mode. Shift+Tab toggles Default and Plan; the hint row shows `Plan mode (shift+tab to cycle)`; `/status` shows `Collaboration mode: Default`. | Shift+Tab, `/plan` | Observed |
| Task progress item | Status-line and title item `task-progress`: "Latest task progress from update_plan" | `/statusline`, `/title` | Observed `32-statusline-items.txt` |
| Plan cell, proposed-plan acceptance | TODO (`codex-rs/tui/src/history_cell/plans.rs`, `collaboration_modes.rs`) | — | Unverified |

### 2.14 Review mode

TODO. Known only: `/review` "review my current changes and find issues" (Source §2.4) and the
`codex review` subcommand "Run a code review non-interactively" (Documented, `codex --help`).

### 2.15 Subagents, background tasks, cloud tasks

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Agent command center | "browse and switch sessions" | `codex agents`, `/agents`, Left on an empty composer | Documented (`codex --help`, sheet); not opened |
| Subagent switching | "switch between this session's subagents" | `/subagents`, Alt+Left / Alt+Right | Source §2.4; sheet |
| Side conversation | "start a side conversation" | `/side`, `/btw` | Source §2.4 |
| Background terminals | list / stop all | `/ps`, `/stop` | Source §2.4 |
| Goals | "set or view the goal for a long-running task" | `/goal` | Source §2.4 |
| Cloud tasks | "Browse tasks from Codex Cloud and apply changes locally" | `codex cloud` | Documented (`codex --help`) |
| Rendering and navigation details | TODO (`codex-rs/tui/src/app/agents_overview.rs`, `app/agent_navigation.rs`, `multi_agents.rs`, `app/side.rs`) | — | Unverified |

### 2.16 MCP, plugins, skills, hooks, presets

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Skills in the mention popup | Built-in skills (Image Gen, OpenAI Docs, Review Agent, Skill Creator, Skill Installer) and user skills from `~/.agents/skills` appear tagged `Skill`. | `@` | Observed `28-at-mention-popup.txt` |
| Skill validation warning | An invalid `SKILL.md` front matter becomes a startup warning with the file path and YAML error. | Automatic | Observed `09-warnings-f2.txt` |
| Commands | `/mcp` (list, `verbose`, `login <name>`), `/plugins`, `/apps`, `/skills`, `/hooks`, `/presets`, `/memories`, `/import` (from Claude Code) | Slash commands | Source §2.4 |
| CLI | `codex mcp`, `codex plugin` | Subcommands | Documented (`codex --help`) |
| UI details | TODO (`codex-rs/tui/src/chatwidget/plugins.rs`, `bottom_pane/hooks_browser_view.rs`, `bottom_pane/skills_toggle_view.rs`, `chatwidget/quick_dials.rs`) | — | Unverified |

### 2.17 Shell passthrough

See §2.3 and §2.8. Whether the output is added to the model context: TODO.

### 2.18 Theming and colours

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Syntax theme picker | "Select Syntax Theme", filter field, list (for example `base16-ocean-dark`, `catppuccin-mocha`), and a live preview: a numbered Rust diff with added and removed lines drawn beside the list. `(current)` marker. | `/theme` | Observed `39-theme-picker.txt` |
| Style rules | Project style guide: ANSI green for success/additions, red for errors/deletions, magenta for Codex; avoid blue, yellow, black, white; contrast-checked theme colours. | — | Source `codex-rs/tui/styles.md:1-44` |
| Light/dark detection, colour depth, `NO_COLOR` | TODO (`codex-rs/tui/src/terminal_palette.rs`, `style.rs`) | — | Unverified |

### 2.19 Status line and terminal title customisation

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Status-line editor | "Configure Status Line": searchable checklist, `space toggle · ←/→ reorder · enter save · esc cancel`, with the resulting line previewed live under the list. First entry "Use theme colors". | `/statusline` | Observed `32-statusline-setup.txt` |
| Status-line items | 33 items. Enabled by default: `model-with-reasoning`, `current-dir`, `thread-name`. Others: `model`, `reasoning`, `project-name`, `hostname`, `git-branch`, `pull-request-number`, `branch-changes`, `run-state`, `permissions`, `approval-mode`, `context-remaining`, `context-used`, `five-hour-limit`, `weekly-limit`, `codex-version`, `context-window-size`, `used-tokens`, `total-input-tokens`, `total-output-tokens`, `thread-credits`, `estimated-thread-cost`, `thread-id`, `fast-mode`, `daybreak`, `raw-output`, `thread-title`, `workspace-headline`, `task-progress`, `profile`, `provider`. | `/statusline` | Observed `32-statusline-items.txt` |
| Terminal-title editor | Same interaction. 25 items. Enabled by default: `activity` ("Spinner while working, action-required message while blocked"), `thread-name`, `project-name`. Preview example: `[ ! ] Action Required | say hello | sandbox-codex`. | `/title` | Observed `33-title-items.txt` |
| Title behaviour | Idle: `sandbox-codex`, later `say hello | sandbox-codex`. During a turn a braille spinner frame is prefixed: `⠇ say hello | sandbox-codex`. | Automatic | Observed (tmux `pane_title`) |
| Config keys for both | TODO (`codex-rs/config/src/types.rs`, struct `Tui` at `:921`) | — | Unverified |

### 2.20 Notifications

TODO (`codex-rs/tui/src/notifications/mod.rs`, `osc.rs`, `bel.rs`).

### 2.21 Animations

Observed only: a braille spinner in the terminal title during a turn, and an elapsed-seconds
counter in the working row. Frame intervals, shimmer and reduced-motion handling are TODO
(`codex-rs/tui/src/shimmer.rs`, `motion.rs`, `system_motion.rs`, `status_indicator_widget.rs`,
`empty_state_animation.rs`).

### 2.22 Mouse, scrolling, vim/emacs modes

See §2.2 (scrolling, mouse flags) and §2.3 (`/vim`). Details TODO.

### 2.23 Accessibility

Only the first-run `screen_reader_detection_done` flag was seen (§2.1). TODO
(`codex-rs/tui/src/screen_reader.rs`).

### 2.24 Non-interactive and headless modes

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Headless run | "Run Codex non-interactively" | `codex exec` (alias `e`) | Documented (`codex --help`) |
| Headless review | "Run a code review non-interactively" | `codex review` | Documented |
| Apply | "Apply the latest diff produced by Codex agent as a `git apply`" | `codex apply` (alias `a`) | Documented |
| Remote TUI | "Connect the TUI to a remote app server endpoint" (`ws://`, `wss://`, `unix://`) with a bearer token from an environment variable | `--remote`, `--remote-auth-token-env` | Documented |
| Shared background server | The TUI normally attaches to a per-home app-server daemon; `--no-daemon` runs without it. | Default; `--no-daemon`; `/daemon`; `codex app-server`; `codex remote-control` | Documented (`codex --help`); a running daemon process was Observed |
| JSON output, exit codes, approval behaviour in `exec` | TODO (`codex-rs/exec/src/`) | — | Unverified |

### 2.25 Diagnostics

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Status card | Echoes `/status`, then a card: version, model with reasoning and summary settings, provider, directory, permissions, Agents.md, collaboration mode, session id, token usage, limits. | `/status` | Observed `15-status-card.txt` |
| Warnings viewer | "Warnings · 1 of 1 · Startup"; keep, dismiss, copy, previous/next. | F2, `/warnings` | Observed `09-warnings-f2.txt` |
| Doctor | "Diagnose local Codex installation, config, auth, and runtime health" | `codex doctor` | Documented |
| Feature flags | `codex features`; `/experimental` lists user-toggleable ones (six seen, for example "Prevent sleep while running", "Network proxy"). | Subcommand, slash command | Documented; Observed `40-experimental.txt` |
| Feedback, usage, debug-config, logs | TODO | `/feedback`, `/usage`, `/debug-config` | Unverified |

### 2.26 Update flow

`codex update` "Update Codex to the latest version" (Documented, `codex --help`). A
`version.json` cache is written at launch (Observed). Prompt UI: TODO
(`codex-rs/tui/src/update_prompt.rs`, `updates.rs`).

### 2.27 IDE and app-server integration

`/ide` "include current selection, open files, and other context from your IDE"; `/app`
"continue this session in the Desktop app"; `/rc` remote control (Source §2.4). Details TODO
(`codex-rs/tui/src/ide_context/`).

---

## 3. Distinctive features worth considering for Craft (provisional)

Based only on what was observed or read so far. To be revised when the source passes are done.

| # | Feature | Why it matters |
|---|---|---|
| 1 | **Status-line and terminal-title editors with live preview** (`/statusline`, `/title`): a searchable checklist of about 30 named items, reorder with arrows, preview under the list. | Customisation without an external script; item names double as a public vocabulary of session facts. |
| 2 | **Reasoning level as a first-class, one-key control** (Alt+, / Alt+.) shown in the status line, and **"enter default · s session"** in the model picker. | Makes the persistence scope of a model change explicit at the moment of choosing. |
| 3 | **Per-mode model settings**: Plan mode carries its own reasoning level and announces the switch in the transcript. | Mode changes are auditable in history. |
| 4 | **Activity inspection** (F4): keyboard selection of individual tool cells with expand/collapse in place, separate from the global detailed view (Ctrl+T). | Per-item expansion without a mouse; Claude Code's classic renderer has only the global toggle. |
| 5 | **Explicit fold line** `… +N lines (^t to view transcript)` with head and tail both kept. | Shows the start and the end of long output and names the key to see the rest. |
| 6 | **Find in transcript** (F3) with older/newer match keys, and the same pager in the resume preview. | In-app search is needed once the UI owns the alternate screen. |
| 7 | **Resume picker with filters, sort, dense/comfortable views, expandable metadata and a transcript preview**. | A session browser, not just a list. |
| 8 | **Unified `@` popup** for files, directories, skills, plugins and tasks with type tags and filter tabs. | One entry point for every kind of reference. |
| 9 | **Reconnect state in the working row** (`Reconnecting... 4/5`) with the transport error underneath. | Honest progress display for retries. |
| 10 | **Warnings as a retained, browsable queue** (footer counter, F2 viewer, keep/dismiss/copy). | Startup problems do not scroll away and do not block. |
| 11 | **Large-paste placeholder** that is deleted as one unit. | Keeps the composer usable with big pastes. |
| 12 | **Folder-trust prompt that explains why** (folder settings can run code without a model request). | States the actual risk. |
| 13 | **Shell mode indicator** (prompt glyph and hint row change on `!`). | Mode is visible before Enter. |
| 14 | **Breadth of session verbs** as commands and CLI subcommands: fork, archive, unarchive, delete, rename, export, recap, queue a message for another session, side conversation, worktree session. | Shows what a thread-centric protocol makes cheap. |
| 15 | **Daemon-backed TUI** with `--no-daemon`, `--remote` and remote-control commands. | Same architecture direction as Craft; worth a close read of its reconnect UX. |

---

## 4. Weaknesses and complaints

TODO. No issue tracker or discussion search was done. Observations from this session only:

- **Observed** Enter immediately after a fast burst of typed characters did not submit (§2.3).
  This affects scripted input and possibly very fast typists.
- **Observed** File mentions in a small repository surfaced `.git/` internals.
- **Observed** With the alternate screen, nothing of the conversation remains in the terminal
  after exit except the resume hint.

---

## 5. Mapping hints for Craft (provisional)

| Feature | What Craft needs |
|---|---|
| Status-line / title editors | Client only (TUI config); items that show limits, cost or PR number need daemon data. |
| Reasoning level keys, "default vs session" choice | Protocol: durable session-level model and effort change (capability backlog). |
| Plan mode with its own model settings | Protocol and daemon: plan/read-only mode enforcement (capability backlog). |
| Activity inspection and per-item expand | Client only; items already have stable identifiers. |
| Fold line with head and tail | Client only. |
| Find in transcript | Client only over loaded items; full-history search needs a daemon query. |
| Resume picker (filters, sort, preview) | Mostly client; needs session listing with cwd/branch/status filters and item paging. |
| Unified `@` popup | Protocol: workspace file listing (capability backlog); skills/plugins listing if Craft has them. |
| Reconnect indicator | Client, fed by provider retry events from the daemon (check that retries are surfaced as events). |
| Warnings queue | Client plus a daemon source for startup/config diagnostics. |
| Large-paste placeholder | Client only. |
| Shell passthrough | Protocol: user shell command into context, through the permission broker (capability backlog). |
| Manual compaction, recap | Protocol: manual compaction trigger (capability backlog). |
| Fork, archive, rename, export, side conversation | Protocol: check each against the session tree API. |
| Permission presets | Protocol: server-side approval modes and policy listing (capability backlog). |

---

## 6. Open questions and unverified items

1. Everything marked `TODO` or `Unverified` above; in particular approval prompts, diff and
   markdown rendering, streaming cadence, the full keymap, the `[tui]` config keys,
   notifications and animation timings.
2. Whether Ctrl+C on an empty composer always quits at once.
3. Why seven enum commands are missing from the popup, and where `/fast` is defined.
4. What "rewind" does to files and to the thread (fork or truncate).
5. Whether `!` output enters the model context.
6. Whether the first row while scrolled is a sticky prompt header.
7. Whether the TUI ever enables mouse reporting, and under which setting.
8. Behaviour at other terminal sizes and on resize.
9. Whether the six unreviewed source-pass notes in `/root/.cache/craft-tui-research/notes/`
   (if present) are accurate. They must be spot-checked against the source before use.
