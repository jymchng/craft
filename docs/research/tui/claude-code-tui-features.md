# Claude Code TUI — feature inventory

- Status: **incomplete — handed off on 2026-12-01** (see `handoff/claude-code-handoff.md`). Sections
  marked `TODO` were not finished by the first researcher.
- Subject: Claude Code 2.1.333 (`/root/.local/bin/claude`), terminal UI and the CLI surface around it
- Purpose: complete feature inventory as input to the Craft TUI parity matrix
  (`docs/tui/claude-code-parity.md`)
- Related: `docs/tui/ux-research.md` (static UX study), `docs/tui/animation-research.md` (motion
  study), `docs/tui/claude-code-hands-on-journal.md` (trial log for this study)

## 1. Method and evidence labels

| Label | Meaning |
|---|---|
| `Observed (UX §n)` | Seen in the first hands-on study; cite is a section of `docs/tui/ux-research.md` |
| `Observed (Anim §n)` | Measured in `docs/tui/animation-research.md` |
| `Observed-new (T-…)` | Seen in this study; the id is a trial in `docs/tui/claude-code-hands-on-journal.md` |
| `Documented (slug)` | Stated by official documentation only; `slug` is the page under `https://code.claude.com/docs/en/<slug>` (fetched 2026-12-01) |
| `Help` | Printed by `claude --help` or a subcommand's `--help` on 2.1.333 (trial T-CLI-01 / T-PLUG-02) |
| `Claim (S#)` | Stated by a blog or issue only; `S#` is a row in `handoff/survey-sources.md`. Not verified |
| `Unverified` | Neither documented nor observed with confidence |

What came from where:

| Source | Used for |
|---|---|
| The two existing studies | Layout, composer, rendering, tool display, permission prompts, footer, tmux behaviour, motion. Cited by section, not re-derived |
| Official docs (74 pages downloaded as markdown; index at `https://code.claude.com/docs/llms.txt`) | Slash-command list, keybinding actions, interactive mode, fullscreen renderer, permission modes, checkpoints, sessions, agent view, Monitor tool, plugin components. Read in full by the lead for those pages; the remaining pages were being digested by two helper agents when the study was stopped (partial tables in `handoff/digest-*-partial.md`, **not reviewed**) |
| `claude --help`, `claude plugin --help` and sub-help | CLI flags and subcommands |
| New hands-on (19 trials, one interactive session, own sandbox) | Trust dialog with project configuration, project MCP approval, MCP prompt and tool, custom command, skill, project status line, hooks, the complete `/` menu of this build, Monitor tool lifecycle, plugin validation |
| Web survey (63 sources) | Claims to verify; weaknesses. Stored in `handoff/survey-sources.md`; only a few claims were tested |

Documentation describes the current release; where a page states a minimum version it is at or
below 2.1.333 unless noted. Blog claims refer to the version given in the source table.

---

## 2. Feature inventory

### 2.1 Launch, onboarding, trust

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Interactive start | Starts the TUI in the current directory | `claude [prompt]` | Observed (UX §1) |
| First-run theme picker | Theme choice with live diff preview; persists `theme` | first launch | Observed (UX §1.5, capture 01) |
| Workspace trust dialog | Asks before loading project configuration; default **No, exit** | first launch in a directory | Observed (UX §10.2) |
| Trust dialog lists project risk | When the folder has `.claude/settings.json`, the dialog enumerates pre-approved permissions (`Bash(make test)`) and says the folder configures hooks, and that trusting loads `.claude/settings.json` and `.mcp.json` | same | Observed-new (T-LAUNCH-01, capture `01-trust-dialog-project-config.txt`) |
| Project MCP server approval | Second dialog per new `.mcp.json` server: use this / use this and all future / continue without (default: continue without). Choice saved to project `.claude/settings.local.json` (`enabledMcpjsonServers`) | first launch after `.mcp.json` appears | Observed-new (T-MCP-01, capture 02) |
| Trust skipped when non-interactive | `-p` or non-TTY stdout skips the trust dialog | `claude -p` | Help |
| Welcome header | Three-row header: version, model + effort + billing type, working directory; scrolls away | launch | Observed (UX §6, §12.1) |
| Start-up warnings row | Footer second row, e.g. connector warning, tmux focus-events hint | launch | Observed (UX §12.1) |
| Session name at launch | Display name in prompt bar, `/resume` picker, terminal title | `-n, --name` | Help; Documented (sessions) |
| Continue / resume at launch | Most recent session in cwd; picker; by id, name or transcript path; PR-linked | `-c`, `-r [value]`, `--from-pr` | Help; Documented (sessions) |
| Fork on resume | New session id instead of reusing | `--fork-session` | Help |
| Start in a permission mode | `acceptEdits`, `auto`, `bypassPermissions`, `manual`, `dontAsk`, `plan` | `--permission-mode` | Help; Documented (permission-modes) |
| Safe mode | Starts with all customisations disabled (CLAUDE.md, skills, plugins, hooks, MCP, commands, agents, styles, themes, keybindings) | `--safe-mode` | Help |
| Bare mode | Minimal mode: no hooks, LSP, plugin sync, auto-memory, CLAUDE.md discovery | `--bare` | Help |
| Restricted mode | Removes code-running tools and WebFetch, ignores user/project/local settings, refuses bypass | `--restricted` | Help |
| Worktree session | Creates a git worktree for the session; optional tmux session | `-w, --worktree [name]`, `--tmux` | Help; Documented (worktrees) |
| Background start | Starts a background session and returns an id | `--bg` | Help; Documented (agent-view) |
| Other launch flags | `--add-dir`, `--agent`, `--agents`, `--allowedTools`, `--disallowedTools`, `--tools`, `--append-system-prompt`, `--system-prompt`, `--autocompact`, `--effort`, `--fallback-model`, `--mcp-config`, `--strict-mcp-config`, `--plugin-dir`, `--plugin-url`, `--settings`, `--setting-sources`, `--session-id`, `--debug`, `--debug-file`, `--verbose`, `--ide`, `--chrome`, `--cloud`, `--desktop`, `--remote-control`, `--teleport`, `--brief`, `--ax-screen-reader`, `--disable-slash-commands`, `--prompt-suggestions` | flags | Help (T-CLI-01) |
| Subcommands | `agents`, `attach`, `auth`, `auto-mode`, `doctor`, `gateway`, `import`, `install`, `logs`, `mcp`, `plugin`, `purge`, `respawn`, `rm`, `setup-token`, `stop`, `ultrareview`, `update` | `claude <cmd>` | Help (T-CLI-01) |
| Exit line | On exit prints `Resume this session with: claude … --resume <id>` | `/exit`, Ctrl+D twice | Observed (UX §13.1); Observed-new (T-EXIT-01) |

### 2.2 Layout and renderer modes

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Classic (inline) renderer | Single column on the normal screen; transcript lives in terminal scrollback; composer + footer at the bottom | default for older accounts; `/tui classic` | Observed (UX §2, §6) |
| Fullscreen renderer | Alternate screen; fixed input box; only visible messages rendered; app-owned scrolling; mouse | `/tui fullscreen`, `tui` setting, `CLAUDE_CODE_NO_FLICKER=1` | Documented (fullscreen). Not exercised |
| Renderer selection rules | Ordered rules (env vars, failed-start fallback, `tmux -CC`, saved setting, first-use date) | — | Documented (fullscreen) |
| Start-up offer to switch | Dialog offering fullscreen; stops after three launches | launch in classic | Documented (fullscreen) |
| Renderer switch carries state | Relaunch keeps conversation, mode, effort, model; refuses when restrictions cannot be passed | `/tui` | Documented (fullscreen) |
| Failed-start fallback | After a crashed fullscreen start, next session is classic with a notice | automatic | Documented (fullscreen) |
| Mouse (fullscreen) | Click to place cursor, accept suggestion, choose option, expand tool result, open URL/path (Cmd/Ctrl+click); drag select, double/triple click; wheel scroll; list scrollbars | mouse | Documented (fullscreen) |
| Copy on select | Selection copied on release; `Ctrl+Shift+C` / `Cmd+C` manual; clipboard via native tool, tmux buffer, OSC 52 | `/config` Copy on select | Documented (fullscreen) |
| Keyboard selection extend | Shift+arrows, Shift+Home/End | keys | Documented (fullscreen, keybindings) |
| In-app scrolling | PgUp/PgDn half screen, Ctrl+Home/End, wheel | keys | Documented (fullscreen) |
| Auto-follow + Jump to bottom | Scrolling up pauses follow; floating button with new-message count | automatic | Documented (fullscreen) |
| Sticky last-prompt header | Dim header shows the most recent prompt scrolled out of view; click jumps | automatic | Documented (fullscreen) |
| Scroll speed | Interactive dialog; env multiplier; wheel acceleration setting | `/scroll-speed`, `CLAUDE_CODE_SCROLL_SPEED`, `wheelScrollAccelerationEnabled` | Documented (fullscreen) |
| Mouse opt-outs | Disable capture entirely, or clicks only | `CLAUDE_CODE_DISABLE_MOUSE`, `CLAUDE_CODE_DISABLE_MOUSE_CLICKS` | Documented (fullscreen) |
| Full repaint mode | Repaint every cell per frame for broken terminals | `CLAUDE_CODE_ALT_SCREEN_FULL_REPAINT=1` | Documented (fullscreen) |
| Focus view | Shows only last prompt, one-line tool summary with diffstats, final response; persists | `/focus` | Documented (fullscreen, commands). Claim (S38): fullscreen only |
| Side diff panel | Panel beside the conversation listing changed files and diffs; auto-opens ≥144 columns | `/diff` in fullscreen | Documented (interactive-mode) |
| Mod panes and above-prompt band | Regions drawn by plugins ("mods"): band above the prompt, side/above panes | plugin | Documented (keybindings, plugins/mods/*). TODO detail |
| Response width cap | Caps response width in wide terminals | setting (name TODO) | Documented (terminal-config). TODO |
| Resize | One repaint ~310 ms after resize; classic re-wraps visible conversation | terminal resize | Observed (UX §8.3, Anim §4.9) |
| Redraw | Force full redraw | Ctrl+L (`chat:clearInput`), Cmd+K | Documented (interactive-mode) |
| Single modal surface | Dialogs replace the composer between the two rules; keys in last row | — | Observed (UX §6) |

### 2.3 Input composer

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Multi-line input | Newline without submit | `\`+Enter, Ctrl+J, Alt/Option+Enter, Shift+Enter (terminal dependent) | Observed (UX §11.2) |
| Emacs editing, kill ring, undo | See §2.5 | keys | Observed (UX §7, §11.3) |
| Kill-ring cycle | After Ctrl+Y, cycle earlier kills | Alt+Y | Documented (interactive-mode) |
| Word boundary rules | Alt+B/F/D stop at punctuation; Ctrl+W deletes to whitespace | keys | Documented (interactive-mode) |
| Growth without limit | Composer grows per line; can leave the screen (classic) | typing | Observed (UX §11.1) |
| History | Up/Down per working directory, across sessions; duplicates collapsed | Up/Down, Ctrl+P/N | Observed (UX §11.3); Documented (interactive-mode) |
| Cleared-draft recovery | Draft cleared with Ctrl+C or Esc Esc is saved; Up recalls (ten most recent) | Up | Documented (interactive-mode) |
| Reverse search | Classic: inline, all projects. Fullscreen: dialog with preview, Ctrl+S cycles session/project/all | Ctrl+R | Observed (UX §11.3); Documented (interactive-mode) |
| Stash | Stash and restore draft incl. cursor, pastes, input mode | Ctrl+S | Observed (UX §11.3); Documented (interactive-mode) |
| Paste collapse | Large paste becomes `[Pasted text #N +M lines]`; paste again expands; threshold >800 chars or >3 lines | bracketed paste | Observed (UX §11.6); Documented (terminal-config) |
| Image paste | Inserts `[Image #N]` chip; attachment navigation keys | Ctrl+V (Alt+V on Windows/WSL) | Documented (interactive-mode, keybindings). Not exercised |
| Invisible-character stripping | Removes zero-width/bidi/tag characters from pasted prompts with a notice | automatic | Documented (interactive-mode) |
| `/` command completion | Two-column list; fuzzy/prefix; Tab accepts; mid-prompt completion with ghost text | `/` | Observed (UX §11.5); Documented (interactive-mode) |
| `@` mentions | Files and directories (`+`), agents (`*`), MCP resources (`◇ server:uri  description`), other live sessions | `@` | Observed (UX §11.5); Observed-new (T-MCP-04) |
| `!` shell mode | Runs a shell command directly; output enters context; model responds; Tab history completion; path completion | `!` at start | Observed (UX §6, §9.1); Documented (interactive-mode) |
| `#` memory shortcut | Removed in current versions | — | Claim (S50); absent from Documented (interactive-mode) quick-commands table. TODO verify |
| `:` emoji shortcodes | `:name:` replaced by emoji; popup after two characters | `:` | Documented (interactive-mode) |
| `?` shortcut panel | Toggles help panel on empty input | `?` | Observed (UX §7) |
| External editor | Edit prompt in `$VISUAL`/`$EDITOR`; optional last response as commented context | Ctrl+G, Ctrl+X Ctrl+E | Documented (interactive-mode). Not exercised |
| Prompt suggestions | Greyed example at session start; next-prompt ghost text after a response; Tab/Right accepts | automatic; `/config`; `--prompt-suggestions` | Documented (interactive-mode). Off without feature flags |
| "You should know" notes | Side agent surfaces one overlooked point above the prompt with numbered actions | built-in mod, off by default | Documented (interactive-mode) |
| Spell check | Underlines misspellings using a system checker; off by default | settings (`checker`) | Documented (interactive-mode) |
| Voice dictation | Hold or tap Space to dictate; needs claude.ai account | `/voice [hold\|tap\|off]` | Documented (voice-dictation). TODO detail |
| Vim mode | INSERT/NORMAL/VISUAL, motions, operators, text objects, `jj`-style remap | `/config` → Editor mode; `editorMode`, `vimInsertModeRemaps` | Documented (interactive-mode). Not exercised |
| Queue while busy | Enter queues; queued entries listed; Up takes back; grey until read | Enter | Observed (UX §11.4) |
| Queue-only submit | Submit marked to wait its turn, never interrupts | Ctrl+X Enter (`chat:queueSubmit`) | Documented (keybindings) |
| Send now | Sends queued messages immediately; backgrounds or interrupts current work | Ctrl+Enter, Ctrl+X Ctrl+S | Documented (interactive-mode) |
| Mid-turn injection | Message queued during tool calls is delivered when those calls finish, same turn | Enter | Documented (interactive-mode) |
| Immediate commands | `/status`, `/tasks`, `/usage`, `/model`, `/effort`, `/fast` run without waiting for the turn | — | Documented (commands, interactive-mode) |
| Prompt bar colour and name | Per-session colour; name on the prompt bar | `/color`, `/rename` | Documented (commands) |
| Argument hint ghost text | After Tab on a command with arguments, a dim hint (`[who]`) follows the cursor | Tab | Observed-new (T-MCP-02) |

### 2.4 Slash commands — complete list

Source: Documented (commands), 127 rows. "Menu" = present in the `/` list of this build and session
(gateway endpoint, no claude.ai login): Observed-new (T-CMD-01, capture `07-slash-menu-builtin.txt`).
`S` = bundled skill, `W` = bundled workflow.

| Command | Purpose | Menu |
|---|---|---|
| `/add-dir <path>` | Add a working directory | yes |
| `/advisor [model\|off]` | Second-model advisor tool | no |
| `/agents` | Prints a reminder to ask Claude or edit `.claude/agents/` (interactive UI removed after 2.1.197) | no |
| `/artifact-capabilities`, `/artifact-diagramming` (S), `/artifacts` | Artifact references and listing | no |
| `/auto-mode-setup` | Draft `autoMode.environment` entries | yes |
| `/autocompact [auto\|tokens]` | Set the auto-compact window | yes |
| `/autofix-pr [prompt]` | Cloud session that fixes CI/review feedback on the PR | no |
| `/background [prompt]` (`/bg`) | Detach session to run as a background agent | yes |
| `/batch <instruction>` (S) | Decompose a large change into parallel background subagents | yes |
| `/branch [name]` | Branch the conversation at this point and switch into it | yes |
| `/btw [question]` | Side question that does not enter history; overlay | yes |
| `/bug [report]`, `/feedback [report]` | Report a bug / send feedback with consent screen | yes |
| `/cd <path>` | Move the session to another working directory | yes |
| `/chrome` | Claude in Chrome settings | no |
| `/claude-api` (S), `/claude-approvals` (S), `/claude-in-chrome` (S) | Reference/skills | first only |
| `/clear [name]` (alias `/new`) | New conversation with empty context; old one resumable | yes |
| `/code-review …` (S), `/review` (alias), `/ship:review` | Review diff or PR | yes |
| `/color [color\|default]` | Prompt bar colour for the session | yes |
| `/compact [instructions]` | Summarise conversation to free context | yes |
| `/config [key=value …]` | Settings dialog, or set directly | yes |
| `/context [all]` | Context usage grid and suggestions | yes |
| `/copy [N]` | Copy last (or Nth-latest) response; block picker | yes |
| `/cost`, `/stats` | Aliases of `/usage` | hidden aliases |
| `/dataviz` (S), `/debug` (S), `/deep-research` (W) | Skills/workflow | yes |
| `/design …`, `/design-login`, `/design-sync` (S), `/motion` (S), `/slides` (S), `/whiteboard` (S) | Claude Design / artifact generators | no |
| `/desktop` (`/app`) | Continue in the Desktop app | no |
| `/diff` | Review working-tree changes and per-turn edits | yes |
| `/doctor` (S) | Setup checkup with proposed fixes | yes |
| `/effort [level\|auto\|status\|ultracode …]` | Effort level; slider without argument | yes |
| `/exit` (`/quit`) | Exit; detaches in an attached background session | yes |
| `/export [filename]` | Export conversation as text (file or clipboard dialog) | yes |
| `/fast [on\|off]` | Toggle fast mode | yes |
| `/fewer-permission-prompts` (S) | Propose an allowlist from transcripts | yes |
| `/focus` | Toggle focus view | yes |
| `/fork [prompt]` | Copy conversation into a new background session | yes |
| `/goal [condition\|clear]` | Keep working across turns until a condition holds | yes |
| `/heapdump` | Heap snapshot (hidden until typed in full) | hidden |
| `/help` | Help and commands | yes |
| `/hooks` | View hook configurations | yes |
| `/ide` | IDE integrations and status | yes |
| `/import [codex\|gemini\|cursor]` | Import configuration from other agents | no |
| `/init` | Generate `CLAUDE.md` | yes (listed as skill) |
| `/insights` | HTML report on recent sessions | yes |
| `/install-github-app`, `/install-slack-app` | Integrations | no |
| `/keybindings` | Open the keybindings file | yes |
| `/list-agents` (`/peers`) | List subagents, teammates and sessions that can be messaged | yes |
| `/login`, `/logout` | Account | yes |
| `/loop [interval] [prompt]` (S) | Repeat a prompt while the session stays open | yes |
| `/mcp [reconnect\|enable\|disable …]` | MCP servers and OAuth | yes |
| `/memory` | Edit CLAUDE.md files, auto-memory toggle and entries | yes |
| `/mobile` (`/ios`, `/android`) | QR code for the mobile app | yes |
| `/model [model]` | Switch model; picker with effort arrows; `s` = this session only | yes |
| `/output-style [style]` | List or switch output style | yes |
| `/passes`, `/privacy-settings`, `/upgrade`, `/usage-credits`, `/rate-limit-options`, `/stickers`, `/radio`, `/powerup` | Account and miscellany | `/stickers`, `/radio`, `/powerup` only |
| `/permissions` | Allow/ask/deny rules, directories, recent auto-mode denials | yes |
| `/plan [description]` | Enter plan mode | yes |
| `/plugin [subcommand]` | Plugin manager | yes |
| `/plugin-authoring` (S) | Reference for writing a mod | yes |
| `/pr-comments` | Removed in 2.1.91 | no |
| `/recap` | One-line session summary | yes |
| `/release-notes` | Changelog picker | yes |
| `/reload-plugins [--force]`, `/reload-skills` | Apply plugin/skill changes without restart | yes |
| `/remote-control` (`/rc`), `/remote-env`, `/teleport` (`/tp`), `/web-setup` | Remote Control and cloud sessions | no |
| `/rename [name]` | Rename session (auto-name without argument) | yes |
| `/restart` | Restart and resume, applying an update | no |
| `/resume [session]` | Resume by id/name or open the picker | yes |
| `/rewind` (`/checkpoint`, `/undo`) | Rewind conversation and/or code, or summarise | yes |
| `/run` (S), `/run-skill-generator` (S), `/verify` (S) | Launch and verify the project's app | yes |
| `/sandbox` | Sandbox configuration; description shows live state (`◯ sandbox disabled`) | yes |
| `/schedule` (`/routines`) | Cloud scheduled tasks | no |
| `/scroll-speed` | Wheel speed (fullscreen only) | no |
| `/security-review` | Security review of branch changes | yes |
| `/setup-bedrock`, `/setup-vertex` | Provider wizards (hidden until env set) | no |
| `/ship …` (S), `/steward …` (S) | Commit, push, PR, review, watch | no |
| `/simplify [target]` (S) | Cleanup review and fixes | yes |
| `/skill-doctor` | Skill context cost and usage | no |
| `/skills` | List skills; `t` sort by tokens; Space/Enter cycle visibility | yes |
| `/status` | Settings dialog, Status tab | yes |
| `/statusline` | Configure the status line (agent-driven) | yes (listed as skill) |
| `/stop` | Stop the attached background session | no |
| `/subtask <task>` | Forked background subagent with full context | yes |
| `/tasks` (`/bashes`) | Background work in this session | yes |
| `/team-onboarding` | Onboarding guide from usage | yes |
| `/terminal-setup` | Install Shift+Enter binding / terminal tweaks | yes |
| `/theme` | Theme picker (auto, light/dark, daltonized, ANSI, custom) | yes |
| `/tui [classic\|fullscreen]` | Set renderer and relaunch | yes |
| `/ultraplan` | Removed | no |
| `/ultrareview` | Cloud multi-agent review (alias of `/code-review ultra`) | no |
| `/update-config [request]` (S) | Edit `settings.json` by description | yes |
| `/usage` | Session cost, plan limits, activity | yes |
| `/vim` | Removed in 2.1.92; use `/config` → Editor mode | no |
| `/voice [hold\|tap\|off]` | Voice dictation | no |
| `/workflow-authoring` (S), `/workflows` | Dynamic workflows reference and progress view | yes |

Mechanisms around commands:

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Custom command file | `.claude/commands/<name>.md` with `description`, `argument-hint`; `$ARGUMENTS` substituted; listed with `(project)` suffix | `/name args` | Observed-new (T-CMD-02) |
| Skill | `.claude/skills/<name>/SKILL.md`; model loads it when the description matches; shown as `● Skill(name)` / `⎿ Loaded skill`; also runnable as `/name` | natural language or `/name` | Observed-new (T-SKILL-01) |
| Skill stacking | Up to six skills at the start of one message | `/a /b text` | Documented (commands) |
| MCP prompts as commands | Listed as `/server:prompt (MCP)` with argument list; real name is `/mcp__server__prompt` | `/` menu + Tab | Observed-new (T-MCP-02) |
| Plugin commands | Namespaced `/plugin:name` | `/plugin:name` | Observed (UX §11.5); Help (T-PLUG-01) |
| Menu matching rules | Highlight only on name/alias match; typo → nothing highlighted; hidden commands need full name | typing | Documented (commands) |
| Unknown command | `● Unknown command: /x` without contacting the model | submit | Observed (UX §11.5); Observed-new (T-MCP-02) |
| Key-bound commands | Any command can be bound: `command:<name>` | `keybindings.json` | Documented (keybindings) |
| Disable all | No skills or commands | `--disable-slash-commands` | Help |

### 2.5 Keybindings

Defaults observed in the first study are in `docs/tui/ux-research.md` §7 (57 rows, 40 pressed).
Additions and the customisation mechanism, from Documented (interactive-mode, keybindings):

| Key | Context | Action (`namespace:action`) | Evidence |
|---|---|---|---|
| Ctrl+C | Global | `app:interrupt` — interrupt; clear input; second press exits. Reserved | Observed (UX §7) |
| Ctrl+D | Global | `app:exit` twice within 800 ms; deletes char when text present. Reserved | Observed (UX §7) |
| Ctrl+T | Global | `app:toggleTodos` | Observed (UX §7) |
| Ctrl+O | Global | `app:toggleTranscript` | Observed (UX §7) |
| (unbound) | Global | `app:redraw` | Documented |
| Ctrl+R | Chat | `history:search` | Observed (UX §7) |
| Up / Down, Ctrl+P / Ctrl+N | Chat | `history:previous` / `history:next` | Observed (UX §7) |
| Esc | Chat | `chat:cancel` | Observed (UX §7) |
| Ctrl+L, Cmd+K | Chat | `chat:clearInput`, `chat:clearScreen` (redraw) | Documented |
| Ctrl+X Ctrl+K | Chat | `chat:killAgents` (twice within 3 s) | Documented |
| Shift+Tab (Alt+M on some Windows) | Chat | `chat:cycleMode` | Observed (UX §7) |
| Alt+P | Chat | `chat:modelPicker` | Documented |
| Alt+O | Chat | `chat:fastMode` | Documented |
| Alt+T | Chat | `chat:thinkingToggle` | Documented |
| Enter | Chat | `chat:submit` | Observed (UX §7) |
| Ctrl+X Enter | Chat | `chat:queueSubmit` | Documented |
| Ctrl+Enter, Ctrl+X Ctrl+S | Chat | `chat:sendNow` | Documented |
| Ctrl+J | Chat | `chat:newline` | Observed (UX §7) |
| Ctrl+_ , Ctrl+Shift+- | Chat | `chat:undo` | Observed (UX §7) |
| Ctrl+G, Ctrl+X Ctrl+E | Chat | `chat:externalEditor` | Documented |
| Ctrl+S | Chat | `chat:stash` | Observed (UX §7) |
| Ctrl+V (Alt+V) | Chat | `chat:imagePaste` | Documented |
| Space (hold/tap) | Chat | `voice:pushToTalk` | Documented |
| Ctrl+X Ctrl+A, Ctrl+X Tab | Chat | `abovePrompt:toggle`, `abovePrompt:focus` | Documented |
| Tab / Esc / Up / Down | Autocomplete | `autocomplete:accept/dismiss/previous/next` | Observed (UX §7) |
| Enter / Esc / Up / Down / Space | Confirmation | `confirm:yes/no/previous/next/toggle` | Observed (UX §7, §10.3) |
| Tab | Confirmation | `confirm:nextField` (comment field on Yes/No) | Observed (UX §10.3) |
| Shift+Tab | Confirmation | `confirm:cycleMode` (select "allow for session") | Documented |
| Ctrl+E; q, Ctrl+C, Esc | Transcript | `transcript:toggleShowAll` (classic); `transcript:exit` | Documented |
| `/`, n/N, j/k, g/G, `{`/`}`, Ctrl+U/D, Ctrl+B/F, Space/b, `[`, v, `?` | Transcript (fullscreen) | Search, navigation, write to scrollback, open in editor, help | Documented (fullscreen) |
| Ctrl+R / Esc, Tab / Ctrl+C / Enter / Ctrl+S | HistorySearch | next / accept / cancel / execute / cycleScope | Observed (UX §11.3) partly |
| Ctrl+B, Ctrl+X Ctrl+B | Task | `task:background` | Documented |
| Ctrl+T | ThemePicker | `theme:toggleSyntaxHighlighting` | Documented |
| Tab, Right / Shift+Tab, Left | Tabs | `tabs:next` / `tabs:previous` | Observed (UX §10.4) |
| Right / Left / Backspace, Delete / Down, Esc | Attachments | next / previous / remove / exit | Documented |
| Right, Left, Up, Down, Enter, Esc, x | Footer | navigate footer items, open, clear, `footer:close` (stop agent/workflow) | Observed (UX §9.3) partly; Observed-new (T-MON-02) |
| Left/Right, Up/K, Down/J, Esc | DiffDialog | sources, files, dismiss; pager keys in detail view | Documented |
| Ctrl+X B; Ctrl+Up/Down | DiffPanel / Global | `app:cycleDiffBase`; file list scroll | Documented |
| Left / Right / s | ModelPicker | effort down / up / this session only | Documented |
| Left / Right / Tab / s | EffortSlider | effort down / up / ultracode / session only | Documented |
| Down,J,Ctrl+N / Up,K,Ctrl+P / PgUp / PgDn / Home / End / Enter / Esc | Select | generic list navigation | Documented |
| Space / I / F | Plugin | toggle / install / favourite | Documented |
| Tab, Shift+Tab, Enter, Esc, Up, Down | AbovePrompt | focus and press controls in the mod band | Documented |
| Up/Down/PgUp/PgDn/Home/End; Ctrl+X arrows; Ctrl+X X | Pane | scroll, grow/shrink, close a mod pane | Documented |
| `/`, R, F, Enter/Space, Esc | Settings | search, retry usage, apply usage fix, change, close | Documented |
| Ctrl+S, Ctrl+T, Ctrl+F, Ctrl+R, Ctrl+Up/Down | Agents | agent view: grouping, pin, find, rename, group jump | Documented |
| PgUp/PgDn, Ctrl+Home/End, wheel, Ctrl+Shift+C, Shift+arrows | Scroll (fullscreen) | scrolling and selection | Documented |

| Mechanism | Detail | Evidence |
|---|---|---|
| Keybindings file | `~/.claude/keybindings.json`: `bindings` array of `{context, bindings: {keystroke: action\|null}}`; hot-reloaded; opened with `/keybindings`; JSON schema published | Documented (keybindings) |
| Contexts (27) | Global, Chat, Autocomplete, Settings, Confirmation, Tabs, Help, Transcript, HistorySearch, Task, ThemePicker, Attachments, Footer, MessageSelector, DiffDialog, DiffPanel, ModelPicker, EffortSlider, Select, Plugin, AbovePrompt, AbovePromptInput, AbovePromptSelect, Pane, PaneField, Agents, Scroll | Documented (keybindings) |
| Chords | Two-stroke chords on a prefix (default prefix Ctrl+X); a chord reserves its prefix | Documented (keybindings) |
| Unbind | Set the keystroke to `null` | Documented (keybindings) |
| Reserved | Ctrl+C, Ctrl+D, Ctrl+M, Ctrl+[, Ctrl+I, Ctrl+H, Caps Lock | Documented (keybindings) |
| Not remappable | Text-editing keys (Ctrl+A/E/K/U/W/Y, Alt+B/F/D) and vim keys | Documented (interactive-mode) |
| Bare-letter bindings | Still type in text fields | Documented (keybindings) |
| Validation | TODO (section not read) | Documented (keybindings) |

### 2.6 Conversation rendering and streaming

All rows: Observed (UX §8, Anim §4.6) unless noted. Not repeated here: message layout, markdown
table, colour vocabulary, turn summary line, block streaming (one wrapped line per frame).

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Detailed transcript | Global toggle; per-message `<time> <model>` stamps; reasoning as `∴` lines; expands collapsed MCP calls and cross-session messages | Ctrl+O | Observed (UX §8.1, §9.2); Documented (interactive-mode) |
| Per-item expand (fullscreen) | Click a collapsed tool result to expand/collapse | mouse | Documented (fullscreen) |
| Transcript search (fullscreen) | `less`-style search and navigation in transcript mode | Ctrl+O then `/` | Documented (fullscreen) |
| Dump to scrollback / editor | Write whole conversation to native scrollback, or open in `$EDITOR` | `[`, `v` in transcript mode | Documented (fullscreen) |
| Issue and PR links | `owner/repo#123` becomes a hyperlink; PR/MR badge in footer with review-state colour | automatic | Documented (interactive-mode) |
| Session recap | One-line recap after ≥3 min away and unfocused; ≤400 chars | automatic; `/recap` | Documented (interactive-mode) |
| Syntax highlighting toggle | In the theme picker | Ctrl+T in `/theme` | Documented (interactive-mode) |
| Hyperlinks (OSC 8) | Links wrapped; `FORCE_HYPERLINK` override | automatic | Observed (UX §8.2); Documented |

### 2.7 Thinking, effort, model, fast mode

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Thinking display | Folded into the activity group (`Thought for Ns`); summaries in detailed view | Ctrl+O | Observed (UX §9.2) |
| Thinking escalation | Wording and colour ramp after 10 s | automatic | Observed (Anim §4.3) |
| Thinking toggle | Enable/disable extended thinking (no effect on always-thinking models) | Alt+T | Documented (interactive-mode) |
| Effort level | `low`…`xhigh`, `max`, `auto`; slider; session-only with `s`; `ultracode` | `/effort`, `--effort`, arrows in `/model` | Documented (commands, keybindings). Header showed `xhigh effort` (T-LAUNCH-01) |
| `ultrathink` keyword | Raises one turn to `xhigh`; rainbow highlight | typing | Claim (S27, S38). TODO verify |
| Model picker | Switch model; saved as default; `s` = this session only; cache warning | `/model`, Alt+P, `--model` | Observed (UX capture 24); Documented (commands) |
| Mid-turn model change | New model applies from the next request in the turn | `/model` while busy | Documented (interactive-mode) |
| Fast mode | Toggle; applies from next turn | `/fast`, Alt+O | Documented (fast-mode). TODO detail |
| Fallback model | Ordered fallbacks when the main model is busy | `--fallback-model` | Help |
| Advisor | Second model consulted at key moments | `/advisor` | Documented (advisor). TODO |

### 2.8 Tool display

All rows Observed (UX §9) unless noted: `● Name(arg)` header, `⎿` results, status-coloured bullet,
three-line shell preview with `… +N lines (ctrl+o to expand)`, numbered diffs with word-level
emphasis, grouping of reads/searches/thinking into one line, live tail for running commands.

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| MCP tool call line | While running: `● Calling <server>… (ctrl+o to expand)`; collapsed as `Called <server> N times` | automatic | Observed-new (T-MCP-03); Documented (interactive-mode) |
| Skill load line | `● Skill(name)` / `⎿ Loaded skill` | automatic | Observed-new (T-SKILL-01) |
| Monitor line | `● Monitor(description)` / `⎿ Monitor started · task <id> · timeout 1m` | automatic | Observed-new (T-MON-01) |
| Task checklist | To-do list in the status area, up to five visible, persists across compaction | Ctrl+T | Documented (interactive-mode). Empty on this model (UX §7) |
| Built-in tool list | TODO — see `handoff/digest-extensions-partial.md` §12 (unreviewed) | — | Documented (tools-reference) |

### 2.9 Permissions and modes

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Prompt anatomy and variants | Title, description, subject, reason, question, options, key hints | automatic | Observed (UX §10) |
| MCP tool prompt | Title `Tool use`; `<server> — <Tool Title>: (MCP)`; arguments; `About the …` description | automatic | Observed-new (T-MCP-03, capture 03) |
| Monitor prompt | Title `Monitor`; description; command; `don't ask again for Bash(<command>)` | automatic | Observed-new (T-MON-01, capture 04) |
| Modes | `default` (Manual), `acceptEdits`, `plan`, `auto`, `dontAsk`, `bypassPermissions`; table of what runs without asking | Shift+Tab; `--permission-mode`; `permissions.defaultMode` | Observed (UX §10.4); Documented (permission-modes) |
| Cycle order | From `auto` → `default` → `acceptEdits` → `plan`; optional modes after `plan` (bypass, then auto); `dontAsk` never in cycle | Shift+Tab | Observed (UX §10.4); Documented |
| Auto mode | Classifier reviews actions; default start mode since 2.1.283; pauses after 3 consecutive / 20 total blocks; 2-minute countdown prompt | mode | Documented (permission-modes) |
| Auto mode degraded on a gateway | Dialog: stay in auto and approve each action / leave for accept edits / cancel; then prompts default to **No** | automatic | Observed (UX §1.6); Observed-new (T-MODE-01) |
| "Switch to auto/accept edits" options in prompts | Approve and change mode in one step | prompt option | Observed (UX §10.2) |
| Recently blocked | Auto-mode denials listed for approval/retry | `/permissions` tab | Observed (UX §10.4); Documented |
| Protected paths | Per-mode rule for writes to repo state and Claude configuration | automatic | Documented (permission-modes) |
| Critical-path removals | `rm`/`rmdir` on critical paths always prompt or deny, with time limit in auto/bypass | automatic | Documented (permission-modes) |
| Rules UI | Tabs: Recently blocked · Allow · Ask · Deny · Auto mode · Workspace; search; add rule | `/permissions` | Observed (UX §10.4) |
| Rule files | `permissions.allow/ask/deny` in settings at user/project/local/managed scope | settings | Observed-new (T-LAUNCH-01: project allow rule shown in trust dialog). Rule syntax TODO (digest §13) |
| "Don't ask again" persistence | Writes a rule to project `.claude/settings.local.json` | prompt option | Observed (UX §10.2) |
| Sandboxing | OS-level Bash sandbox; `/sandbox` menu; auto-allow mode | `/sandbox` | Documented (sandboxing). TODO — digest section pending |
| Deny with comment / amend | Tab turns Yes/No into a comment field | Tab | Observed (UX §10.3) |
| Subagent attribution | `· from the <name> agent` in the title | automatic | Observed (UX §9.4) |

### 2.10 Plan mode

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Enter / leave | Shift+Tab, `/plan [description]`, `--permission-mode plan`, `defaultMode: plan` | — | Observed (UX §10.4); Documented (permission-modes) |
| Behaviour | Reads and explores, writes a plan, does not edit; shell commands classifier-reviewed or prompted | — | Documented (permission-modes) |
| Approval dialog | `Ready to code?` with plan as markdown; options: yes + auto mode / yes + manual edits / keep planning; Ctrl+G edits plan in editor; optional "clear context" option (`showClearContextOnPlanAccept`) | automatic | Observed (UX §10.4, capture 47); Documented |
| Plan file | Stored under `~/.claude/plans/` | — | Observed (UX §1.5) |
| Title from plan | Accepting names the session | automatic | Documented (sessions) |
| `opusplan`-style model split | TODO | — | Documented (model-config). TODO |

### 2.11 Sessions

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Resume picker | Rows with title, age, branch, size; search; preview (Space); rename (Ctrl+R); all projects (Ctrl+A); worktrees (Ctrl+W); branch filter (Ctrl+B); paste a PR URL to find its session | `/resume`, `claude -r` | Observed (UX §13.1); Documented (sessions) |
| Naming | `-n`, `/rename`, generated title, default `<dir>-<2 chars>` | — | Documented (sessions) |
| Branch | Copy conversation and switch into it; grants and background work follow | `/branch [name]`, `--fork-session` | Documented (sessions) |
| Fork to background | Copy into a background session, keep working here | `/fork` | Documented (agent-view) |
| Rewind menu | One row per prompt with code-change note | Esc Esc (empty input), `/rewind` | Observed (UX §13.1, capture 48) |
| Rewind actions | Restore code and conversation / conversation / code / summarise from here / summarise up to here / never mind; prompt restored to input | menu | Documented (checkpointing). Not exercised |
| Checkpoint limits | 100 per session; file-edit tools only; Bash-only changes, most subagent edits, symlinks not restored; ~30-day retention | — | Documented (checkpointing) |
| Clear | New session; old one resumable; previous-session entry in rewind menu | `/clear [name]` | Observed (UX §13.1); Documented |
| Export | Plain text to file or clipboard | `/export [file]` | Documented (sessions) |
| Copy | Last or Nth response; block picker | `/copy [N]` | Documented (commands) |
| Compact | Summarise with optional focus | `/compact [instructions]` | Observed error only (UX §1.6) |
| "Resume this conversation?" dialog | Usage estimate before resuming a long conversation | automatic | Documented (sessions) |
| Two terminals on one session | Both write one transcript; messages can go missing | — | Documented (sessions) |
| Background sessions and agent view | Supervisor process hosts sessions; table grouped by state; peek/reply; attach/detach; pin; filters; worktree isolation; shell commands `attach`, `logs`, `stop`, `respawn`, `rm`, `daemon …`; research preview | `claude agents`, `←` on empty prompt, `/background`, `--bg` | Documented (agent-view). Footer counter Observed (UX §12.1). Not opened (another researcher's subject) |
| Remote Control, cloud, teleport, desktop, mobile | TODO — digest pending | `/remote-control`, `/teleport`, `/desktop` | Documented (remote-control, …). TODO |
| Move working directory | Keep conversation, change cwd | `/cd`, `/add-dir` | Documented (commands) |

### 2.12 Context and memory

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Context view | Glyph grid and per-category table | `/context [all]` | Observed (UX §12.2) |
| Auto-compact window | Threshold configurable | `/autocompact`, `--autocompact`, `CLAUDE_CODE_AUTO_COMPACT_WINDOW` | Documented (commands); Help |
| Targeted summarise | From/up to a chosen message | rewind menu | Documented (checkpointing) |
| Project memory | `CLAUDE.md` in the project loaded at start | file | Observed-new (T-LAUNCH-01: session started with a project `CLAUDE.md`; effect on answers not tested) |
| Memory dialog, rules, AGENTS.md, auto memory, `/init` | TODO — `handoff/digest-extensions-partial.md` §11 (unreviewed) | `/memory`, `/init` | Documented (memory) |

### 2.13 Cost, usage, status

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Settings dialog tabs | Status · Config · Usage · Stats | `/status`, `/config`, `/usage` | Observed (UX §12.2) |
| Token counter beside spinner | `↓ N tokens` while a turn runs | automatic | Observed (Anim §4.4) |
| Usage-limit wait | Waits and continues automatically at reset; countdown lines; Esc cancels; max three automatic continuations | automatic; `/rate-limit-options` | Documented (interactive-mode) |
| Usage dialog detail, rate-limit display | TODO — digest | `/usage` | Documented (costs). TODO |

### 2.14 Subagents, background shells, tasks

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Subagent lifecycle, switcher, transcript view, attribution | See first study | automatic; Down | Observed (UX §9.4) |
| Project subagent file | `.claude/agents/<name>.md` (name, description, tools) | file | Created in sandbox; **not exercised** (TODO) |
| Background shell | `Running in the background (↓ to manage)`; footer counter; list; detail with live output; `x` stops | model choice; Ctrl+B | Observed (UX §9.3) |
| Auto-background on timeout | Command reaching its timeout moves to background (not `sleep`) | automatic | Documented (interactive-mode) |
| Limits | 5 GB output cap; memory-pressure reaping when idle 30 min; cleaned up at exit; no time limit in attended sessions | automatic | Documented (interactive-mode) |
| Stop all agents | Twice within 3 s | Ctrl+X Ctrl+K | Documented |
| `/subtask` | Forked background subagent with full conversation | `/subtask <task>` | Documented (commands) |
| Agent teams | TODO — digest section pending | — | Documented (agent-teams). TODO |
| Workflows | Dynamic workflows; progress view | `/workflows` | Documented (workflows). TODO |

### 2.15 Monitor (background watches that wake the agent)

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Monitor tool | Runs a command in the background; each output line is fed back to the model as an event | model tool call (`Monitor`) on request | Observed-new (T-MON-01); Documented (tools-reference) |
| Works on this gateway | `gpt-6-luna` called `Monitor` when asked plainly | prompt | Observed-new (T-MON-01) |
| Permission | Prompt titled `Monitor`; Bash rules apply; "don't ask again" offers a `Bash(<command>)` rule; a `PreToolUse` hook with matcher `Bash` fired for the Monitor call with `tool_name` = `Bash` | automatic | Observed-new (T-MON-01, T-HOOK-01); Documented |
| Start line | `⎿ Monitor started · task <id> · timeout 1m` (timeout chosen by the model) | automatic | Observed-new (T-MON-01) |
| Deadline | Default 5 min, max 30 min, max 10 min in `-p`; one notice at the deadline | `timeout_ms` | Documented (tools-reference). Not observed |
| Footer and summary | Footer `1 monitor … ↓ to manage`; turn summary `· 1 monitor still running` | automatic | Observed-new (T-MON-01) |
| Event entries | `● Monitor event: <line> · <description>` in the transcript | automatic | Observed-new (T-MON-01, capture 05) |
| Wake-up | An event arriving while idle starts a new model turn; events arriving during a turn are batched into the next one (3 events → one reply) | automatic | Observed-new (T-MON-01) |
| Every batch costs a turn | Told to stay silent, the model was still invoked per batch and answered | automatic | Observed-new (T-MON-02) |
| Stream end | `● Monitor "<description>" stream ended`, then a model turn | process exit | Observed-new (T-MON-01) |
| List and detail | Down → `enter to view tasks` → `Background / 1 monitor / ● <description> running`; detail: title, `monitor`, Status, Runtime, Script, bordered Output box, `Showing N lines` | Down, Enter, ← | Observed-new (T-MON-02, capture 06) |
| Stop by user | `x` in list or detail; `● Task "<description>" was stopped by the user` appended at the next turn boundary | `x` | Observed-new (T-MON-02, capture 09) |
| Stop by model | `TaskStop`; asking Claude to cancel | prompt | Documented. Not exercised |
| WebSocket source | `ws` input instead of `command`; text frames are events; private addresses denied | tool input | Documented (tools-reference) |
| Plugin monitors | `monitors/monitors.json` entries (`name`, `command`, `description`, `when`) start with the session or on skill invoke; interactive sessions only | plugin | Documented (plugins/components, plugins/manifest-reference). `claude plugin validate` lists them (T-PLUG-01) |
| Failure exit, timeout, behaviour while busy typing, survival across `--continue`/resume | TODO — not run | — | Claim (S60, S61): resume re-arms and fires background work; unverified |

### 2.16 Hooks, skills, plugins, MCP

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Hooks in project settings | `hooks.<Event>[].{matcher, hooks[].{type: command, command}}` in `.claude/settings.json`; receive JSON on stdin | file | Observed-new (T-HOOK-01) |
| Events seen firing | `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `Notification`, `Stop` | automatic | Observed-new (T-HOOK-01) |
| Hook status in spinner | Hook status text with `n/m` counter inside the spinner parentheses | automatic | Observed (UX §1.4) |
| Hook list, other events, hook types, decisions | TODO — digest section pending | `/hooks` | Documented (hooks). TODO |
| Plugin contents | Manifest `.claude-plugin/plugin.json` (only `name` required); `skills/`, `commands/`, `agents/`, `hooks/hooks.json`, `monitors/monitors.json`, `output-styles/`, themes, workflows, `bin/` executables, MCP and LSP servers | directory layout | Documented (plugins/components); Help (T-PLUG-01) |
| Namespacing | `plugin:skill`, `plugin:command`, `plugin:agent`, `plugin:style` | automatic | Help (T-PLUG-01: validator "Provides" list) |
| Marketplace | `.claude-plugin/marketplace.json` (`name`, `owner`, `plugins[].{name, source, description}`) | file | Help (T-PLUG-01: validation passed with warnings) |
| Plugin CLI | `configure`, `details`, `disable`, `enable`, `eval`, `init`, `install`, `list`, `marketplace {add,list,remove,update}`, `prune`, `restore-set-aside`, `tag`, `test`, `uninstall`, `update`, `validate` | `claude plugin …` | Help (T-PLUG-02) |
| Scopes | Install `--scope user\|project\|local` (default user); marketplace add `--scope user\|project\|local` | CLI | Help (T-PLUG-02) |
| Session-only plugin | Load from a directory, zip or URL without installing | `--plugin-dir`, `--plugin-url` | Help. Not exercised (TODO, planned route for hands-on) |
| Validator | Lists what a plugin provides, undeclared network hosts, and plugin-directory submission problems (README length, licence, icon) | `claude plugin validate <path>` | Observed-new (T-PLUG-01, capture 08) |
| `/plugin` UI, install/trust prompts, updates, pinning, mods | TODO — `handoff/digest-extensions-partial.md` §3–§4 (unreviewed) | `/plugin` | Documented (plugins/*) |
| MCP project server | `.mcp.json` `mcpServers.<name>.{command,args}`; approval dialog; tools, prompts and resources surfaced | file | Observed-new (T-MCP-01…04) |
| MCP management UI, OAuth, scopes, `claude mcp` | TODO — digest section pending | `/mcp` | Documented (mcp). TODO |

### 2.17 Output styles, status line, themes

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Custom status line | `statusLine: {type: command, command}`; row between composer and built-in footer; works at project scope after trust | settings | Observed (UX §12.3); Observed-new (T-STATUS-01) |
| Status line input | JSON on stdin; fields seen: `session_id`, `transcript_path`, `cwd`, `effort.level`, `model.{id,display_name}`, `workspace.{current_dir,project_dir,added_dirs}`, `version`, `output_style.name`, `cost.{total_cost_usd,total_duration_ms,total_api_duration_ms,total_lines_added,total_lines_removed}`, `context_window.{total_input_tokens,total_output_tokens,context_window_size,current_usage,used_percentage,remaining_percentage}`, `exceeds_200k_tokens`, `fast_mode`, `thinking.enabled` | automatic | Observed-new (T-STATUS-01). `used_percentage` was null before the first response |
| Output styles | Built-ins Default, Proactive, Concise, Explanatory, Learning; custom `.claude/output-styles/<name>.md` | `/output-style [style]` | Documented (output-styles). Custom file created; **not exercised** (TODO) |
| Themes | auto, light/dark, daltonized, ANSI, custom theme files | `/theme` | Observed (UX capture 01); Documented (terminal-config). TODO detail |

### 2.18 Terminal integration, notifications, accessibility, diagnostics

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Terminal title | Set once to `✳ Claude Code`; session name in title | automatic | Observed (UX §13.2) |
| tmux awareness | Hints (focus-events, doubled Ctrl+B); no tmux management | automatic | Observed (UX §13.2) |
| Terminal setup | Shift+Enter binding installer and per-terminal tweaks | `/terminal-setup` | Documented (commands) |
| Notifications (bell, OSC), progress bar | TODO — digest | settings | Documented (terminal-config). `Notification` hook fired on permission prompts (T-HOOK-01) |
| Reduced motion | Static bullet; no shimmer/blink | `/config`; `prefersReducedMotion` | Observed (Anim §6) |
| Screen-reader mode | Flat text, no borders or animation; always classic renderer | `--ax-screen-reader` | Help; Documented (accessibility). TODO detail |
| Animations | Spinner loop, shimmer, pulse, blink, tickers, single-frame transitions | automatic | Observed (Anim §2–§5) |
| Suspend | Suspend to shell | Ctrl+Z | Documented |
| Doctor | Setup checkup | `/doctor`, `claude doctor` | Documented; Help |
| Debug log | `~/.claude/debug/<session-id>.txt` | `/debug`, `--debug`, `--debug-file` | Documented (checkpointing, interactive-mode); Help |
| Feedback | Consent screen | `/feedback`, `/bug` | Documented (commands) |
| Update | `claude update`; `/restart` applies an installed update; release notes picker | — | Help; Documented (commands) |
| Purge project data | Deletes a project's transcripts, tasks, file history and its entry in `~/.claude.json` | `claude purge [path]` | Help |

### 2.19 Headless and other surfaces

TODO. Flags known from Help: `-p`, `--output-format text|json|stream-json`, `--input-format`,
`--include-partial-messages`, `--include-hook-events`, `--json-schema`, `--max-budget-usd`,
`--permission-prompts host|none`, `--no-session-persistence`, `--replay-user-messages`,
`--forward-subagent-text`. Partial tables: `handoff/digest-platform-partial.md` (unreviewed).

---

## 3. Distinctive features worth considering for Craft

1. **Monitor: event-driven wake-ups.** A background command's output lines become transcript events
   that start a turn, with batching while busy. It turns polling into push and is the closest
   analogue to what a daemon-owned runtime should do natively.
2. **Background session supervisor and agent view.** Detach with one key, table grouped by "needs
   input / working / completed", peek-and-reply without attaching. Craft's daemon already owns
   sessions; this is the UI it lacks.
3. **Trust dialog that enumerates what the folder pre-approves.** Permissions, hooks and MCP servers
   are named before anything loads.
4. **Checkpoint menu with five actions**, including summarise from/up to a message — rewind and
   targeted compaction share one surface.
5. **Queue semantics.** Queue, take back, send now, queue-only submit, and mid-turn delivery after
   tool calls.
6. **Keybinding model.** 27 named contexts, `namespace:action` names, chords, `null` unbinding,
   hot reload, `command:<name>` bindings.
7. **Permission prompt that can change mode** ("yes, and switch to accept edits/auto") and Tab to
   attach a comment to either answer.
8. **Status line as an external command fed JSON** — trivial to extend, no plugin API needed.
9. **Plugin packaging with a validator** that lists every provided component and flags undeclared
   network hosts.
10. **Fullscreen transcript mode** with search and a key that writes the conversation back to
    native scrollback.
11. **Per-turn diff sources** (`T1`, `T2`, …) in `/diff`, and an `ask` action that attaches a file's
    diff to the next prompt.
12. **`/btw` side questions** answered from context without entering history.
13. **Usage-limit wait** that resumes the task automatically.
14. **Stash (Ctrl+S)** preserving cursor, pastes and input mode; cleared-draft recovery with Up.
15. **Focus view** for a quiet "prompt, summary, answer" display.

## 4. Weaknesses

| Weakness | Evidence |
|---|---|
| Composer has no height limit; a tall draft leaves the screen (classic) | Observed (UX §11.1) |
| Re-printing on resize / view toggles duplicates content in scrollback (classic) | Observed (UX §8.3); Claim (S16, S17) with scripted repro |
| Fullscreen breaks native search, selection and tmux copy mode; needs workarounds | Documented (fullscreen); Claim (S45) |
| More flicker under tmux ≤3.6 (no synchronized output) | Documented (fullscreen); Claim (S15, S18) |
| Footer omits model, directory, branch and tokens by default | Observed (UX §12.1) |
| MCP prompt menu label (`/toy:greet (MCP)`) is not the accepted command name (`/mcp__toy__greet`); typing the label gives "Unknown command" | Observed-new (T-MCP-02) |
| Monitor events invoke the model for every batch even when no reply is wanted | Observed-new (T-MON-02) |
| `@` completion offers paths outside the working directory (user-level skill files) | Observed (UX §11.5); Observed-new (T-MCP-04) |
| Auto mode depends on a server-side classifier; unusable through a gateway | Observed (UX §1.6); Observed-new (T-MODE-01) |
| One session in two terminals corrupts the transcript | Documented (sessions) |
| Checkpoints do not cover Bash-only changes or most subagent edits | Documented (checkpointing); Claim (S33) |
| No destructive-action emphasis for ordinary `rm` | Observed (UX §10.2). Critical-path removals do get a dedicated prompt (Documented) |
| Input lag growing with session length; plugin supply-chain risks; stale marketplace caches | Claim (S19, S21; S12–S14; S40, S41). Unverified |

## 5. Mapping hints for Craft

See `docs/tui/claude-code-parity.md` for the row-by-row matrix. Summary:

| Feature | Craft needs |
|---|---|
| Fullscreen renderer, scrolling, search, mouse | TUI only |
| Composer features (stash, history search, paste collapse, external editor) | TUI only |
| Keybinding contexts and user file | TUI only |
| Queue / take back / send now | TUI + existing `turn.start{queue_if_busy}`, `turn.cancel`, `turn.steer`; runner must honour the steer inbox |
| Permission modes and plan mode | Daemon: session-level approval mode and plan mode enforcement |
| Rewind with file restore | Daemon: checkpoint restore of file changes (`checkpoint.*` exists for create/list) |
| Summarise from/up to, `/compact` | Daemon: manual compaction trigger with a range |
| Model/effort switching | Daemon: durable session-level model and effort |
| `@` completion, `/diff` | Daemon: workspace file listing and workspace diff |
| Monitor | Daemon: event-triggered turn from a managed process (`process.*` exists; missing output-line trigger, durable monitor record, deadline) |
| Agent view | TUI over `session.list`/`session.tree`; daemon already hosts sessions |
| Hooks, skills, plugins, MCP | Daemon extension points (planned, not built) + TUI listing UIs |
| Status line command | TUI only (feed JSON built from protocol state) |

## 6. Open questions and unverified items

- Everything marked TODO above; the digest files in `handoff/` cover most of it but were not
  reviewed against the source pages.
- Whether a Monitor requested with `timeout_ms` above the model's default is honoured, and what the
  deadline notice looks like.
- Whether monitor event deliveries fire `UserPromptSubmit` (the hook log shows 22 such entries for
  about 7 typed prompts in the session; not isolated).
- Monitor and background shells across `--continue`/`--resume` (Claim S60, S61).
- Fullscreen renderer behaviour (never exercised in any of the three studies).
- Rewind/restore, `/branch`, `/export`, `/btw`, `/goal`, `/loop`, output styles, subagent files,
  hooks deny path, permission rule precedence, headless output formats: planned trials not run.
