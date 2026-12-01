# Claude Code hands-on journal

- Status: **incomplete — handed off on 2026-12-01.** 18 trials run; the plan in §5 lists what
  remains. Handoff notes: `docs/research/tui/handoff/claude-code-handoff.md`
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

## 3. What could not be triggered or was deliberately not done

| Item | Reason |
|---|---|
| Auto mode with a working classifier | Gateway does not pass the server-side check (T-MODE-01) |
| Toggling user-level settings (vim mode, theme, `/tui fullscreen`, `/focus`, `/keybindings`, `/statusline`, `/terminal-setup`) | Not done. `~/.claude/settings.json` also configures the harness this researcher runs in; a coordinator message is not sufficient authority to change it. No user-level setting was toggled, so nothing needed restoring |
| Installing the toy plugin or adding the toy marketplace | Not done for the same reason: both write user-level registries under `~/.claude/plugins/`. Planned substitute: `--plugin-dir <sandbox>/toy-market/plugins/toyplug` (session-only, no persistent write). Not reached |
| Fullscreen renderer | Needs the saved `tui` setting or `CLAUDE_CODE_NO_FLICKER=1` (an extra variable beyond the mandated command). Not run |
| Agents hub, `/fork`, `/background`, `--bg` | Excluded by instruction |
| Features needing a claude.ai account (voice, Remote Control, teleport, cloud sessions, `/usage` plan limits, prompt suggestions) | No account on this endpoint |

## 4. Configuration state

| Item | Before | After |
|---|---|---|
| `~/.claude/settings.json` SHA-256 | `330a44c5…9174f` | `330a44c5…9174f` (unchanged) |
| `~/.claude.json` SHA-256 | `7658ceda…d528e` at the start of hands-on (it had already changed once between the first two readings of this study, before any launch — other sessions write it) | `1d8dfbe8…c9c706` |
| `~/.claude.json` top-level keys whose value changed | — | `agentLastUsed`, `cachedFeatureFlags`, `cachedFeatureFlagsAt`, `cachedGrowthBookFeatures`, `cachedGrowthBookFeaturesAt`, `numStartups`, `pluginUsage`, `projects`, `promptQueueUseCount`, `skillUsage`, `tipLifetimeShownCounts`, `tipsHistory`, `tipsHistoryByCommand` |
| `~/.claude.json` keys added | — | `fleetViewGroupMode` (not caused by this study: the hub was never opened here), `projects["/root/.cache/craft-tui-research/sandbox-cc"]` (trust for the sandbox; caused by this study) |
| User-level settings toggled | none | none |
| Plugins / marketplaces installed | none | none |

Other Claude Code sessions were running on the machine during the study, so the key list is an
upper bound on what this study changed. `claude purge /root/.cache/craft-tui-research/sandbox-cc`
would remove the sandbox's transcripts and its entry in `~/.claude.json`; it was **not** run because
the sandbox is being handed over.

## 5. Trials still to run

See `docs/research/tui/handoff/claude-code-handoff.md` §5 for the ordered list with exact prompts.
