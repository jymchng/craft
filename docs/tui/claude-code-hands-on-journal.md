# Claude Code hands-on journal

- Status: **complete for this study (two rounds, 2026-12-01).** Round 1: 18 trials (§2.1-§2.6). Round 2:
  33 trials (§2.7). §3 lists what could not be done; §5 lists residual trials.
- Subject: Claude Code 2.1.333, classic renderer, through tmux
- Companion documents: `docs/research/tui/claude-code-tui-features.md` (inventory),
  `docs/tui/claude-code-parity.md` (parity matrix)
- Captures: `docs/research/tui/captures/claude-code/` (sanitised: shell prompt lines, logo art,
  session ids and user-installed skill rows removed; the sandbox path is written `<sandbox>`)

Result vocabulary: **confirmed** (matches the cited claim), **differs** (works, but not as the
claim or the UI states), **not reproducible here** (could not be triggered on this machine or
gateway), **observed** (no prior claim; new observation).

## 1. Environment

| Item | Value |
|---|---|
| Launch command (typed into a pane, one line) | `ANTHROPIC_BASE_URL=http://127.0.0.1:18765 ANTHROPIC_AUTH_TOKEN=unused ANTHROPIC_SMALL_FAST_MODEL=gpt-6-luna CLAUDE_CODE_AUTO_COMPACT_WINDOW=1050000 CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK=1 claude --model gpt-6-luna` |
| Extra flags or variables used | None. One interactive session only |
| tmux | Dedicated server `tmux -L craft-tuires-cc`, one window 120x40; started with every `CLAUDE*` and `ANTHROPIC*` variable of the parent harness removed (`env \| grep -c '^CLAUDE'` printed `0` in the pane); `TERM=tmux-256color`. Server killed at the end |
| Working directory | `/root/.cache/craft-tui-research/sandbox-cc` (own toy git repository; left in place) |
| Other command lines run outside the TUI | `claude --version`; `claude --help`; `claude plugin --help`; `claude plugin marketplace --help`; `claude plugin install --help`; `claude plugin list --help`; `claude plugin marketplace add --help`; `claude plugin list` and `claude plugin marketplace list` (output only counted, not recorded); `claude plugin validate ./toy-market/plugins/toyplug`; `claude plugin validate ./toy-market` |
| Permission-skipping flags | Never used |
| Agents hub (`claude agents`) | Never opened; no background session created (`/fork`, `/background`, `--bg` avoided because they would appear in another researcher's hub) |

### 1.1 Sandbox contents (all written for this study)

| Path | Purpose |
|---|---|
| `README.md`, `src/calc.py`, `src/test_calc.py`, `Makefile` (`test`, `slow`) | Toy code |
| `tools/ticker.sh COUNT INTERVAL EXIT` | Prints `tick i of COUNT at HH:MM:SS` every INTERVAL s, then `ticker finished`, exits with EXIT |
| `tools/watchdir.sh DURATION` | Bounded loop reporting new files in `logs/` (not used yet) |
| `tools/toy_mcp.py` + `.mcp.json` (server `toy`) | Minimal stdio MCP server: tool `echo_upper`, prompt `greet(who)`, resource `toy://motd` |
| `CLAUDE.md`, `.claude/rules/python.md` | Project memory with a codeword ("marmalade") and a path-scoped rule (not tested yet) |
| `.claude/commands/hello.md` | Custom command using `$ARGUMENTS` |
| `.claude/skills/shout/SKILL.md` | Skill: upper-case a sentence |
| `.claude/agents/line-counter.md` | Subagent definition (not exercised yet) |
| `.claude/output-styles/terse.md` | Output style (not exercised yet) |
| `.claude/settings.json` | `permissions` (allow `Bash(make test)`, ask `Bash(git push *)`, deny `Bash(curl *)`, `Read(./secrets/**)`); `statusLine` command; hooks for `SessionStart`, `UserPromptSubmit`, `PreToolUse` (matcher `Bash`), `PostToolUse` (matcher `Bash\|Edit\|Write`), `Stop`, `Notification`, all running `.claude/hooklog.py` |
| `.claude/hooklog.py` | Appends one line per hook call to `.claude/hook-log.txt`; exits 2 on a `PreToolUse` whose command contains `forbidden-word` (deny path, not triggered yet) |
| `.claude/statusline.sh` | Saves its stdin JSON to `.claude/statusline-input.json`, prints `[sb] <model> \| ctx <n>% \| <dir>` |
| `toy-market/` | Local marketplace (`.claude-plugin/marketplace.json`) with plugin `toyplug`: command `ping`, skill `whisper`, agent `echoer`, output style `haiku`, hook on `UserPromptSubmit`, monitor `plug-ticker`. Validated only; never installed or loaded |
| `.claude/settings.local.json` | Written by Claude Code in trial T-MCP-01 (`enabledMcpjsonServers: ["toy"]`) |

Helper scripts used to drive tmux are in `/tmp/cc-tools/` (not in the repository; described in the
handoff).

### 1.2 Extra command lines run in round 2

| Purpose | Command line (typed in the dedicated tmux server; harness variables scrubbed) |
|---|---|
| Resume the sandbox session | the mandated launch command with ` --continue` appended |
| Project marketplace and plugin | `claude plugin marketplace add ./toy-market --scope project`; `claude plugin install toyplug@toy-market --scope project`; `claude plugin list`; `claude plugin disable toyplug@toy-market --scope project`; `claude plugin uninstall toyplug@toy-market --scope project`; `claude plugin marketplace remove toy-market` (all in a second tmux window of the same server, cwd = sandbox) |
| Headless | the mandated variables + `claude --model gpt-6-luna -p --output-format json --no-session-persistence "<prompt>"`; and `… -p --output-format stream-json --verbose --include-partial-messages --no-session-persistence "<prompt>"` |
| Slash commands that changed state | `/tui fullscreen` then `/tui classic` (user-level `tui` setting, restored); `/config` Editor mode (user-level `editorMode`, restored); `/output-style Terse` then `/output-style default` (project local) |
| Files written outside the sandbox and removed again | `~/.claude/keybindings.json` (created for T-KEY-01, deleted); `~/.claude/plugins/cache/toy-market/` (created by the plugin install, deleted by hand) |
| Not used | any permission-skipping flag; `claude agents`, `/background`, `/fork`, `--bg`; "Move to background and exit" |

Helper scripts used to drive tmux (`t.sh`, `w.sh`, `launch.sh`, `p.sh`, `sv.sh`, …) are saved in
`docs/research/tui/source-notes/tmux-harness/`. The raw scratch notes of round 2 are in
`docs/research/tui/source-notes/round2-trial-notes-scratch.md`.

## 2. Trials

### 2.1 Launch and trust

| Id | Claim + source | Steps | Result | Notes |
|---|---|---|---|---|
| T-CLI-01 | CLI has the flags and subcommands in the docs (Documented: cli-reference) | `claude --help` | observed | 60+ options, 18 subcommands. Not in the first study: `--safe-mode`, `--restricted`, `--bare`, `--bg`, `--plugin-dir`, `--plugin-url`, `--ax-screen-reader`, `--permission-prompts`, `claude purge`, `claude respawn`, `claude auto-mode` |
| T-LAUNCH-01 | Trust dialog asks before loading project config (UX §10.2) | Launch in the new sandbox | confirmed, with new detail | Dialog lists `⚠ This folder pre-approves 1 tool permission in .claude/settings.json: Bash(make test)` and `⚠ This folder configures hooks that can run commands without asking`, plus a line that trusting loads `.claude/settings.json` and `.mcp.json`. Default `No, exit`. Capture 01. Accepted with Down, Enter |
| T-MCP-01 | Project-scope MCP servers need approval (Documented: mcp) | Same launch, next screen | confirmed | `New MCP server found in this project: toy` with three options; default `Continue without using this MCP server`. Chose `Use this MCP server`; Claude Code wrote `enabledMcpjsonServers: ["toy"]` to the sandbox's `.claude/settings.local.json`. Capture 02 |
| T-EXIT-01 | Exit prints a resume command (UX §13.1) | `/exit` | confirmed | `Resume this session with: claude --model gpt-6-luna --resume <id>` |

### 2.2 Status line and hooks

| Id | Claim + source | Steps | Result | Notes |
|---|---|---|---|---|
| T-STATUS-01 | A `statusLine` command gets JSON on stdin and adds a row above the footer (UX §12.3; Documented: statusline) | Project-scope `statusLine` in `.claude/settings.json` | confirmed | Row `[sb] gpt-6-luna \| ctx None% \| sandbox-cc` appeared after trust; became `ctx 2%` after the first response. Field names received are listed in the inventory §2.17. No `rate_limits` field was present (gateway, API billing) |
| T-HOOK-01 | Hooks in settings fire on lifecycle events with JSON input (Documented: hooks) | Six events hooked to a logger; one session of about 7 typed prompts and 2 Monitor calls | confirmed, partly | Log totals: `SessionStart` 1, `UserPromptSubmit` 22, `PreToolUse` 2, `Notification` 4, `Stop` 12, `PostToolUse` 0. `PreToolUse` (matcher `Bash`) fired for both **Monitor** calls with `tool_name` = `Bash` (consistent with survey claim C-44). `Notification` fired at each permission prompt (keys include `message`, `notification_type`). `UserPromptSubmit` count exceeds typed prompts: monitor-event turns probably fire it — **not isolated**. `PostToolUse` never fired because no Bash/Edit/Write tool ran. Payload keys: `SessionStart` → `cwd, hook_event_name, model, session_id, source, transcript_path`; `PreToolUse` → adds `effort, permission_mode, prompt_id, tool_input, tool_name, tool_use_id` |

### 2.3 Commands, skills, MCP

| Id | Claim + source | Steps | Result | Notes |
|---|---|---|---|---|
| T-CMD-01 | `/` lists built-in commands, skills, plugin and MCP commands; some hidden by plan/platform (Documented: commands) | Typed `/`, paged the list with Down (script), collected rows | confirmed | 129 rows: 58 built-in commands, 21 bundled skills/workflows, 2 sandbox items, 1 MCP prompt, the rest user-installed (elided). Absent on this build/session: `/agents`, `/advisor`, `/cost`, `/stats`, `/voice`, `/remote-control`, `/teleport`, `/desktop`, `/schedule`, `/scroll-speed`, `/restart`, `/ship`, `/steward`, `/upgrade`, `/usage-credits`, `/import`, `/skill-doctor`. `/sandbox` shows live state in its description (`◯ sandbox disabled (⏎ to configure)`). Capture 07 |
| T-CMD-02 | `.claude/commands/<name>.md` defines `/name`; `$ARGUMENTS` is substituted (Documented: skills) | `/hello world` | confirmed | Menu row `/hello … (project)`. Reply `● hello, world` in 7 s |
| T-SKILL-01 | The model loads a skill when the request matches its description (Documented: skills) | "please shout this sentence: the tests are green" | confirmed | `● Skill(shout)` / `⎿ Loaded skill`, then `THE TESTS ARE GREEN!!!` |
| T-MCP-02 | MCP prompts appear as commands (Documented: commands, mcp) | Typed `/toy:greet bob` + Enter; then `/mcp__toy__greet bob`; then `/toy` + Tab | **differs** | Menu shows `/toy:greet (MCP)  Ask for a one-line greeting (arguments: who)`. Typing that label and pressing Enter gives `● Unknown command: /toy:greet` and `● Args from unknown skill: bob`. The accepted name is `/mcp__toy__greet` (reply `hello bob`). Tab on the menu row inserts `/mcp__toy__greet ` followed by a dim hint `[who]` |
| T-MCP-03 | MCP tool calls need approval (Documented: mcp) | "call the toy MCP tool echo_upper with text "abc"…" in auto mode | confirmed | `● Calling toy… (ctrl+o to expand)`; then the auto-mode dialog (T-MODE-01); then prompt `Tool use` / `toy — Echo Upper Tool: (MCP)` / `text: "abc"` / `About the toy — Echo Upper Tool:` + description; options `No` / `Yes` (default No, because of the degraded auto mode). Approved; reply `● ABC`. Capture 03. The manual-mode variant of this prompt was not captured |
| T-MCP-04 | `@` completes MCP resources (Documented: mcp) | Typed `@toy` | confirmed (listing only) | Row `◇ toy:toy://motd   Message of the day` among `+` file rows. The list also offered files under the user's `~/.claude/skills/…` (outside the sandbox). Attaching the resource was not tried |

### 2.4 Permission mode

| Id | Claim + source | Steps | Result | Notes |
|---|---|---|---|---|
| T-MODE-01 | Auto mode's classifier does not work through this gateway (UX §1.6) | First action needing a check | confirmed | Full-width dialog `Auto mode can't check actions in this session` with keys `Enter to stay in auto mode · shift+Tab to leave for accept edits mode and stop · Esc to cancel`. After Enter a `●` notice explains that actions now ask for approval. One Shift+Tab then changed the footer from `⏵⏵ auto mode on` to `⏸ manual mode on` (cycle start, as documented) |

### 2.5 Monitor

| Id | Claim + source | Steps | Result | Notes |
|---|---|---|---|---|
| T-MON-01 | Monitor runs a command in the background and feeds each output line back to the model (Documented: tools-reference); needs ≥2.1.310 when non-essential traffic is disabled | Manual mode. Prompt: `Use the Monitor tool to watch the command: bash tools/ticker.sh 5 4   -- after starting it, stop and wait; when each event arrives reply with one short line.` | confirmed | The gateway model called `Monitor` at once. Prompt titled `Monitor` with description `ticker events`, the command between dashed rules, `This command requires approval`, options `1. Yes` / `2. Yes, and don't ask again for Bash(bash tools/ticker.sh 5 4)` / `3. No` (capture 04). After `1`: `⎿ Monitor started · task <id> · timeout 1m`; footer `1 monitor · … · ↓ to manage`; the turn ended with `✻ Baked for 28s · … · 1 monitor still running`. Events then appeared as `● Monitor event: tick 1 of 5 at 17:50:38 · ticker events`. Ticks 1–3 arrived while the model was still busy and were answered in **one** turn; ticks 4–5 in a second turn. On exit: `● Monitor "ticker events" stream ended`, followed by a third turn (`Ticker finished.`). Capture 05. The script's last line `ticker finished` was not shown as its own event row |
| T-MON-02 | Monitors can be listed and stopped from the task view (Documented: tools-reference, interactive-mode) | Prompt: `Start a Monitor on: bash tools/ticker.sh 40 6   with timeout_ms 600000 and description "long ticker". Do not reply to individual events at all (stay silent) unless a line contains the word finished.` Approved. Then Down, Enter, Left, `x`, Esc | confirmed | Down focused the footer (`1 monitor · enter to view tasks`). With a single task Enter opened the **detail** view directly: `long ticker` / `monitor` / `Status: running` / `Runtime: 42s` / `Script: bash tools/ticker.sh 40 6` / bordered `Output` box / `Showing 8 lines` / `← to go back · x to stop · Enter/Space to close · Esc to close` (capture 06). Left showed the list: `Background` / `1 monitor` / `❯ ● long ticker   running` / `Earlier in this session (0)` / `↑/↓ to navigate · x to stop · Enter to view · Esc to close`. `x` stopped it at once (`No tasks currently running`). The transcript got `● Task "long ticker" was stopped by the user` at the end of the turn then in progress (capture 09). **Surprising:** despite the instruction to stay silent, every event batch still started a model turn (17–27 s of thinking each) and the model replied `Still monitoring; no "finished" line yet.` The `Monitor started` line of this run was not captured, so whether `timeout_ms 600000` was honoured is unknown |

### 2.6 Plugins

| Id | Claim + source | Steps | Result | Notes |
|---|---|---|---|---|
| T-PLUG-01 | `claude plugin validate` checks a plugin or marketplace manifest (Documented: plugins/manifest-reference; survey C-58) | `claude plugin validate ./toy-market/plugins/toyplug`; `… ./toy-market` | confirmed | Plugin: one warning (no author); `Provides:` lists `hooks: UserPromptSubmit command …`, `monitors: plug-ticker "bash tools/ticker.sh 3 20"`, `skills: toyplug:whisper`, `commands: toyplug:ping`, `agents: toyplug:echoer`, `outputStyles: toyplug:haiku`; `Hosts not declared` advice (`network.hosts`); then "plugin directory" submission checks (README shorter than 40 words, licence missing, icon missing). Marketplace: `✔ Validation passed with warnings`. Capture 08 |
| T-PLUG-02 | Plugin CLI subcommands and scopes (Documented: plugins/cli-reference) | `--help` on `plugin`, `plugin marketplace`, `plugin install`, `plugin list`, `plugin marketplace add` | observed | 18 subcommands. `install --scope user\|project\|local` (default user), `--marketplace <source>` adds an unknown marketplace "in user settings" first; `marketplace add --scope user\|project\|local`, `--sparse`. `list --json --available` |
| T-PLUG-03 | Installed plugins and marketplaces can be listed (same) | `claude plugin list`, `claude plugin marketplace list` | observed | Ran read-only; only line counts were taken. Names and settings of the user's plugins are deliberately not recorded |

### 2.7 Round 2 trials (second researcher, same sandbox, same build)

Same launch command as round 1 (see §1). Extra command lines of round 2 are listed in §1.2. All trials
ran in one of three interactive sessions of the sandbox: the first (manual mode), its `--continue`
resumption, and a `/branch` copy of it. `S#` is a row in `docs/research/tui/handoff/survey-sources.md`
(rows 1-63 first round, 64-110 second round).

### 2.7.1 Background shells and Monitor

| Id | Claim + source | Steps | Result | Notes |
|---|---|---|---|---|
| T-MODE-02 | Shift+Tab cycles auto, manual, accept edits, plan (UX §10.4; Documented permission-modes) | Four presses from the launch state | confirmed | Footer text: `auto mode on`, `manual mode on`, `accept edits on (shift+tab to cycle)`, `plan mode on (shift+tab to cycle)`, back to `auto`. Order auto, manual, accept edits, plan, auto |
| T-BG-01 | A Bash command with `run_in_background` returns at once; completion re-invokes the agent (Documented interactive-mode; S11, S54) | Manual mode. Asked the model to run `bash tools/slow.sh 25` in the background | confirmed | Permission prompt has four options: `1. Yes`, `2. Yes, and don't ask again for: <cmd>`, `3. Yes, and switch to auto mode`, `4. No`, with the header tip "auto mode handles these prompts for you". Result row `Bash(...)` / `⎿ Running in the background (↓ to manage)`. Footer `1 shell … ↓ to manage`; turn summary `· 1 shell still running`. On exit a transcript row `● Background command "<description>" completed (exit code 0)` appears and **a model turn starts by itself**. Hook log: `PostToolUse` fired when the tool returned, `UserPromptSubmit` fired when the completion notice arrived, and the `Stop` payload carries `background_tasks` and `session_crons` |
| T-BG-02 | `Ctrl+B` moves a running foreground command to the background (Documented keybindings; S46) | Foreground `bash tools/slow.sh 40`, waited, sent one Ctrl+B | confirmed | After about 15 s the tool row shows the hint `(ctrl+b ctrl+b (twice) to run in background)` (twice because tmux's prefix is Ctrl+B; a single key sent with `send-keys` was enough). Row became `Running in the background (↓ to manage)` |
| T-BG-03 | A tracked background Bash task is killed 30-90 s after the turn ends (S75, S80: 2.1.231) | Background `bash tools/slow.sh 150`, left the session idle | **not reproducible here** | Process lived the full 150 s; `Background command … completed (exit code 0)` arrived at the end. Version 2.1.333, attended session |
| T-BG-04 | A background command started by a subagent dies when the subagent returns (S77: 2.1.220) | Asked subagent `line-counter` to start `bash tools/slow.sh 70` in the background and return | **not reproducible here** | The subagent stayed alive: footer agent list showed `● main` / `◯ line-counter  waiting on 1 shell · Start requested background command · since <time>`. The shell ran to completion, then `Agent "<description>" finished · 2m 30s`. Capture 26 |
| T-MON-03 | `timeout_ms` is honoured and an expiry notice is delivered (S64, S10; Documented tools-reference) | Monitor on `bash tools/ticker.sh 30 4` with `timeout_ms 20000` | confirmed | `Monitor started · task <id> · timeout 20s`. After 5 events: `● Monitor event: [Monitor expired after 20s with 5 events delivered. Re-arm it if you still need the watch.]`, then a model turn. Capture 10 |
| T-MON-04 | Monitor emits one notification per stdout line, so a fast loop floods the conversation (S67, 2.1.114) | Monitor on `bash tools/burst.sh 300` (300 lines in under a second) | **differs** | One event carried the whole burst. Collapsed row: `● Monitor event: burst line 1 · burst`. In transcript mode (Ctrl+O) the event body lists about 200 lines and ends with `...(truncated)`. Then `Monitor "burst" stream ended`. The model, told to stay silent, stayed silent. Capture 11 |
| T-MON-05 | Monitor shows only stdout; failure exit is reported (S68, S37; Documented) | Monitor on `bash tools/fail.sh` (two stdout lines, one stderr line, exit 3) | confirmed | Events `fail-line 1`, `fail-line 2`; the stderr line never appeared; end notice `● Monitor "failing script" script failed (exit 3)`, followed by a model turn. In transcript mode each event is `● Monitor event: "<description>"` plus its body |
| T-MON-06 | Monitors and background work survive or re-arm on `--continue` (S60, S61) | Started a 60-tick monitor, `/exit`, relaunched with `--continue` | **not reproducible here** (re-arm) | Exit shows a dialog `Background work is running · The following will stop when you exit: monitor · <description>` with `1. Exit and stop tasks`, `2. Move to background and exit`, `3. Stay` (capture 12). Option 2 was not used (it registers a background session with the user's supervisor). Option 1 killed the process. `--continue` restored the transcript but did not restart the monitor; it printed `● 2 background shell command tasks didn't finish before the previous session ended. Task ids: <a>, <b>.` (capture 13) |
| T-MON-07 | Hook `UserPromptSubmit` and Monitor events (open question of round 1) | Compared the hook log with the event timeline of T-MON-03 | confirmed | Each Monitor event, including the expiry notice, fired `UserPromptSubmit` once (six hits within four seconds for six events, which became one model turn); `Stop` fired once per turn. Completion notices and monitor events are therefore delivered to the model as prompt-like inputs |
| T-MON-08 | `/tasks` lists background work (Documented interactive-mode) | `/tasks` with one monitor running | confirmed | With one task the detail view opens directly (same as footer Enter). Footer text for subagents: `/tasks to see subagents` |

### 2.7.2 Plugins and extension mechanisms

| Id | Claim + source | Steps | Result | Notes |
|---|---|---|---|---|
| T-PLUG-04 | A local directory marketplace can be added and a plugin installed at project scope (Help; Documented plugins) | `claude plugin marketplace add ./toy-market --scope project`; `claude plugin install toyplug@toy-market --scope project`; `claude plugin list` | confirmed, with detail | Marketplace add printed `declared in project settings` **and also wrote the user's** `~/.claude/plugins/known_marketplaces.json` (the claim S84 that it is skipped did not hold). Install changed `installed_plugins.json` and copied the plugin into `~/.claude/plugins/cache/<marketplace>/<plugin>/<version>/`. `plugin list` shows `Read from:` the sandbox path, `Scope: project`, `Status: enabled` |
| T-PLUG-05 | `/reload-plugins` activates a plugin without restart; plugin command, skill, agent, hook, monitor work (Documented plugins/components; S97, S98) | `/reload-plugins`, `/toyplug:ping one two`, "whisper HELLO THERE", `/output-style`, typed prompts | confirmed | Plugin monitor (no `when`) **started immediately** on reload and delivered ticks. `/toyplug:ping` shows as `● Skill(toyplug:ping)` / `Loaded skill` then `pong one two` (plugin commands run through the skill path). Skill `whisper` replied `(hello there)`. Plugin `UserPromptSubmit` hook wrote its log line for each prompt. Plugin output style listed as `toyplug:haiku`. Claim S99/S100 (monitors only under `experimental.monitors` in `plugin.json`): the discovered file `monitors/monitors.json` worked without a manifest entry |
| T-PLUG-06 | `/plugin` manager (Documented plugins/install) | `/plugin`, tab through, open plugin detail | confirmed | Tabs `Discover`, `Installed`, `Built-in`, `Marketplaces`, `Errors`. Discover listed 3876 entries from cached catalogues with install counts (not installed). Installed tab groups by scope (Project, User) and also lists skills with `~N tok · never used`; detail shows status, marketplace, scope, version, `Installed components` (Commands, Agents, Skills, Hooks: **Monitors and Output styles were not listed**) and actions Disable / Add to favorites / Mark for update / Update now / Uninstall. Capture 21 |
| T-PLUG-07 | Disable, uninstall and remove cleanly (Help) | `plugin disable … --scope project`, `/reload-plugins`, `/toyplug:ping x`, `plugin uninstall`, `plugin marketplace remove toy-market` | confirmed, with leftover | After disable and reload: `Reloaded: 1 plugin · 23 skills · 10 agents · 4 hooks · 0 plugin MCP servers · 0 plugin LSP servers`, then `Unknown command: /toyplug:ping` (capture 28). Uninstall left the cache copy with a `.orphaned_at` marker (my own cache directory was deleted by hand afterwards). Both registry files returned to their original hashes (§4) |
| T-HOOK-02 | `/hooks` is read-only; a `PreToolUse` exit code 2 blocks (Documented hooks) | `/hooks`, Enter on a row; asked the model to run a command containing the blocked word | confirmed | Dialog title `Hooks`, `12 hooks on 8 events`, rows `[User] / [Project] / [Plugin]` with matcher and type, detail view shows source and command, footer sentence "To change or remove this hook, edit .claude/settings.json or ask Claude." Blocked call: `⎿ Error: PreToolUse:Bash hook error: [<command>]: <stderr text>` without any permission prompt; the model reported the block. Capture 14 |
| T-PERM-01 | Allow, ask and deny rules in project settings are applied (Documented permissions) | `Run: make test` (allow rule); `curl …` (deny rule) | confirmed | Allowed command ran without a prompt; denied command produced no prompt and the model said the permission was denied. `/permissions` tabs: `Recently blocked`, `Allow`, `Ask`, `Deny`, `Auto mode`, `Workspace`, search box, `Add a new rule…` |
| T-AGENT-01 | Project subagent files in `.claude/agents/` are used on request (Documented sub-agents) | "Use the line-counter subagent…" | confirmed | `● line-counter(<description>)` / `⎿ Backgrounded agent (↓ to manage · ctrl+o to expand)`; turn summary `Waiting for 1 background agent to finish`; `● Agent "<description>" finished · 12s`. A subagent's own permission prompt is titled `Bash command · from the line-counter agent`. Capture 22 |
| T-STYLE-01 | `/output-style <name>` switches a custom style (Documented output-styles) | `/output-style`, `/output-style Terse`, a question, `/output-style default` | confirmed | List shows built-ins, plugin styles (`toyplug:haiku`) and project styles. Setting written as `outputStyle` into the project's `.claude/settings.local.json`; the next reply had 8 words |
| T-KEY-01 | `~/.claude/keybindings.json` is hot-reloaded; `command:<name>` binds a command; chords work (Documented keybindings) | Created the file with `alt+h` → `command:status` and chords `ctrl+x ctrl+u` → `command:hooks`, `ctrl+x ctrl+h` → `command:mcp`; deleted it afterwards | confirmed, one non-event | `Alt+H` opened `/status` at once, the chord opened `/hooks`. Deleting the file removed the bindings again without restart. `ctrl+x ctrl+h` did nothing and no message appeared (Ctrl+H is on the documented reserved list). `/keybindings` opened the file in `vi` inside the session |
| T-MCP-05 | `/mcp` lists servers (Documented mcp) | `/mcp` | confirmed | `MCP servers · 1 server · Project MCPs (<path>/.mcp.json) · ✔ toy  1 tool`; Enter opens detail (not captured) |
| T-MEM-01 | `/memory`, `/skills`, `/context` surfaces (Documented) | Opened each | observed | `/memory`: Auto-memory on/off, Project instructions, User instructions, Open auto-memory folder. `/skills`: list with `~N tokens`, `locked by plugin`, Space to change, `t` to sort. `/context`: category list with per-skill token estimates grouped by source (plugin, built-in). A path-scoped rule file (`.claude/rules/python.md`) was loaded when the model read a matching file: `⎿ Loaded .claude/rules/python.md` |

### 2.7.3 Commands, composer, rendering

| Id | Claim + source | Steps | Result | Notes |
|---|---|---|---|---|
| T-CFG-01 | `/config` is a searchable settings list; vim mode is a setting (Documented interactive-mode; S101, S102) | `/config`, search "editor", toggled Editor mode to vim, used it, restored | confirmed | List of 38 rows (see inventory §2.13). The search box has focus on open; typing filters; Esc clears; Down enters the list; Space toggles booleans; Left/Right adjusts enums. Editor mode vim wrote a new top-level `editorMode` key to the user's `~/.claude/settings.json` (absent before). Footer shows `-- INSERT --` and `-- VISUAL --`; **normal mode shows no label**. `0`, `dw`, `u`, `v e`, `x`, `i`, `A` worked. Restored through the UI, then removed the key; hash returned to the original |
| T-THEME-01 | `/theme` picker (Documented terminal-config) | `/theme`, Esc | confirmed | Rows Auto, Dark, Light, Dark/Light colourblind-friendly, Dark/Light ANSI colours only, `New custom theme…`; live diff preview with `Syntax theme: Monokai Extended (ctrl+t to disable)`. Cancelled; no write. Capture 15 |
| T-EDIT-01 | Write/Edit prompts, `/diff`, `/btw`, rewind, export, branch (Documented) | Write a file, edit it, `/diff`, `/btw`, `Esc Esc`, `/export`, `/branch` | confirmed | Write prompt `Create file` with a numbered preview and options `Yes` / `Yes, and switch to accept edits … for this session (shift+tab)` / `No`. `/diff`: dialog `Uncommitted changes (git diff HEAD)`, `N files changed`, `source: Current ▾`, untracked files badged; an untracked file shows only "New file not yet staged. Run `git add` to see line counts" (weakness; capture 16). `/btw`: overlay with question, answer and `c to copy · f to fork · Esc to close` (capture 17). Rewind list has one row per prompt with `+3` or `+1 -1` file notes and **includes slash commands** such as `/config`; detail has six actions (Restore code and conversation / Restore conversation / Restore code / Summarize from here / Summarize up to here / Never mind) and a warning that restored files go back whole and Bash changes are not undone (capture 18). `Restore code` deleted the file the turn had created; the transcript stayed. `/export file` wrote 13.7 KB of plain text wrapped near 80 columns. `/branch name`: `⎿ Branched session "name". You're now in the new one (<id>). Back to the original: /resume <id>, or claude -r <id> …`; the name sits right-aligned in the prompt's top rule (capture 19) |
| T-BANG-01 | `!` runs a shell command (UX §9.1) | `!` then `echo from-bang` | confirmed | The prompt glyph becomes `!`, footer `! for shell mode`; result `! echo from-bang` / `⎿ from-bang`; no permission prompt; the model then took a turn |
| T-MISC-01 | Session and status commands (Documented commands) | `/rename`, `/color`, `/status`, `/usage`, `/model`, `/effort`, `/help`, `/sandbox`, `/doctor` | confirmed | `/rename x` → `Session renamed to: x`; `/color blue` → `Session color set to: blue`. `/status` lists base URL, model, MCP count, setting sources, managed-settings state and which commands are unavailable because `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` is set (`/advisor`, `/artifact-diagramming`, `/design*`, `/import`, `/skill-doctor`). `/usage`: estimated cost, API versus wall duration, lines changed, per-model tokens and `Prompt cache (main): 18 requests · 93% of input tokens from cache · warm (5m TTL, last activity …)`. `/model`: rows with prices, effort bar `◉ xHigh effort ←/→ to adjust`, `s to use this session only · Enter to save`; Esc prints `Kept model as <name>`. `/effort`: slider low…max with `Ultracode off, Tab to toggle`. `/help`: shortcut columns. `/sandbox`: tabs `Sandbox`, `Dependencies` (socat missing). `/doctor` ran as a model turn |
| T-GOAL-01 | `/goal <condition>` keeps working until a condition holds (Documented goal; S25, S91, S93) | `/goal the file notes.txt exists in the current directory` (the file had just been rewound away) | confirmed | `⎿ Goal set: …`, a turn started at once, the model recreated the file after approval, then `✔ Goal achieved (1m · 1 turn · 1k tokens) (ctrl+o to expand)`. `/goal` with no argument opens a status dialog with the condition and `/goal <condition> to set another goal`. Works on this gateway. Capture 23 |
| T-LOOP-01 | `/loop <interval> <prompt>` repeats a prompt (Documented; S2) | `/loop 1m reply with the single word looped` | confirmed | The skill ran the prompt once and called `CronCreate(*/1 * * * *: …)`: `⎿ Scheduled <id> (Every minute, next run …)`; the model said session-only, expires in 30 days, cancel with CronDelete. It fired again with the spinner label `✻ Running scheduled task (Dec 1 7:37pm)`. Cancelled by asking: `CronDelete(<id>)` / `Cancelled <id>` |
| T-COMPOSER-01 | Stash, history search, paste collapse, `@` (UX §11) | Ctrl+S twice, Ctrl+R, bracketed paste of six lines, `@mak` | confirmed | Ctrl+S: right-aligned toast `draft stashed`; second press restores. Ctrl+R: inline footer `search prompts: <query>` with the match in the composer. Ctrl+U: toast `ctrl+y to paste deleted text`. Paste: `[Pasted text #1 +6 lines]` with toast `paste again to expand`. `@mak` lists many `+` paths including sandbox plugin files |
| T-PLAN-01 | Plan mode (UX §10.4; S49, S103) | Shift+Tab to plan, "Plan how to add a divide function" | confirmed, hindered by gateway | Header line `Planning: ~/.claude/plans/<name>.md`; the model asked a question through a dialog (`☐ Function name`, options, `Type something.`, `Chat about this`; capture 27); delegating to Explore and Plan subagents each triggered the auto-mode "can't check actions" prompt with default `No` (setting `Use auto mode during plan` is on by default). Plan approval dialog was not reached in this run (round 1 UX capture 47 has it) |
| T-HEAD-01 | `claude -p` output formats (Help; Documented headless) | `-p --output-format json`; `-p --output-format stream-json --verbose --include-partial-messages` with `--no-session-persistence` | confirmed | JSON result object has keys including `result`, `duration_ms`, `duration_api_ms`, `is_error`, `modelUsage`, `fast_mode_state`. Stream-json emitted `system/hook_started`, `system/hook_response`, `system/init`, `system/status` and `stream_event/*` lines |
| T-FS-01 | Fullscreen renderer: alternate screen, in-app scroll, mouse, transcript search (Documented fullscreen; S7, S45, S87) | `/tui fullscreen`; PgUp; SGR wheel and click events injected with `send-keys`; Ctrl+O; `?`; `/focus`; `/tui classic` | confirmed | `/tui fullscreen` wrote `"tui": "fullscreen"` into the user's settings, relaunched in place (the `SessionStart` hook ran again with new keys `context_tokens`, `estimated_cache_write_usd`, `prompt_cache_likely_expired`, `seconds_since_last_response`, `session_title`; the plugin monitor was re-armed) and tmux reported `alternate_on=1`. PgUp scrolled and showed the pill `Jump to bottom (ctrl+End) ↓`; wheel events scrolled; a click on a `Thought for 7s` row expanded it (capture 24); the `(ctrl+o to expand)` hint is absent in this renderer. Transcript mode footer: `Showing detailed transcript · ctrl+o to toggle · ↑/↓ to scroll · v to open in vi · ? for shortcuts`; `?` lists `q/ctrl+o` exit, `ctrl+u/d` half page, `{`/`}` jump between prompts, `[` print to scrollback, space/`b` page, `/` search, `g/G`, `n/N`, `v` open in vi (capture 25). `/focus` → `Focus view enabled`. `/tui classic` wrote `"tui": "default"` and relaunched classic; the key was removed afterwards. Note: typing `q` outside transcript mode submitted `q/focus` to the model |

## 3. What could not be triggered or was deliberately not done

| Item | Reason |
|---|---|
| Auto mode with a working classifier | Gateway does not pass the server-side check (T-MODE-01). It also blocks plan mode's subagent calls (T-PLAN-01) and makes `/compact` unusable |
| Plan approval dialog (`Ready to code?`) in this round | The model kept delegating to subagents, each stopped by the auto-mode prompt; seen in the first study (UX capture 47) |
| Agents hub, `/fork`, `/background`, `--bg`, "Move to background and exit" | Excluded by instruction; they would register sessions with the user's supervisor |
| Features needing a claude.ai account (voice, Remote Control, teleport, cloud sessions and `/schedule`, `/usage` plan limits, prompt suggestions, `/advisor`, `/design`, `/import`, `/skill-doctor`) | No account on this endpoint; `/status` names several as disabled by `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` |
| Installing anything from a network marketplace | Forbidden by the brief. The `Discover` tab only displayed cached catalogue rows |
| Image paste, external editor (`Ctrl+G`), spell check, emoji shortcodes, IDE and Chrome integration, `/terminal-setup`, `/statusline` (agent-driven), `/copy` picker, `claude doctor`/`update`/`purge` | Not exercised in either round; Documented only |
| Hooks of types other than `command`; `MCP list_changed`, OAuth and channels; sandbox auto-allow | Not exercised; Documented only (digest files) |
| Monitor over WebSocket, `persistent` monitors, plugin monitors with `when: on-skill-invoke:<skill>` | Not exercised |
| Agent teams, workflows, `/ultrareview`, `/batch` | Need claude.ai or several parallel model calls; not exercised |
| Behaviour with the keyboard while a Monitor event arrives mid-typing | Not isolated |

## 4. Configuration state

| Item | Before round 2 | After round 2 |
|---|---|---|
| `~/.claude/settings.json` SHA-256 | `3634f3e2…1f41` (round 1 recorded `330a44c5…9174f`; the file was changed by something else between the rounds) | `3634f3e2…1f41` (identical). Touched and restored: `editorMode` (added by the vim toggle, removed), `tui` (added by `/tui fullscreen` and `/tui classic`, removed). Restoration was by deleting the key and rewriting the file with the same JSON formatting; the hash proves a byte-identical result |
| `~/.claude/plugins/known_marketplaces.json` SHA-256 | `ab2003ac…6e978` | `ab2003ac…6e978` (identical after `marketplace remove`; it had changed to `2356eb03…` while the toy marketplace was added) |
| `~/.claude/plugins/installed_plugins.json` SHA-256 | `402bc0b7…49337` | `402bc0b7…49337` (identical after uninstall; it had changed to `4ee41c78…` while installed) |
| `~/.claude/plugins/cache/` | `caveman/` only | `caveman/` only (`toy-market/` was left behind with an orphan marker by uninstall and deleted by hand) |
| `~/.claude/keybindings.json` | absent | absent (created for T-KEY-01, deleted) |
| `~/.claude.json` SHA-256 | `e93dce5c…bfb573` at the start of round 2 | `59a86b5b…94c30` (other sessions also write this file) |
| `~/.claude.json` top-level key set | 81 keys at the end (the start listing was compared by name) | same key set (compared by name; values not diffed because no pre-image was kept). Keys known to be written by this study: `projects["<sandbox>"]`, `numStartups`, `tipsHistory`, `tipLifetimeShownCounts`, `skillUsage`, `pluginUsage`, `promptQueueUseCount`, `btwUseCount`, `lastPlanModeUse` |
| User plugins and marketplaces read | names only: marketplaces `anthropic-plugin-directory`, `caveman`, `claude-plugins-official`; plugin `caveman@caveman` | not enabled, disabled, updated or removed |
| Project-level state in the sandbox | n/a | `.claude/settings.json` was reformatted by Claude Code when the marketplace was added (arrays expanded); `.claude/settings.local.json` holds `outputStyle: default`, the `fail.sh` allow rule and `enabledMcpjsonServers` |

Other Claude Code sessions ran on the machine during both rounds; the key list is an upper bound.
`claude purge /root/.cache/craft-tui-research/sandbox-cc` would remove the sandbox's transcripts and
its entry in `~/.claude.json`; it was not run.

## 5. Trials still to run

In priority order, if a third round happens:

1. Plan approval dialog with a model that does not delegate (needs a working classifier or manual
   plan mode with `Use auto mode during plan` off).
2. `Ctrl+G` external editor and `/keybindings` edit loop with a real `$EDITOR`.
3. Image paste (`Ctrl+V`) and attachment keys.
4. `/rewind` actions "Summarize from here" and "Restore conversation" (only "Restore code" was run).
5. Monitor with `persistent`, WebSocket input, plugin monitor `when: on-skill-invoke`.
6. Hooks of types `http`, `prompt`, `agent`, `mcp_tool`; `PostToolUse` with `Write`/`Edit` (only
   `Bash` ran).
7. Agent teams and `/batch` on an account that supports them.
8. Screen-reader mode (`--ax-screen-reader`) walk-through.
9. Terminal notifications and the progress bar (OSC) captured with a recording terminal.
