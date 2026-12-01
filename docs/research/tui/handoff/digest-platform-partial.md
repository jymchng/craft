# Claude Code 2.1.333 — platform feature inventory (digest of official docs)

Source: markdown copies of official docs pages in `/tmp/cc-docs-fetch/`. Doc slug = file name without `.md`. Only doc-stated facts.

Verification (2026-12-01): every page named below was re-fetched live from `https://code.claude.com/docs/en/<slug>.md`; the 96 pages in `/tmp/cc-docs-fetch/` were byte-identical to the live copies. Section headers carry `Verified 2026-12-01 against <slug>` where key claims (flags, setting keys, env vars, defaults, limits, key bindings) were grepped against the live page. The CLI-flag section was checked in both directions: every flag in the `cli-reference` flag table appears here, and the only digest flags absent from `cli-reference` (`--capacity`, `--spawn`, `--sandbox`) belong to `remote-control`. The last two sections (settings keys, environment variables) were added in this pass.

## CLI launch flags and subcommands - Verified 2026-12-01 against cli-reference

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / env var) | Doc slug |
| :- | :- | :- | :- |
| Interactive session | Starts interactive session. | `claude` | cli-reference |
| Initial prompt | Starts interactive session with an initial prompt. | `claude "query"` | cli-reference |
| Print query | Runs query via SDK, prints, exits. | `claude -p "query"` | cli-reference |
| Piped input | Processes piped content with the query. | `cat file \| claude -p "query"` | cli-reference |
| Continue | Continues most recent conversation in current directory; also `-c -p "query"` via SDK. | `claude -c` | cli-reference |
| Resume with prompt | Resumes session by ID or name, sends query. | `claude -r "<session>" "query"` | cli-reference |
| `claude update` | Updates to latest version. | `claude update` | cli-reference |
| `claude gateway` | Starts self-hosted Claude apps gateway server (admins; SSO and policy in front of Bedrock, Google Cloud Agent Platform, Foundry). Requires `--config gateway.yaml`. | `claude gateway --config gateway.yaml` | cli-reference |
| `claude install` | Installs or reinstalls native binary; accepts a version like `2.1.118`, `stable` or `latest`. | `claude install [version]` | cli-reference |
| `claude auth login` | Signs in to Anthropic account. `--email` pre-fills, `--sso` forces SSO, `--console` uses Console API billing. Gateway sign-in with no flags needs v2.1.316+. | `claude auth login [--email] [--sso] [--console]` | cli-reference |
| `claude auth logout` | Logs out of Anthropic account. | `claude auth logout` | cli-reference |
| `claude auth status` | Prints auth status JSON (`--text` human-readable); exit 0 logged in, 1 not. Fields: `configDirectory` (v2.1.268+), `authMethod`, `loginExpiresAt` (v2.1.318+). | `claude auth status [--text]` | cli-reference |
| `claude agents` | Opens agent view for parallel background sessions; needs interactive terminal. `--cwd` filters, `--json` (`--all`) prints sessions; accepts default `--permission-mode/--model/--effort/--agent`, `--settings`, `--add-dir`, `--plugin-dir`, `--mcp-config`. | `claude agents [--cwd <path>] [--json [--all]]` | cli-reference |
| `claude attach` | Attaches to a background session in this terminal. Partial name match needs v2.1.290+. | `claude attach <id\|name>` | cli-reference |
| `claude auto-mode defaults` | Prints built-in auto mode classifier rules as JSON; `--label <prefix>` filters case-insensitively. `claude auto-mode config` shows rules with settings applied. Requires v2.1.208+. | `claude auto-mode defaults [--label <prefix>]` | cli-reference |
| `claude auto-mode reset` | Removes `autoMode` section from user settings; confirms unless `-y`/`--yes`. Requires v2.1.212+. | `claude auto-mode reset [--yes]` | cli-reference |
| `claude daemon logs` | Follows supervisor log `~/.claude/daemon.log` until `Ctrl+C`. | `claude daemon logs` | cli-reference |
| `claude daemon run` | Runs background-session supervisor in foreground, printing its log. | `claude daemon run` | cli-reference |
| `claude daemon status` | Prints supervisor state, version, socket directory, worker count; exits 1 if not running. | `claude daemon status` | cli-reference |
| `claude daemon stop` | Stops supervisor and hosted sessions; `--keep-workers` leaves sessions running; `--any` confirms stopping on-demand supervisor. | `claude daemon stop --any [--keep-workers]` | cli-reference |
| `claude doctor` | Prints read-only install and settings diagnostics without a session: install health, settings validation errors, Remote Control eligibility. In-session `/doctor` can also apply fixes. | `claude doctor` | cli-reference |
| `claude import` | Starts interactive session running `/import` to bring config from other coding agents; `--dry-run`, `--yes`. Not on Bedrock/Agent Platform/Foundry/Claude Platform on AWS. Requires v2.1.213+. | `claude import [source]` | cli-reference |
| `claude logs` | Prints recent output from a background session. Partial name needs v2.1.290+. | `claude logs <id\|name>` | cli-reference |
| `claude mcp` | Configures MCP servers. | `claude mcp` | cli-reference |
| `claude mcp add --web` | Adds remote MCP server to claude.ai account as connector; finishes on claude.ai. Requires v2.1.330+ and Pro, Max or Ultra plan. | `claude mcp add --web <name> <url>` | cli-reference |
| `claude mcp login` | Runs an MCP server's OAuth flow without `/mcp` panel (HTTP, SSE, claude.ai connectors); `--no-browser` prints URL for SSH. | `claude mcp login <name> [--no-browser]` | cli-reference |
| `claude mcp logout` | Clears stored OAuth credentials for an MCP server. | `claude mcp logout <name>` | cli-reference |
| `claude plugin` | Manages plugins; alias `claude plugins`. | `claude plugin <subcommand>` | cli-reference |
| `claude purge` | Deletes local state for a project (transcripts, task lists, debug logs, file-edit history, prompt history, `~/.claude.json` entry). Omit path for interactive list. | `claude purge [path] [--dry-run] [-y] [-i] [--all]` | cli-reference |
| `claude remote-control` | Starts Remote Control server (server mode, no local interactive session); alias `claude rc`. | `claude remote-control [--name "..."]` | cli-reference |
| `claude respawn` | Restarts a background session with conversation intact; `--all` restarts every running session. | `claude respawn <id> \| --all` | cli-reference |
| `claude rm` | Removes a background session from the list; transcript stays, resumable via `claude --resume`. | `claude rm <id>` | cli-reference |
| `claude self-hosted-runner` | Registers machine as self-hosted environment runner for cloud sessions; subcommands `setup`, `doctor`, `orchestrator`. Requires v2.1.224+. | `claude self-hosted-runner [setup\|doctor\|orchestrator]` | cli-reference |
| `claude setup-token` | Generates long-lived OAuth token for CI; prints without saving. Needs Claude subscription. | `claude setup-token` | cli-reference |
| `claude stop` | Stops a background session; `claude kill` also accepted. | `claude stop <id>` | cli-reference |
| `claude ultrareview` | Runs ultrareview non-interactively; findings to stdout, exit 0/1. `--json`, `--timeout <minutes>` (default 45), `--post`/`--no-post` (v2.1.227+). | `claude ultrareview [target]` | cli-reference |
| Mistyped subcommand hint | Suggests closest subcommand and exits without starting a session, e.g. `Did you mean claude update?`. | automatic | cli-reference |
| Leading skip-permissions before `daemon` | A leading `--dangerously-skip-permissions` or `--allow-dangerously-skip-permissions` still routes to `daemon` subcommand; other leading flags do not. | `claude --dangerously-skip-permissions daemon <sub>` | cli-reference |
| `--help` incompleteness | `claude --help` does not list every flag. | `claude --help` | cli-reference |
| `--add-dir` | Adds working directories for file access; validates each exists; most `.claude/` config there is not discovered; most network paths rejected. | `--add-dir <paths>`; `permissions.additionalDirectories` | cli-reference |
| `--advisor` | Enables server-side advisor tool with alias `fable`, `opus`, `sonnet` or full model ID; overrides `advisorModel`. `fable` needs Fable access. | `--advisor <model>` | cli-reference |
| `--agent` | Specifies agent for session; overrides `agent` setting. | `--agent <name>` | cli-reference |
| `--agents` | Defines subagents via JSON; with `--print` may be a JSON file path (v2.1.281+). Validated at startup (v2.1.242+). | `--agents '<json>'` | cli-reference |
| `--allow-dangerously-skip-permissions` | Adds `bypassPermissions` to `Shift+Tab` cycle without starting in it. | `--allow-dangerously-skip-permissions` | cli-reference |
| `--allowedTools` | Tools that run without permission prompt (except network-path reads); permission rule syntax. | `--allowedTools`, `--allowed-tools` | cli-reference |
| `--append-subagent-system-prompt` | Appends text to every subagent system prompt (not forked subagents); `-p` only. Requires v2.1.205+. | `--append-subagent-system-prompt "<text>"` | cli-reference |
| `--append-subagent-system-prompt-file` | File form of the above; cannot combine with it; `-p` only. Requires v2.1.261+. | `--append-subagent-system-prompt-file <path>` | cli-reference |
| `--append-system-prompt` | Appends text to end of default system prompt. | `--append-system-prompt "<text>"` | cli-reference |
| `--append-system-prompt-file` | Appends file contents to default system prompt; combinable with text form from v2.1.283. | `--append-system-prompt-file <path>` | cli-reference |
| `--autocompact` | Sets auto-compact window for this session only; same values as `/autocompact`. Requires v2.1.221+. | `--autocompact <auto\|tokens>` | cli-reference |
| `--ax-screen-reader` | Screen-reader output: flat text, no decorative borders or animations; forces classic renderer (`tui` ignored). Beats env var and setting. Requires v2.1.181+. | `--ax-screen-reader`; `CLAUDE_AX_SCREEN_READER`; `axScreenReader` | cli-reference |
| `--bare` | Minimal mode: skips hooks, skills, commands, subagents, plugins, MCP, auto memory, CLAUDE.md discovery; Bash, read, edit tools remain. Sets `CLAUDE_CODE_SIMPLE`. | `--bare` | cli-reference |
| `--betas` | Beta headers for API requests (API key users only). | `--betas <header>` | cli-reference |
| `--bg` | Starts session as background agent, returns immediately, prints session ID and management commands. Not combinable with `-p`. | `--bg`, `--background` | cli-reference |
| `--channels` | Research preview: MCP servers whose channel notifications to listen for; `plugin:<name>@<marketplace>` entries. Needs claude.ai or Console API key auth. | `--channels <entries>` | cli-reference |
| `--chrome` / `--no-chrome` | Enables / disables Chrome browser integration for the session. | `--chrome`, `--no-chrome` | cli-reference |
| `--cloud` | With task text creates a cloud session; with session ID (`session_...`, `cse_...`) or claude.ai/code URL queues a message into it with `-p`. | `--cloud "<task>"` | cli-reference |
| `--continue` | Loads most recent conversation in current directory, including finished background sessions (v2.1.257+); skips `-p`, SDK and `/loop`-first sessions unless with `-p`. | `--continue`, `-c` | cli-reference |
| `--correlation-id` | With `--environment`, passes ID to spawn-runner hook as `CLAUDE_RUNNER_CORRELATION_ID`. Requires v2.1.328+. | `--correlation-id <id>` | cli-reference |
| `--dangerously-load-development-channels` | Enables non-allowlisted channels for local dev (`plugin:` and `server:` entries); prompts for confirmation; ignored with `-p`. | `--dangerously-load-development-channels <entries>` | cli-reference |
| `--dangerously-skip-permissions` | Skips permission prompts; equals `--permission-mode bypassPermissions`. | `--dangerously-skip-permissions` | cli-reference |
| `--debug` | Debug mode with optional category filter, e.g. `mcp,startup` or `!mcp`; filter binds only in `=` form. | `--debug[=<filter>]` | cli-reference |
| `--debug-file` | Writes debug logs to given path; implies debug mode; beats `CLAUDE_CODE_DEBUG_LOGS_DIR`. | `--debug-file <path>` | cli-reference |
| `--desktop` | Opens Claude Desktop on current directory and exits; with `--continue` or `--resume <id>` opens that session. macOS and x64 Windows, Claude subscription. Requires v2.1.285+. | `--desktop` | cli-reference |
| `--disable-slash-commands` | Disables all skills and commands for the session. | `--disable-slash-commands` | cli-reference |
| `--disallowedTools` | Deny rules; bare tool name removes tool from context (`"*"` all, `"mcp__*"` all MCP); scoped rule denies matching calls only. | `--disallowedTools`, `--disallowed-tools` | cli-reference |
| `--effort` | Session effort level: `low`, `medium`, `high`, `xhigh`, `max`, `ultracode` (xhigh plus ultracode, v2.1.203+); model-dependent; not persisted. | `--effort <level>` | cli-reference |
| `--enable-auto-mode` | Removed in v2.1.111; auto mode is in `Shift+Tab` cycle by default. | use `--permission-mode auto` | cli-reference |
| `--environment` | Creates cloud session on a self-hosted environment; IDs start `ccpool_`. Requires v2.1.224+. | `--environment <environment-id>` | cli-reference |
| `--exclude-dynamic-system-prompt-sections` | Moves per-user context from system prompt into first user message for cache reuse; default prompt only. | `--exclude-dynamic-system-prompt-sections` | cli-reference |
| `--exec` | Runs a shell command as PTY-backed background job instead of a Claude session; use with `--bg`. | `claude --bg --exec '<cmd>'` | cli-reference |
| `--fallback-model` | Automatic fallback to listed model(s), comma-separated in order, when primary is overloaded or unavailable; overrides `fallbackModel` setting. | `--fallback-model sonnet,haiku` | cli-reference |
| `--fork-session` | On resume, creates a new session ID instead of reusing original. | `--fork-session` with `--resume`/`--continue` | cli-reference |
| `--forward-subagent-text` | Emits subagent text and thinking blocks in stream with `parent_tool_use_id`; needs `--print` and stream-json. Requires v2.1.211+. | `--forward-subagent-text`; `CLAUDE_CODE_FORWARD_SUBAGENT_TEXT` | cli-reference |
| `--from-pr` | Opens session picker filtered to sessions linked to a PR (number, GitHub/GHE URL, GitLab MR URL, Bitbucket PR URL). | `--from-pr <pr>` | cli-reference |
| `--ide` | Auto-connects to IDE at startup if exactly one valid IDE is available. | `--ide` | cli-reference |
| `--init` | Runs Setup hooks with `init` matcher before session (print mode only). | `--init` | cli-reference |
| `--init-only` | Runs Setup and `SessionStart` hooks, then exits. | `--init-only` | cli-reference |
| `--include-hook-events` | Includes hook lifecycle events in stream-json output; `SessionStart` and `Setup` always included. | `--include-hook-events` | cli-reference |
| `--include-partial-messages` | Includes partial streaming events; needs `--print` and stream-json. | `--include-partial-messages` | cli-reference |
| `--input-format` | Print-mode input format: `text` or `stream-json`. | `--input-format <fmt>` | cli-reference |
| `--json-schema` | Validated JSON output matching a JSON Schema after the agent finishes (print mode only); invalid schema exits with error. | `--json-schema '<schema>'` | cli-reference |
| `--maintenance` | Runs Setup hooks with `maintenance` matcher before session (print mode only). | `--maintenance` | cli-reference |
| `--max-budget-usd` | Stops print run when client-side estimated spend reaches amount; subagent spend counts; enforcement behaviours need v2.1.217+. | `--max-budget-usd <amount>` | cli-reference |
| `--max-turns` | Limits agentic turns (print mode only); no limit by default. | `--max-turns <n>` | cli-reference |
| `--mcp-config` | Loads MCP servers from JSON files or strings; with `-p` waits for pending servers up to `MCP_TIMEOUT` (30 s default; v2.1.221+). | `--mcp-config <file\|json>` | cli-reference |
| `--metadata` | With `--environment`, labels new session for orchestrator; repeatable. Requires v2.1.328+. | `--metadata <key=value>` | cli-reference |
| `--model` | Session model by alias (`sonnet`, `opus`, `haiku`, `fable`) or full name; overrides `model` setting and `ANTHROPIC_MODEL`. | `--model <alias\|name>` | cli-reference |
| `--name` | Session display name shown in `/resume` and terminal title; resumable by name; `/rename` changes it and shows it on prompt bar. | `--name`, `-n` | cli-reference |
| `--no-session-persistence` | Sessions not saved to disk, not resumable; print mode only. | `--no-session-persistence`; `CLAUDE_CODE_SKIP_PROMPT_HISTORY` (any mode) | cli-reference |
| `--output-format` | Print-mode output format: `text`, `json`, `stream-json`. | `--output-format <fmt>` | cli-reference |
| `--permission-mode` | Starts in `default`, `acceptEdits`, `plan`, `auto`, `dontAsk`, `bypassPermissions`, or `manual` (alias of default, UI label Manual, v2.1.200+); overrides `defaultMode`. | `--permission-mode <mode>` | cli-reference |
| `--permission-prompt-tool` | MCP tool (`mcp__<server>__<tool>`) that answers permission prompts in non-interactive mode; cannot approve MCP tools requiring user interaction (v2.1.199+). | `--permission-prompt-tool <tool>` | cli-reference |
| `--permission-prompts` | Who answers prompts in print mode: `host` (default; SDK host or prompt tool) or `none` (deny). Requires v2.1.259+. | `--permission-prompts <host\|none>` | cli-reference |
| `--plugin-dir` | Loads plugin from directory or `.zip`, or a folder of plugins (v2.1.265+), session only; repeat flag per path. | `--plugin-dir <path>` | cli-reference |
| `--plugin-url` | Fetches plugin `.zip` from URL for this session; repeatable or space-separated. | `--plugin-url <url>` | cli-reference |
| `--print` | Prints response without interactive mode. | `--print`, `-p` | cli-reference |
| `--prompt-suggestions` | Emits `prompt_suggestion` message with predicted next prompt after each turn; needs `--print`, stream-json, `--verbose`. | `--prompt-suggestions` | cli-reference |
| `--ref` | With `--environment`, bases checkout on a named ref. Requires v2.1.224+. | `--ref <branch>` | cli-reference |
| `--remote` | Deprecated alias for `--cloud`. | `--remote` | cli-reference |
| `--remote-control` | Starts interactive session with Remote Control enabled; optional session name. | `--remote-control ["name"]`, `--rc` | cli-reference |
| `--remote-control-session-name-prefix` | Prefix for auto-generated Remote Control session names; default hostname, e.g. `myhost-graceful-unicorn`. | flag; `CLAUDE_REMOTE_CONTROL_SESSION_NAME_PREFIX` | cli-reference |
| `--replay-user-messages` | Re-emits stdin user messages on stdout as acknowledgment; needs stream-json input and output. | `--replay-user-messages` | cli-reference |
| `--restricted` | Evaluation-harness mode: removes WebFetch and command/code-running built-in tools, confines file tools, loads only managed settings and `--settings`, refuses bypassPermissions and new cloud sessions. Requires v2.1.248+. | `--restricted` | cli-reference |
| `--resume` | Resumes by ID, name or `.jsonl` path, or opens picker; background sessions marked `bg`; resuming a running one attaches (v2.1.285+). ID search spans all projects (v2.1.223+). | `--resume [id\|name\|path]`, `-r` | cli-reference |
| `--safe-mode` | Starts with customizations disabled (CLAUDE.md, skills, plugins, hooks, MCP, commands, agents, output styles, workflows, custom themes, keybindings, status line, LSP, auto memory). Sets `CLAUDE_CODE_SAFE_MODE`. | `--safe-mode` | cli-reference |
| `--session-id` | Uses a specific session ID (valid UUID). | `--session-id <uuid>` | cli-reference |
| `--setting-sources` | Comma-separated setting sources to load: `user`, `project`, `local`. | `--setting-sources user,project` | cli-reference |
| `--settings` | Settings JSON file path or inline JSON overriding same keys for session; most lists merge; file max 2 MiB. | `--settings <path\|json>` | cli-reference |
| `--strict-mcp-config` | Loads only MCP servers passed with `--mcp-config`. | `--strict-mcp-config` | cli-reference |
| `--system-prompt` | Replaces entire system prompt with text. | `--system-prompt "<text>"` | cli-reference |
| `--system-prompt-file` | Replaces system prompt with file contents. | `--system-prompt-file <path>` | cli-reference |
| `--system-prompt-snapshot` | `off` rebuilds system prompt every request; `on` (default) reuses prompt recorded on first request until compaction. Requires v2.1.257+. | `--system-prompt-snapshot <on\|off>` | cli-reference |
| Dynamic boundary marker | Line `__SYSTEM_PROMPT_DYNAMIC_BOUNDARY__` splits custom prompt into cached static part and changing part. Requires v2.1.275+. | marker line inside replacement prompt | cli-reference |
| `--teleport` | Resumes a cloud session in local terminal. | `--teleport` | cli-reference |
| `--teammate-mode` | Agent-team teammate display: `in-process` (default), `auto`, `tmux`, `iterm2`; overrides `teammateMode`. | `--teammate-mode <mode>` | cli-reference |
| `--tmux` | Creates tmux session for the worktree; needs `--worktree`; uses iTerm2 native panes when available, `--tmux=classic` for traditional tmux. | `-w <name> --tmux` | cli-reference |
| `--tools` | Restricts built-in tools: `""` none, `"default"`, or names; default set omits `Glob` and `Grep` on macOS, Linux, WSL; MCP tools unaffected. | `--tools "Bash,Edit,Read"` | cli-reference |
| `--verbose` | Verbose logging, full turn-by-turn output; overrides `viewMode` setting for session. | `--verbose` | cli-reference |
| `--version` | Prints version number. | `--version`, `-v` | cli-reference |
| `--worktree` | Starts in isolated git worktree at `<repo>/.claude/worktrees/<name>` (name generated if omitted); `#<number>` or PR/MR URL branches from it (GitLab MR v2.1.233+). | `--worktree [name]`, `-w` | cli-reference |

## Headless / print mode - Verified 2026-12-01 against headless

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / env var) | Doc slug |
| :- | :- | :- | :- |
| Print mode | Runs non-interactively and exits. Rejects `--bg`, and `--cloud` with task text; `--cloud <session-id> -p` queues a message into that cloud session. | `claude -p "<prompt>"`, `--print` | headless |
| Exit codes | 0 on success, non-zero on failure; invalid flag reported on stderr before run; in-run failure printed as result on stdout. | automatic | headless |
| Bare mode | Skips discovery of hooks, skills, commands, subagents, plugins, MCP, auto memory, CLAUDE.md; reads settings and permission rules; no OAuth/keychain, needs `ANTHROPIC_API_KEY` or `apiKeyHelper`. Planned default for `-p`. | `--bare`; `CLAUDE_CODE_SIMPLE=1` | headless |
| Bare mode context flags | Load context explicitly: system prompt additions, settings, MCP servers, custom agents, plugins. Hooks never run in bare mode. | `--append-system-prompt[-file]`, `--settings`, `--mcp-config`, `--agents`, `--plugin-dir`, `--plugin-url` | headless |
| Bare mode runtime limits | Only command-line MCP servers connect; no IDE auto-connect unless `--ide`; no system reminders; no background commands or subagents. Fully enforced from v2.1.286. | `--bare` | headless |
| No trust dialog under `-p` | `-p` shows no workspace trust dialog or per-server approval prompt; project hooks and `.mcp.json` servers run even in untrusted folders unless `--bare`. | `claude -p` | headless |
| Background work wait at exit | After final turn, run waits for background commands, subagents, workflows, Monitor watches, pending `/loop` wakeups; idle cap 10 minutes by default (`0` disables cap). | `CLAUDE_CODE_PRINT_BG_WAIT_CEILING_MS` | headless |
| Waiting notice | After 5 s waiting, stderr (if terminal) prints line starting `Waiting for background work to finish`; with json/stream-json only when stdout is not a terminal. | automatic | headless |
| Multi-turn result printing | When background work starts another turn, `text` prints each turn's result, `json` prints the last. Before v2.1.295 text printed only last. | automatic | headless |
| Long subagent command timeout | Raise default Bash timeout so a subagent command doesn't background and let the run exit 0 early. | `BASH_DEFAULT_TIMEOUT_MS=300000` | headless |
| MCP work at exit | Run does not wait for background MCP tasks; automatically backgrounded MCP call results are lost. | automatic | headless |
| SIGTERM handling | Exits 143, leaves turn unfinished, kills running Bash process trees, runs `SessionEnd` hooks only; send SIGINT or SDK `interrupt()` to end the turn instead. | `kill <pid>` | headless |
| Resume interrupted turn | On resume, interrupted turn left as is unless env var set, then Claude continues it. | `CLAUDE_CODE_RESUME_INTERRUPTED_TURN=1` | headless |
| Deleted working directory | Session keeps running; stream-json emits a warning message when a turn starts; shell commands fail until directory exists. | automatic | headless |
| Piped stdin | Reads stdin as input; capped at 10MB (exceeding exits non-zero with error); unreadable stdin warns on stderr and continues. | `cat file \| claude -p "..."` | headless |
| `text` output | Default plain-text output. | `--output-format text` | headless |
| `json` output | Single JSON with `result`, `session_id`, usage metadata, `total_cost_usd` and per-model cost breakdown (client-side estimates). | `--output-format json` | headless |
| `stream-json` output | Newline-delimited JSON events in real time; waits up to 30 s for slow consumer to drain before exit. | `--output-format stream-json --verbose` | headless |
| Structured output | Schema-conforming output in `structured_output` field; invalid schema prints `Error: --json-schema is not a valid JSON Schema`; `format` keyword not enforced; field absent if no valid output. | `--output-format json --json-schema '<schema>'` | headless |
| Partial message streaming | Emits `stream_event` lines with token deltas such as `text_delta`. | `--include-partial-messages` | headless |
| `result` message | Final per-turn message with response text, running cost total, session metadata, `permission_denials`; find by `type` since later messages can start another turn. | stream-json event | headless |
| Subagent messages in stream | Subagent/forked-skill messages appear as `assistant`/`user` with `parent_tool_use_id` (null for main); by default only `tool_use`/`tool_result` blocks. | stream-json event | headless |
| Forward subagent text | Adds subagent text and thinking blocks at every nesting depth. Forked-skill coverage needs v2.1.265/v2.1.275/v2.1.287 depending on how started. | `--forward-subagent-text`; `CLAUDE_CODE_FORWARD_SUBAGENT_TEXT` | headless |
| `forked-command-` parent ID | Forked skill started via `/<skill-name>` prompt carries a `forked-command-` prefixed parent ID; messages arrive together after it finishes. | `claude -p "/<skill-name>"` | headless |
| `system/api_retry` event | Emitted before retrying a retryable API error; fields `attempt`, `max_retries`, `retry_delay_ms`, `error_status`, `no_response` (v2.1.261+), `error` category, `uuid`, `session_id`. | stream-json event | headless |
| `system/init` event | First stream event: model, tools, MCP servers, loaded plugins, optional `capabilities` array (e.g. `interrupt_receipt_v1`). | stream-json event | headless |
| Plugin load fields | `plugins` (name, path) and `plugin_errors` (plugin, type, message; `path` from v2.1.283) in `system/init`. | stream-json event | headless |
| MCP load fields | `mcp_servers` (name, status incl. `pending`) and `mcp_server_errors` (skip types `unknown_type`, `url_missing_type`, `invalid_config`, `reserved_name`); stderr warning when run in a terminal. | stream-json event | headless |
| `system/plugin_install` event | Install progress before first turn; `status` is `started`, `installed`, `failed` or `completed`. | `CLAUDE_CODE_SYNC_PLUGIN_INSTALL` | headless |
| Hook events in stream | `hook_started`, `hook_progress`, `hook_response` events; SessionStart and Setup hooks always streamed. | `--include-hook-events` | headless |
| `permission_denied` message | With stream-json, denials appear as `permission_denied` system messages and in the result's `permission_denials`. | stream-json event | headless |
| `prompt_suggestion` message | Predicted next user prompt after a turn. | `--prompt-suggestions` | headless |
| Input formats | `text` (default) or `stream-json` on stdin; `--replay-user-messages` echoes user messages back. | `--input-format stream-json` | headless |
| Auto-approve tools | Listed tools run without prompt (not network-path reads); in auto mode a bare `Bash` entry is dropped. | `--allowedTools "Bash,Read,Edit"` | headless |
| Default mode under `-p` | Calls needing approval are denied in Manual mode unless a `PermissionRequest` hook or prompt tool approves; `-p` starts in Manual when nothing sets a mode (v2.1.302+). | automatic | headless |
| Permission mode baselines | `auto` (classifier reviews), `dontAsk` (denies anything that would prompt), `acceptEdits` (writes files, common filesystem commands such as `mkdir`, `touch`, `mv`, `cp`). | `--permission-mode <mode>` | headless |
| Prompts off for unattended runs | Denies anything that would prompt without consulting host; removes tools needing a person (e.g. `AskUserQuestion`); cancels unanswered MCP elicitations. Requires v2.1.259+. | `--permission-prompts none`; `permissions.denyInsteadOfPrompting` | headless |
| Permission prompt tool | MCP tool answers permission prompts for the run. | `--permission-prompt-tool mcp__<server>__<tool>` | headless |
| Skills and commands in `-p` | User-invoked skills and custom commands expand from `/skill-name` in prompt; MCP skills unsupported; terminal-only built-ins such as `/login` unavailable. | `claude -p "/skill-name ..."` | headless |
| Argument-form built-ins in `-p` | `/model`, `/effort`, `/fast`, `/color`, `/rename` take value as argument; `/mcp` prints text status; `/config key=value`; `/output-style [style]` (v2.1.269+). | e.g. `/model sonnet`, `/config verbose=true` | headless |
| Continue / resume in `-p` | Continue latest or specific conversation; session ID found across all projects; `.jsonl` transcript path accepted. | `--continue`; `--resume <id\|path>` | headless |
| System prompt in `-p` | Append or replace system prompt; replacing also drops the git status snapshot. | `--append-system-prompt`, `--system-prompt` | headless |

## Model, effort, thinking and fast mode - Verified 2026-12-01 against model-config, fast-mode

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / env var) | Doc slug |
| :- | :- | :- | :- |
| Model aliases | `default` (clears override), `best` (same as `opus`), `fable`, `sonnet`, `opus`, `haiku`, `sonnet[1m]`, `opus[1m]`, `opusplan`. Aliases resolve per provider and change over versions. | `/model <alias>`; `--model`; `model` setting | model-config |
| Alias resolution (Anthropic API) | `opus` = Opus 5.5 (v2.1.280+), `sonnet` = Sonnet 5.5 (v2.1.284+), `haiku` = Haiku 5.5 (v2.1.293+), `fable` = Fable 5.2 (v2.1.321+; Fable 5 in apps gateway). | automatic | model-config |
| Model selection priority | 1 `/model` in session, 2 `--model`, 3 `ANTHROPIC_MODEL`, 4 `model` setting, 5 `ANTHROPIC_DEFAULT_MODEL` (v2.1.236+). | as listed | model-config |
| `/model` picker | Opens model picker; `Enter` switches and saves default to user settings `model`; `s` switches this session only. `/model <name>` behaves like `Enter`. | `/model`; `Enter`; `s` (`modelPicker:thisSessionOnly`) | model-config |
| Picker price labels | Rows show price only on Anthropic API or proxying gateway; none on third-party providers or apps gateway. Display only. | `/model` | model-config |
| Picker Default row labels | Default row shows resolved model name; labels `Org default` or `Set by ANTHROPIC_DEFAULT_MODEL`; `/model` shows org-default-applies-on-restart text when admin override differs. | `/model` | model-config |
| Hidden / grayed picker rows | Models excluded by `availableModels`, `deniedModels` or org restrictions are hidden; unusable Fable row stays grayed out with a reason; `/model <name>` rejected with error. | `availableModels`, `deniedModels`, `enforceAvailableModels` | model-config |
| Substitution notice | Blocked alias replaced by newest permitted family version, with notice naming requested and substituted models; restricted startup model shows `is restricted by your organization's settings` notice. | automatic | model-config |
| Fable usage-credits row and consent | Picker shows `Requires usage credits` on Fable row; interactive consent prompt to continue on credits or switch to default; may close at `dialogExpiry` (5 min default). Remote answer needs v2.1.323+. | `/model fable`; right arrow cancels deadline | model-config |
| `(auto-updated)` startup model line | Saved `claude-fable-5-1` moves to `fable` alias on Pro/Max/Ultra at first v2.1.321+ run; startup model line can show `(auto-updated)` once. | automatic | model-config |
| Mistyped model warning | Startup warning `⚠ Model "<model>" isn't recognized · did you mean "<suggestion>"?`; unrecognized ID warning states assumed context window. | automatic | model-config |
| Retirement / remap warning | Startup notice names a requested model scheduled for retirement or remapped; written to stderr in `-p` text output from v2.1.182. | automatic | model-config |
| Model on resume | Resumed session keeps saved model except listed cases (alias env vars, retired/excluded model, provider IDs, `haiku`/`opusplan` settings); override with `--model`. | `--resume`, `--continue` | model-config |
| PreModelSwitch hooks | Hooks run before a switch and can block it or ask to confirm; failures shown in `/plugin` Errors tab. | hooks config; `/reload-plugins` | model-config |
| `default` model | Account-type default: Opus 5.5 on plans, API and most providers; Sonnet 5.5 on Foundry; org default replaces it (v2.1.196+). | `/model default` | model-config |
| `opusplan` | Uses `opus` in plan mode, `sonnet` for execution; `opusplan[1m]` requests 1M window (`/model` form needs v2.1.265+). | `/model opusplan` | model-config |
| Fallback model chain | On overload/unavailability tries fallback models in order, max three, for current turn only; notice shown on switch; not shown in `/status`; applies to subagents and compaction. | `--fallback-model a,b`; `fallbackModel` | model-config |
| Automatic (content) model fallback | Safety-flagged cyber/biology requests re-run on a fallback model with transcript notice; session stays on fallback until `/model`. Category-based requires v2.1.219+. | automatic | model-config |
| Ask before switching | `/config` row **Switch models when a message is flagged**: `Ask each time` or switch automatically; prompt offers switch or edit-and-retry; first occurrence may ask to automate. | `/config`; `switchModelsOnFlag` | model-config |
| Effort levels | `low`, `medium`, `high`, `xhigh`, `max` (Opus/Sonnet 4.6 lack `xhigh`); unsupported level falls to highest supported below it; defaults vary per model (`medium` on newest models). | `/effort <level>`; `--effort`; `effortLevel`; `modelSettings`; `CLAUDE_CODE_EFFORT_LEVEL` | model-config |
| Effort resolution order | Env var, in-session pick, `--effort`, settings (`modelSettings` per model / `effortLevel`), model default. | as listed | model-config |
| `/effort` slider | Interactive slider; `Enter` saves level as default per model, `s` session only (v2.1.257+); `max` session-only unless env var; `/effort auto` clears saved level. | `/effort`; `Enter`; `s` | model-config |
| Effort slider in `/model` | Left/right arrows adjust effort when a supported model is selected; new level starts with next message. | `/model`; `Left`/`Right` | model-config |
| Ultracode toggle | Setting (not a level): Claude orchestrates dynamic workflows for substantive tasks; `Tab` flips toggle in slider. Off form and toggle need v2.1.284+; `--effort ultracode` v2.1.203+. | `/effort ultracode [off]`; `Tab`; `--effort ultracode`; `ultracode` setting | model-config |
| Effort display | Session header shows e.g. "with low effort"; footer briefly shows level at startup and on change; none shown when no level is sent. | automatic | model-config |
| `/effort status` | Prints set level, e.g. `Effort level: auto` or `auto (currently <level>)`. | `/effort status` | model-config |
| Send no effort level | API default applies when env var is `auto` or `unset`. | `CLAUDE_CODE_EFFORT_LEVEL=auto` | model-config |
| Effort caps | Levels above cap not offered in `/effort` picker; higher request runs at cap; stderr warning in plain-text `--print`. | `maxEffortLevel`; organization effort limit | model-config |
| Remote effort control | Effort picked from phone/browser via Remote Control applies to that session only. Requires v2.1.234+. | Remote Control effort control | model-config |
| `ultrathink` keyword | Requests deeper reasoning for one turn; raises turn to `xhigh` when typed in terminal prompt, where word shows in rainbow colors (v2.1.311+). Other "think" phrases are plain text. | type `ultrathink`; disable `CLAUDE_CODE_DISABLE_ULTRATHINK=1` (v2.1.316+) | model-config |
| Thinking toggle | Toggles extended thinking for current session. | `Option+T` (macOS) / `Alt+T` | model-config |
| Thinking default | `/config` thinking mode toggle saved as `alwaysThinkingEnabled`; disable via env. | `/config`; `alwaysThinkingEnabled`; `MAX_THINKING_TOKENS=0` | model-config |
| Thinking display | Thinking collapsed by default; `Ctrl+O` verbose mode shows reasoning as gray italic text; API sessions get redacted blocks unless summaries enabled. | `Ctrl+O`; `showThinkingSummaries: true` | model-config |
| Thinking can't be turned off | On Opus 5.5, Sonnet 5.5, Haiku 5.5, Fable models the toggle and `/config` row show `Thinking can't be turned off`. | automatic | model-config |
| Fixed thinking budget | On Opus 4.6 / Sonnet 4.6 only, reverts adaptive reasoning to fixed budget. | `CLAUDE_CODE_DISABLE_ADAPTIVE_THINKING=1`; `MAX_THINKING_TOKENS` | model-config |
| 1M context | Fable, Sonnet 5+, Haiku 5.5, Opus 4.7+ run 1M by default; Opus 4.6 / Sonnet 4.6 need `[1m]` suffix with plan-dependent access (usage credits on some plans). | `/model opus[1m]`, `/model claude-opus-4-6[1m]` | model-config |
| Turn off 1M context | Keeps 200K window; removes `[1m]` variants from picker. | `CLAUDE_CODE_DISABLE_1M_CONTEXT=1` | model-config |
| Auto-compact window | Sets how full context gets before compaction; min 100K; forms `200000`, `500k`, `1M`, bare `200` = 200,000 (`CLAUDE_CODE_AUTO_COMPACT_WINDOW` accepts suffixed values such as `200k` only from v2.1.304); saved per model (v2.1.288+). | `/autocompact <value\|auto>`; `--autocompact`; `autoCompactWindow`; `CLAUDE_CODE_AUTO_COMPACT_WINDOW` | model-config |
| Default compaction thresholds | Native-1M models compact at about 967K tokens; 4.6 models without `[1m]` at 200K; idle compaction via `idleCompaction` setting. | automatic | model-config |
| Assumed window override | Sets context window Claude Code assumes for unrecognized/gateway model IDs. | `CLAUDE_CODE_MAX_CONTEXT_TOKENS`; `modelOverrides`; `CLAUDE_CODE_DISABLE_UNKNOWN_MODEL_WINDOW_ENFORCEMENT=1` | model-config |
| Check current model | Shown in status line (if configured) and `/status` with account info. | `/status` | model-config |
| Custom picker option | Adds one custom entry after built-ins; default description `Custom model (<model-id>)`; gateway discovery can populate picker. | `ANTHROPIC_CUSTOM_MODEL_OPTION[_NAME\|_DESCRIPTION]`; `CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY=1`; `modelPicker` | model-config |
| Alias pinning | Pins what aliases resolve to; `_NAME`, `_DESCRIPTION`, `_SUPPORTED_CAPABILITIES` companions set picker row text and capabilities on third-party providers. | `ANTHROPIC_DEFAULT_{FABLE,OPUS,SONNET,HAIKU}_MODEL`; `CLAUDE_CODE_SUBAGENT_MODEL` | model-config |
| Fast mode toggle | Up to 2.5x faster output at higher per-token price on Fable 5.2, Opus 5.5, Opus 5 (research preview). `/fast` dialog: Space toggles, Enter confirms. | `/fast`; `/fast on`; `/fast off`; `fastMode` | fast-mode |
| Fast mode indicators | Confirmation `Fast mode ON` / `Fast mode OFF`; small `↯` icon next to prompt while active; icon turns gray during rate-limit cooldown. | automatic | fast-mode |
| Fast mode model switching | Enabling on unsupported model switches to Opus; switching to unsupported model turns it off (v2.1.221+); Fable 5.2 needs explicit `/fast` (v2.1.321+). | `/fast`; `/model` | fast-mode |
| Fast mode requirements | Subscription plans bill usage credits only; Team/Enterprise Owner must enable; not on Bedrock, Foundry, Claude Platform on AWS; Agent Platform Fable 5.2 only (v2.1.322+). | `/usage-credits` | fast-mode |
| Fast mode refusal messages | E.g. "Fast mode requires usage credits", "Fast mode has been disabled by your organization", "Fast mode is not available on this provider", evaluation-plan and network-check messages. | `/fast` | fast-mode |
| Fast mode in `-p` / cloud | `-p` only when launched with `--settings '{"fastMode": true}'` (v2.1.205+); cloud sessions `/fast on` session-only (v2.1.271+). | `--settings`; `/fast on` | fast-mode |
| Fast mode persistence | Persists across sessions by default on Anthropic API; per-session opt-in makes each session start off. | `fastModePerSessionOptIn: true` | fast-mode |
| Fast mode rate limit / credits | On rate limit falls back to standard speed with cooldown then re-enables; out of credits shows "Fast mode disabled · Out of usage credits" notification. | automatic | fast-mode |
| Fast mode disable / check overrides | Disables fast mode entirely or skips client-side availability checks. | `CLAUDE_CODE_DISABLE_FAST_MODE=1`; `CLAUDE_CODE_SKIP_FAST_MODE_NETWORK_ERRORS=1`; `CLAUDE_CODE_SKIP_FAST_MODE_ORG_CHECK=1` | fast-mode |
| Agent Platform fast messages | `Using standard speed on Fable 5.2 · fast mode wasn't available`; `Fast mode paused: ... trying again in 30m` (v2.1.323+). | `VERTEX_REGION_CLAUDE_FABLE_5_2=global` | fast-mode |

## Cost, usage and rate-limit UI - Verified 2026-12-01 against costs, context-window

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / env var) | Doc slug |
| :- | :- | :- | :- |
| `/usage` Session block | Shows `Estimated cost`, `Total duration (API)`, `Total duration (wall)`, `Total code changes`, `Usage by model` (input, output, cache read, cache write, cost). Resets on `/clear` (v2.1.211+). | `/usage` | costs |
| Cost estimate basis | Dollar figure computed locally at list price; with managed `modelPricing` the line notes `at your organization's configured rates` (v2.1.242+). Data-residency responses multiplied by 1.1. | `modelPricing` | costs |
| `Prompt cache (main)` line | Session block line: request count, share of input from cache, misses with likely cause (v2.1.260+), expected rebuilds, warm/cold with TTL. Main conversation only. Requires v2.1.251+. | `/usage` | costs |
| Plan usage bars | Subscribers see plan usage bars, activity stats and a usage breakdown on the same screen. | `/usage` | costs |
| Usage attribution | Recent usage attributed to skills, subagents, plugins, individual MCP servers as percentages. Pro/Max/Ultra/Team/Enterprise only. | `/usage` | costs |
| Usage recommendations | One row per suggestion, each starting with a share of recent usage (at least 10%), e.g. `25%  Trim ~/code/api/CLAUDE.md · 49k tokens per request`. | `/usage` | costs |
| Loops rows | Row per heaviest `/loop` or session-scoped scheduled task: fire rate, run count, total and per-run tokens, last run. Requires v2.1.242+. | `/usage` | costs |
| Day / week switch | Switches breakdown between last 24 hours and last 7 days; figures from local session history only. | `d` / `w` in `/usage` | costs |
| Fix shortcut | Footer hint such as `f to fix 2 of 3`; `f` runs `/effort` rows and prompts Claude for other actionable rows. Hidden while Remote Control connected. Requires v2.1.305+. | `f` in `/usage` | costs |
| Usage-credits row | Shows monthly usage-credit spend against spend limit, or `Unlimited`; Team/Enterprise show own spend. All plans from v2.1.236. | `/usage` | costs |
| Last-known usage | When usage request fails, shows bars from past 60 minutes with `Showing last-known usage` note; `rate limited until <time>` refers to the fetch, not work. | `r` to retry in `/usage` | costs |
| Token counter beside spinner | Spinner line can end with elapsed time and live output-token count, e.g. `Deciphering… (10m 27s · ↓ 5.5k tokens)`; per-turn, resets on turn start and compaction; hidden when narrow or in screen reader mode. | automatic | costs |
| `/insights` | Analyzes up to 200 recent local sessions, writes HTML report to `~/.claude/usage-data/report.html` plus timestamped copies; header shows e.g. `200 sessions (412 total)`. | `/insights` | costs |
| `/usage-credits` | Opens claude.ai usage settings, or (Team/Enterprise without billing access) confirms then sends a request to admins. Needs claude.ai login; some Enterprise cases need v2.1.248+. | `/usage-credits` | costs |
| Spend-limit prompt | On Pro/Max/Ultra, reaching spend limit with credits left prompts to raise or remove limit inside the CLI. | automatic | costs |
| Usage limit messages | "You've hit your session limit" / "weekly limit" (shows reset time), "Opus limit" / "Sonnet limit", individual/org/team spend limit messages. | automatic | costs |
| Auto-continue after limit | Wait and continue interrupted task after reset; chosen from `/rate-limit-options` or automatic. Requires v2.1.234+. | `/rate-limit-options`; `autoContinueAtUsageLimit` | costs |
| Context / auto-compact warning | Warning that conversation is near the auto-compact window; not a usage limit. | automatic | costs |
| Status line cost | Same session cost total available to status line scripts; `prompt_cache` object exposes cache numbers. | `statusLine` | costs |
| `/context` | Live breakdown of context usage by category with optimization suggestions, including which CLAUDE.md and auto memory files loaded. | `/context` | context-window |
| `/compact` with focus | Replaces conversation with structured summary; optional instructions choose what to keep. | `/compact [instructions]` | context-window |
| Partial summarize | Select a message in `/rewind`, choose **Summarize from here** or **Summarize up to here**. | `/rewind` | context-window |
| What survives compaction | System prompt, output style, root CLAUDE.md, auto memory, skill descriptions (v2.1.304+), plan re-injected; up to five recent files re-read; file over 5,000 tokens shown as `Referenced file`. | automatic | context-window |
| `/memory` | Opens and edits loaded CLAUDE.md and auto memory files. | `/memory` | context-window |
| `/clear` | Starts fresh context between unrelated tasks. | `/clear` | context-window |

## Terminal setup, notifications, title, progress bar, themes, width cap, paste handling - Verified 2026-12-01 against terminal-config, settings-reference

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / env var) | Doc slug |
| :- | :- | :- | :- |
| Newline without setup | `Ctrl+J`, or `\` then Enter, inserts a line break in every terminal. | `Ctrl+J`; `\`+`Enter` | terminal-config |
| Shift+Enter support | Works natively in Ghostty, Kitty, iTerm2, WezTerm, Warp, Windows Terminal 1.25+; kitty-protocol terminals (foot, Alacritty 0.16+) need v2.1.269+; unavailable in gnome-terminal, older Windows Terminal, JetBrains. | `Shift+Enter` | terminal-config |
| `/terminal-setup` | Writes Shift+Enter binding for VS Code, Cursor, Devin Desktop, Alacritty <0.16, Zed; prints `Installed VSCode terminal Shift+Enter key binding`; run outside tmux/screen. | `/terminal-setup` | terminal-config |
| `/terminal-setup` editor side effects | VS Code/Cursor/Devin: sets `terminal.integrated.gpuAcceleration` off and `mouseWheelScrollSensitivity`; Zed: backs up and merges `keymap.json`. | `/terminal-setup` | terminal-config |
| Swap newline / submit keys | Remap newline and submit actions. | `chat:newline`, `chat:submit` in keybindings file | terminal-config |
| Option as Meta (macOS) | Option shortcuts (e.g. Option+Enter newline, Option+P model switch) need terminal Option-as-Meta; `/terminal-setup` enables it in Apple Terminal (macOS 26 and earlier) and turns off audible bell. | terminal setting; `/terminal-setup` | terminal-config |
| iTerm2 clipboard access | `/terminal-setup` in iTerm2 enables terminal clipboard access so `/copy` works; detected even inside tmux. | `/terminal-setup` | terminal-config |
| Default notification | When Claude finishes or waits on permission while user seems away: desktop notification in Ghostty, Kitty, iTerm2; silent bell character in Apple Terminal if audible bell off; nothing elsewhere. | `preferredNotifChannel: "auto"` | terminal-config |
| Notification channel | Values `auto`, `terminal_bell`, `iterm2`, `iterm2_with_bell`, `kitty`, `ghostty`, `notifications_disabled`; `/config` label **Local notifications**. Over SSH `auto` works from v2.1.326. | `preferredNotifChannel` | terminal-config |
| iTerm2 alert forwarding | iTerm2 shows notifications only after enabling Notification Center Alerts and escape sequence-generated alerts. | iTerm2 settings | terminal-config |
| Notification hook | Hook runs alongside built-in notification, e.g. plays a sound; for terminals with no desktop notification such as Warp or VS Code terminal. | `hooks.Notification` | terminal-config |
| Session status protocol | Terminals implementing OSC 7501 Program Status Protocol show working / waiting / done per session; no setting; not inside tmux or background sessions. Requires v2.1.295+. | automatic; off with `CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1` | terminal-config |
| Title status glyph | Tab title starts with a status glyph except in terminals reporting OSC 7501 support. | automatic | terminal-config |
| Terminal title | Tab title generated from conversation; shows session name after `/rename` or `--name` unless disabled. | `terminalTitleFromRename`; `CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1` | settings-reference |
| Terminal progress bar | Reports in-progress state to tab/taskbar while working or background agents run; ConEmu, Ghostty 1.2.0+, iTerm2 3.6.6+. `/config` label **Terminal progress bar**. | `terminalProgressBarEnabled` | settings-reference |
| tmux configuration | `allow-passthrough on` for notifications from visible pane, `focus-events on`, `extended-keys on` plus `terminal-features 'xterm*:extkeys'` for Shift+Enter; restart needed. tmux <3.3 needs explicit channel. | `~/.tmux.conf` | terminal-config |
| Windows Backspace fix | `^H` Backspace read as Ctrl+Backspace on Windows (not mintty/cygwin); variable `0` makes it single-character, `1` forces word delete on macOS/Linux. | `CLAUDE_CODE_BS_AS_CTRL_BACKSPACE` | terminal-config |
| Theme picker | Chooses theme; auto option follows terminal light/dark background. | `/theme`; `/config` Theme; `theme` | terminal-config |
| Built-in themes | `auto`, `dark` (default), `light`, `dark-daltonized`, `light-daltonized`, `dark-ansi`, `light-ansi`; custom as `custom:<slug>` or `custom:<plugin-name>:<slug>`. | `theme` | settings-reference |
| Custom theme editor | `/theme` lists custom and plugin themes; **New custom theme…** creates one interactively with live preview; `Ctrl+E` edits highlighted custom theme. | `/theme`; `Ctrl+E` | terminal-config |
| Custom theme file | JSON in `~/.claude/themes/<slug>.json` with optional `name`, `base` (built-in preset, default `dark`), `overrides` (token to color); directory watched and hot-reloaded. | file in `~/.claude/themes/` | terminal-config |
| Theme color values | `#rrggbb`, `#rgb`, `rgb(r,g,b)`, `ansi256(n)`, `ansi:<name>` (16 ANSI names); unknown tokens and invalid values ignored. | `overrides` | terminal-config |
| Theme tokens: text/accent | `claude`, `text`, `inverseText`, `inactive`, `subtle`, `suggestion`, `permission`, `remember`. | `overrides` | terminal-config |
| Theme tokens: status | `success`, `error`, `warning` (also auto mode indicator), `merged`. | `overrides` | terminal-config |
| Theme tokens: input/modes | `promptBorder`, `planMode`, `autoAccept`, `bashBorder`, `ide`, `fastMode`, `effortUltra` (override effective v2.1.239+). | `overrides` | terminal-config |
| Theme tokens: diff | `diffAdded`, `diffRemoved`, `diffAddedDimmed`, `diffRemovedDimmed`, `diffAddedWord`, `diffRemovedWord`. | `overrides` | terminal-config |
| Theme tokens: backgrounds | `userMessageBackground`, `bashMessageBackgroundColor`, `memoryBackgroundColor` (both renderers); `userMessageBackgroundHover`, `selectionBg`, `composerSidebarBackground` (fullscreen only). | `overrides` | terminal-config |
| Theme tokens: usage and labels | `rate_limit_fill`, `rate_limit_empty`, `briefLabelYou`, `briefLabelClaude`. | `overrides` | terminal-config |
| Theme tokens: shimmer, subagent, rainbow | `<token>Shimmer` pairs for spinner gradient; `<color>_FOR_SUBAGENTS_ONLY` for eight subagent colors; `rainbow_<color>[_shimmer]` for `ultrathink`. | `overrides` | terminal-config |
| Fullscreen rendering switch | Fixes flicker and scroll jumps; saves preference, relaunches conversation intact; scroll with mouse or PageUp. Not available in screen reader mode. | `/tui fullscreen`; `tui`; `CLAUDE_CODE_NO_FLICKER=1` | terminal-config |
| Force synchronized output | Stops flicker without changing renderer when terminal supports synchronized output but is not auto-detected (e.g. Emacs `eat`). | `CLAUDE_CODE_FORCE_SYNC_OUTPUT=1` | terminal-config |
| Response width cap | Wraps prose (paragraphs, headings, lists, blockquotes) at N columns, minimum 40; tables and code blocks keep full width. Requires v2.1.282+. | `maxProseWidth` | terminal-config |
| Paste collapse | Paste over 800 characters or more than three lines collapses to placeholder like `[Pasted text #1 +120 lines]`; full content sent on submit; invisible Unicode removed on Enter. | paste | terminal-config |
| Pasted text marking | Claude sees placeholder content marked as pasted rather than typed. | automatic | terminal-config |
| Delete / restore collapsed paste | Word/line deletes (`Ctrl+W`, `Ctrl+K`, vim `df]`) reaching into a placeholder remove it whole; restore with `Ctrl+Y` or vim `p`. | `Ctrl+Y`; `p` | terminal-config |
| Paste cache | Paste content kept under `~/.claude/paste-cache/` for history recall; expired paste triggers a notification and placeholder removal or cancelled submission. | `cleanupPeriodDays` | terminal-config |
| Vim prompt editing | Vim-style NORMAL/VISUAL subset; Enter still submits in INSERT; `o`/`O` or Ctrl+J for newline; two-key INSERT remap to Escape. | `/config` Editor mode; `editorMode: "vim"`; `vimInsertModeRemaps` | terminal-config |

## Accessibility, screen-reader mode, reduced motion - Verified 2026-12-01 against accessibility

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / env var) | Doc slug |
| :- | :- | :- | :- |
| Screen reader mode | Replaces visual interface with plain linear labeled text; opt-in; terminal only. Precedence: flag over env var over user setting; env `0` forces off. Requires v2.1.181+. | `--ax-screen-reader`; `CLAUDE_AX_SCREEN_READER=1`; `axScreenReader: true` | accessibility |
| Confirmation line | First printed line: `[Screen Reader Mode: on via flag]`, `... via env]` or `... via settings]`. | automatic | accessibility |
| Project settings cannot enable | Project/local settings are ignored for the mode; startup line `Screen reader mode is off: project settings can't turn it on`. | user settings only | accessibility |
| Startup quiet wait | Waits 3 seconds after confirmation line before drawing prompt; any key ends wait. Variable requires v2.1.217+. | `CLAUDE_AX_STARTUP_QUIET_MS` | accessibility |
| Cursor pre-park | Holds terminal cursor at line start for given milliseconds before writing a new or changed line. Requires v2.1.233+. | `CLAUDE_AX_PREPARK_MS` | accessibility |
| Flat output rules | No box-drawing chrome, no color-only cues, no redraws of unchanged content, spinners static text, tables as `Header: value` sentences, diffs as `+`/`-` lines. | automatic in mode | accessibility |
| Renderer in mode | `tui` setting ignored; scrolling text in native scrollback; `/tui fullscreen` prints an explanation; attached background sessions still use alternate screen. | automatic | accessibility |
| Transcript labels | Messages start with `you:`, `claude:`, `thinking:`, `tool:`, `tool error:`, `error:`, `warning:`, `Permission Required:`, `Cost:` (exit summary). | automatic in mode | accessibility |
| Caret-tracked input | Terminal cursor stays on input caret; only changed characters written; deleted words/lines announced for `Ctrl+W`, `Alt+D`, `Ctrl+U`, `Ctrl+K` and platform variants. | automatic in mode | accessibility |
| Mode-change announcement | `Shift+Tab` cycling announces mode once, e.g. `[plan mode on]`, `[accept edits on]`; command-driven changes such as `/plan` not announced. | `Shift+Tab` | accessibility |
| Turn markers | OSC 133 shell-integration markers at turn boundaries enable terminal jump-to-prompt keys (iTerm2 Cmd+Shift+Up; VS Code Ctrl/Cmd+Up); not emitted in WezTerm. | terminal key | accessibility |
| Numbered menus | Arrow-key menus and permission prompts become numbered lists with `Select with numbers` prompt; Escape cancels where stated; `/effort` slider also numbered. | type number + Enter | accessibility |
| Yes/no prompts | Typed `y`/`n` (or `yes`/`no`) plus Enter instead of two-option menu. | `y` / `n` | accessibility |
| Attention bell | Rings terminal bell when a reply finishes, a prompt/dialog needs an answer, or a tool running over 5 seconds finishes. | automatic in mode; elsewhere `preferredNotifChannel: "terminal_bell"` | accessibility |
| Magnifier cursor | Keeps terminal cursor visible, following input caret and (v2.1.218+) highlighted rows in menus such as `/config`, `/plugin`. | `CLAUDE_CODE_ACCESSIBILITY=1` | accessibility |
| Reduced motion | Reduces or turns off spinner, shimmer and flash animations; `/config` label **Reduce motion**. | `prefersReducedMotion: true` | accessibility |
| Colorblind themes | `dark-daltonized` and `light-daltonized` themes. | `theme`; `/theme` | accessibility |
| Known limitations | Not auto-enabled by a running screen reader; costs announced only at exit; `-p` unchanged; leave attached background session with Left Arrow on empty prompt or Ctrl+Z. | n/a | accessibility |
| VS Code announcements | VS Code extension chat panel announces conversation activity to screen readers without settings. Requires v2.1.236+. | automatic | accessibility |

## Voice dictation - Verified 2026-12-01 against voice-dictation

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / env var) | Doc slug |
| :- | :- | :- | :- |
| Voice dictation | Live speech-to-text into prompt input; audio streamed to Anthropic. Needs claude.ai account (not API key/Bedrock/Agent Platform/Foundry) and local microphone; no cloud or SSH sessions. | `/voice` | voice-dictation |
| `/voice` forms | Toggle keeping mode; enable hold mode; enable tap mode; disable. Prints e.g. `Turned on voice mode (hold). Hold space to record.` | `/voice`, `/voice hold`, `/voice tap`, `/voice off` | voice-dictation |
| Voice settings | Persist dictation: `enabled`, `mode` (`hold`/`tap`), `autoSubmit`. | `voice` object in user settings | voice-dictation |
| Footer hint | First three sessions show `hold space to speak` in input footer when prompt empty; follows rebinding; hidden with custom status line. | automatic | voice-dictation |
| Hold mode | Push-to-talk (default): hold key, footer shows `keep holding…` during warmup then `listening…`; release finalizes; transcript inserted at cursor, dimmed until final. | hold `Space` | voice-dictation |
| Mic level cursor | While recording, prompt cursor becomes a bar rising and falling with mic level unless reduced motion is on. | automatic; `prefersReducedMotion` | voice-dictation |
| Auto-submit (hold) | Sends prompt on key release when transcript has at least three words. | `voice.autoSubmit: true` | voice-dictation |
| Tap mode | Tap to start with empty prompt, footer shows `● REC · tap to send`; tap again submits if three or more words, else inserts only. | `/voice tap`; tap `Space` | voice-dictation |
| Tap auto-stop | Recording stops after 60 seconds without words or 10 minutes total (15 s / two minutes before v2.1.332); words stay unsent; footer shows `dictation stopped ...` reason. | automatic | voice-dictation |
| Resume stopped recording | `Enter` sends kept words; cursor at end plus tap resumes recording. Footer text `text kept, Enter to send`. | `Enter`; tap `Space` | voice-dictation |
| Cancel recording | Stops microphone, discards transcript, restores prior prompt; the press does nothing else. | `Esc` or `Ctrl+C` | voice-dictation |
| Agent view dictation | In hold mode, dictation works in agent view dispatch input or peek-panel reply. | hold push-to-talk key | voice-dictation |
| Dictation language | Uses `language` setting, default English; 20 supported languages; unsupported setting warns and falls back to English. | `/config`; `language` | voice-dictation |
| Rebind dictation key | Action `voice:pushToTalk` in `Chat` context, default `Space`; one key at a time; modifier combos like `meta+k` skip warmup. | `~/.claude/keybindings.json` | voice-dictation |
| Space outside prompt | In transcript viewer `Space` pages; in vim non-INSERT it is a command; rebind to dictate there. | rebind `voice:pushToTalk` | voice-dictation |
| Recording backends | Native module on macOS, Linux, Windows; Linux falls back to `arecord` or SoX `rec`; WSL needs WSLg. | automatic | voice-dictation |
| Coding vocabulary hints | Recognition tuned for dev terms; project name and git branch added as hints. | automatic | voice-dictation |
| Voice error messages | E.g. `/voice needs a Claude subscription`, `Microphone access is denied`, `Voice mode needs SoX to record`, `No audio detected from microphone`, `Voice connection failed`, `No speech detected`. | automatic | voice-dictation |
| Failure pause | Three failures within 10 seconds pause dictation: `Voice input is failing repeatedly and has been paused`. | automatic | voice-dictation |
| Usage accounting | Transcription consumes no Claude messages or tokens and does not count toward `/usage` limits. | n/a | voice-dictation |

## IDE integration as seen from the terminal - Verified 2026-12-01 against vs-code, jetbrains (key bindings and setting names grepped; JetBrains networking rows not re-read)

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / env var) | Doc slug |
| :- | :- | :- | :- |
| `/ide` connect | Connects CLI in an external terminal to a running VS Code or JetBrains IDE; confirms e.g. `Connected to IntelliJ IDEA.`; failure shows "No available IDEs detected". | `/ide` | jetbrains |
| Auto-connect in IDE terminal | Running `claude` in the IDE's integrated terminal connects automatically (VS Code extension must be installed; not auto-installed since v2.1.318). | run `claude` in integrated terminal | vs-code |
| `--ide` flag | Auto-connects at startup when exactly one valid IDE is available. | `--ide` | cli-reference |
| Auto-connect from external terminal | Connects to a running IDE at startup from an external terminal; `/config` label **Auto-connect to IDE (external terminal)**; default `false`; global config only. | `autoConnectIde`; `CLAUDE_CODE_AUTO_CONNECT_IDE` | settings-reference |
| Extension auto-install | `/ide` from an external terminal installs the extension into running VS Code, Cursor or Devin Desktop; `/config` label **Auto-install IDE extension**; default `true`. | `autoInstallIdeExtension`; `CLAUDE_CODE_IDE_SKIP_AUTO_INSTALL=1` | settings-reference |
| IDE status in `/status` | `/status` shows IDE as "Not connected" when the extension is missing. | `/status` | vs-code |
| Diff in IDE | Proposed `Edit`/`Write` changes open in the IDE's native diff viewer instead of the terminal. `/config` row **Diff tool** appears only while connected: `auto` or `terminal`. | `/config` Diff tool; `diffTool` | jetbrains |
| Selection and open-file context | While connected, each prompt includes current editor selection and active file path; transcript shows `⧉ Selected N lines from <file>`. Queued messages keep selection at Enter. | automatic | vs-code |
| Attach Selection / Open File settings | VS Code settings turn off selection (v2.1.300+) or open-file (v2.1.271+) context; also apply to `claude` in the integrated terminal. | `claudeCode.attachSelection`, `claudeCode.attachOpenFile` | vs-code |
| Exclude files from IDE context | A `Read` deny rule blocks both selected text and open-file notice for matching files; VS Code exclude/ignore filter covers chat panel only, not terminal. | `permissions.deny` `Read(...)` | vs-code |
| Insert file reference (VS Code) | Inserts @-mention with path and line numbers, e.g. `@app.ts#5-10`; editor must be focused. | `Option+K` (Mac) / `Alt+K` | vs-code |
| Insert file reference (JetBrains) | Inserts file references such as `@src/auth.ts#L1-99`. | `Cmd+Option+K` (Mac) / `Alt+Ctrl+K` | jetbrains |
| Quick launch / focus | Opens Claude Code from the editor (JetBrains) or toggles focus between editor and Claude (VS Code). | `Cmd+Esc` (Mac) / `Ctrl+Esc` | jetbrains |
| Diagnostics sharing | Claude reads IDE diagnostics by calling `mcp__ide__getDiagnostics`; one file per call in JetBrains; not requested automatically after edits. | tool `mcp__ide__getDiagnostics` | jetbrains |
| Jupyter execution (VS Code) | `mcp__ide__executeCode` inserts a cell and asks via native Quick Pick **Execute** / **Cancel** before running Python in the notebook kernel. | tool `mcp__ide__executeCode` | vs-code |
| Built-in `ide` MCP server | Local server named `ide`, hidden from `/mcp`; unencrypted `ws://`, auth token in lock file `~/.claude/ide/<port>.lock` sent as `X-Claude-Code-Ide-Authorization`. | automatic; `CLAUDE_CONFIG_DIR` moves lock file | vs-code |
| VS Code terminal mode | Extension opens CLI-style interface instead of graphical panel; command **Open in Terminal**. | `claudeCode.useTerminal` | vs-code |
| Run CLI in VS Code | Open integrated terminal and run `claude`; needs standalone CLI install since extension does not add `claude` to PATH. | `` Ctrl+` `` / `` Cmd+` `` then `claude` | vs-code |
| Shared history with CLI | Extension and CLI share conversation history; continue an extension conversation via interactive picker. | `claude --resume` | vs-code |
| CLI vs extension parity | CLI has all commands and skills and the `!` Bash shortcut; extension has a subset and no `!` shortcut; both have checkpoints and MCP config. | n/a | vs-code |
| Resume cloud sessions in VS Code | Session history Web tab lists claude.ai cloud and Remote Control sessions; downloads a copy, no sync back. Needs Claude.ai Subscription sign-in. | Session history > Web | vs-code |
| JetBrains Option+Enter setting | macOS plugin setting makes Option+Enter insert newlines in prompts; requires terminal restart. | Settings > Tools > Claude Code [Beta] | jetbrains |
| JetBrains ESC fix | Uncheck "Move focus to the editor with Escape" so ESC interrupts Claude Code in JetBrains terminals. | Settings > Tools > Terminal | jetbrains |
| JetBrains Claude command | Plugin runs `claude` in integrated terminal; custom command path setting; "Cannot launch Claude Code" notification if not on PATH; WSL command form. | plugin **Claude command** setting | jetbrains |
| JetBrains remote / WSL | Remote Development needs plugin on host; WSL2 "No available IDEs detected" fixed by firewall rule, mirrored networking, or all-interfaces setting. | plugin Networking (Advanced) | jetbrains |
| JetBrains terminal newline | Shift+Enter unavailable in JetBrains terminals; use Ctrl+J or `\` then Enter. | `Ctrl+J` | terminal-config |
| `/terminal-setup` for VS Code-family | Installs Shift+Enter binding and adjusts GPU acceleration and wheel sensitivity in VS Code, Cursor, Devin Desktop terminals. | `/terminal-setup` | terminal-config |
| IDE theme token | `ide` color token controls the IDE connection indicator. | theme `overrides.ide` | terminal-config |

## Remote Control, cloud (web) sessions, teleport, mobile, desktop handoff, deep links, session sharing - Verified 2026-12-01 against remote-control, claude-code-on-the-web, desktop, deep-links, share-sessions (spot-check)

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / env var) | Doc slug |
| :- | :- | :- | :- |
| Remote Control | Connects claude.ai/code or the Claude mobile app to a session running locally; execution stays local. Pro/Max/Ultra/Team/Enterprise; no API keys, third-party providers, custom `ANTHROPIC_BASE_URL` or apps gateway. | `claude remote-control`; `--remote-control`; `/remote-control` | remote-control |
| Server mode | Runs as server waiting for remote connections; shows URL; terminal shows connection status and tool activity. Alias `claude rc`. | `claude remote-control` | remote-control |
| Server QR toggle | Shows or hides a QR code for the session URL in server mode. | `Space` | remote-control |
| Server one-time confirmation | Asks `Enable Remote Control? (y/n)` until accepted; untrusted directory asks `Trust <directory>? [y/N]`. | `y` / `n` | remote-control |
| Server flags: naming | `--name` sets session title; name prefix defaults to hostname. | `--name "..."`; `--remote-control-session-name-prefix`; `CLAUDE_REMOTE_CONTROL_SESSION_NAME_PREFIX` | remote-control |
| Server flags: resume | Bring back last session or one by ID within about four hours of stopping. Requires v2.1.200+. | `-c`/`--continue`; `--session-id <id>` | remote-control |
| Spawn modes | `same-dir` (default), `worktree` (own git worktree per session), `session` (single session). Saved choice printed as `Spawn mode: <mode> (saved for this folder; press w to change)`. | `--spawn <mode>`; `w` toggles at runtime | remote-control |
| Server capacity / pre-created session | Max concurrent sessions (default 32); pre-creates one session in current directory unless disabled. | `--capacity <N>`; `--[no-]create-session-in-dir` | remote-control |
| Server flags: other | `--permission-mode`, `--settings <file>` (v2.1.321+), `--chrome`/`--no-chrome` (v2.1.273+), `--debug[=filter]` (v2.1.282+), `--debug-file`, `--verbose`; `--sandbox` flags removed v2.1.300. | flags after `remote-control` | remote-control |
| Interactive with Remote Control | Normal interactive session also reachable remotely; optional name argument. | `claude --remote-control ["name"]`, `--rc` | remote-control |
| `/remote-control` in session | Starts Remote Control carrying over conversation; first use shows dialog with **Enable Remote Control** / **Never mind**; running again opens status panel with URL, QR code, disconnect. | `/remote-control [name]`, `/rc` | remote-control |
| `/rc active` indicator | Terminal indicator linking to the claude.ai session while connected; hidden when terminal too narrow; changes to show failure, with notification and conversation note. | automatic | remote-control |
| Failure reasons | E.g. another connection took over, session ended or archived elsewhere, server no longer reports session; dialog `Remote Control isn't connected.` | `/remote-control` to reconnect | remote-control |
| Remote session title order | Explicit name, `/rename` title, last meaningful message, auto name like `myhost-graceful-unicorn`; renames from claude.ai update local title. | `--name`; `/rename` | remote-control |
| `/mobile` | Shows QR code for claude.ai/mobile app download; `/ios` and `/android` do the same. | `/mobile`, `/ios`, `/android` | mobile |
| Sync behaviour | Connected devices see compaction progress and `/clear`; `/resume` or `/teleport` disconnects when session has a share link (v2.1.324+); diff pane shows local git changes. | automatic | remote-control |
| Remote model / effort | Model picked on device applies to session (v2.1.238+); effort control (v2.1.234+); `/model <name>` from device also sets default. | device controls | remote-control |
| Fork from browser | **Fork** in session menu continues from a point as a new session. Requires v2.1.277+; not with `--spawn session` or busy sessions. | claude.ai/code session menu | remote-control |
| Auto-connect | `/config` **Enable Remote Control for all sessions**: `on`, `off`, `default`; project/local `true` ignored. | `/config`; `remoteControlAtStartup` | remote-control |
| Second-terminal notice | Resuming in a second terminal prints `Remote Control not started here` and leaves it off there. | `/remote-control` to move | remote-control |
| Disable Remote Control | Refuses server, flag, auto-start and in-session toggle. | `disableRemoteControl` | remote-control |
| Trusted Devices | Requires enrolled device and sign-in at most 18 hours old (biometric step-up) to view or steer sessions; off by default. | claude.ai setting; `/login` enrolls terminal | remote-control |
| Mobile push notifications | `/config` toggles **Push when Claude decides** and **Push when actions required**; `No mobile registered` warning; skipped while typing in terminal. | `/config`; `agentPushNotifEnabled`; `inputNeededNotifEnabled`; `CLAUDE_CLIENT_PRESENCE_FILE` | remote-control, settings-reference |
| Remote limits | One remote session per interactive process; process must keep running; server exits after roughly 10 minutes offline; 403 retries up to three minutes. | n/a | remote-control |
| Forwarded dialog expiry | Non-permission forwarded dialogs close after five minutes by default. Requires v2.1.224+. | `dialogExpiry`; `CLAUDE_CODE_USER_DIALOG_TIMEOUT_MS` | remote-control |
| Commands from mobile/web | Work: `/compact`, `/clear`, `/context`, `/usage`, `/exit`, `/usage-credits`, `/recap`, `/reload-plugins`; argument forms of `/model`, `/effort`, `/fast`, `/color`, `/rename`, `/mcp`, `/config key=value`, `/autocompact`, `/advisor`, `/output-style`, `/focus`. Local-only: `/plugin`, `/resume`. | slash commands | remote-control |
| Attachment note | Undelivered attachments replaced by note such as `[1 of 3 attachments did not arrive]`; photos saved under `~/.claude/uploads/`. | automatic | remote-control |
| Connector re-auth from shell | Prints claude.ai authorization link; then `/mcp reconnect <name>`. | `claude mcp login "claude.ai Slack" --no-browser` | remote-control |
| Remote Control error messages | E.g. `requires a claude.ai subscription`, `requires a full-scope login token`, `is disabled by your organization's policy`, `Remote credentials fetch failed`, `Couldn't reconnect to your Remote Control session`. | `claude doctor`; `claude auth login` | remote-control |
| Create cloud session | Creates cloud session cloning the current GitHub remote at current branch; one repository; parallel sessions per command. Needs claude.ai account. `--remote` deprecated alias. | `claude --cloud "<task>"` | claude-code-on-the-web |
| Local bundle upload | Without usable GitHub remote, bundles and uploads local repo (under 100 MB, git 2.31+); `Left on this machine:` notice names sensitive files excluded. | `CCR_FORCE_BUNDLE=1` | claude-code-on-the-web |
| Cloud follow-up from CLI | Queues one message into a running cloud session and exits; prints `Sent to cloud session.`, ID and View link; `--output-format json` gives `{ok, session_id, url}`. | `claude -p "msg" --cloud <session-id\|url>` | claude-code-on-the-web |
| Teleport | Pulls a cloud session into the terminal; picker without ID. Needs clean git state, same repository, pushed branch, same claude.ai account. One-way from CLI. | `claude --teleport [id]`; `/teleport`, `/tp` | claude-code-on-the-web |
| Teleport from `/tasks` | `/tasks` lists background sessions; `t` teleports into one. | `/tasks` then `t` | claude-code-on-the-web |
| Teleport behaviour | Terminal gets its own copy; compacted history not copied; `was not checked out` prints git commands to run. | automatic | claude-code-on-the-web |
| Cloud permission modes | Mode dropdown offers Accept edits, Plan, Auto; no Bypass permissions; Remote Control from app offers Manual, Accept edits, Plan, Auto. | mode dropdown | mobile |
| Cloud diff view | **Changes** card shows `+42 -18`; diff view supports inline comments and **Compare against** another branch. | claude.ai/code | claude-code-on-the-web |
| Commands in cloud sessions | Text-output commands work (`/compact`, `/context`, `/clear`); `/model`, `/effort`, `/color`, `/rename` take arguments; `/fast` toggles (v2.1.271+); `/config` opens Settings > Code. | slash commands | claude-code-on-the-web |
| Queued message take-back | Click ✕ on a queued message to return its text to the message box. | claude.ai/code | claude-code-on-the-web |
| Archive / delete cloud sessions | Archive hides from sidebar (Archived tab restores); delete is permanent after confirmation. | session menus | claude-code-on-the-web |
| Mobile client | Claude app Code tab reaches cloud sessions, projects, Remote Control; Dispatch being retired; terminal-only commands unavailable. | Claude app > Code | mobile |
| `/desktop` handoff | Saves the CLI session, opens it in Claude Desktop, exits CLI. macOS and x64 Windows with Claude subscription. | `/desktop` | desktop |
| `claude --desktop` | Opens Desktop on current directory; with `--continue` or `--resume <session-id>` prints `Opening session <session-id> in Claude Desktop`. Requires v2.1.285+. | `claude --desktop [--continue \| --resume <id>]` | desktop |
| Desktop `/resume` of CLI sessions | Desktop lists CLI-started sessions, searchable by title, folder, branch; continues the same session, still resumable from terminal. | `/resume` in Desktop | desktop |
| Desktop permission mode labels | Manual (`default`), Accept edits, Plan, Auto, Bypass permissions; `dontAsk` is CLI-only. Earlier labels: Ask permissions, Auto accept edits, Plan mode. | mode selector under prompt box | desktop |
| Desktop diff view | File-by-file diff from **Changes** card (`+12 -1`), per-line comments submitted with Cmd/Ctrl+Enter; **Code review** card for `/code-review` findings. | Desktop UI | desktop |
| Desktop view modes | Normal, Thinking, Verbose transcript views cycled with Ctrl+O. | `Ctrl+O` | desktop |
| Desktop-only vs CLI-only | Desktop adds panes (chat, diff, browser, terminal, file, plan, tasks, subagent), file attachments, sidebar sessions; lacks `--print`, agent teams, Code Mode, `dontAsk`, terminal-dialog commands. | n/a | desktop |
| Desktop CLI flag equivalents | `--model`, `--permission-mode`, `--resume`, `--add-dir`, `--verbose` map to pickers, sidebar and view mode; `--allowedTools`, `--print` have none. | n/a | desktop |
| Shared configuration | Desktop local sessions and CLI share CLAUDE.md, MCP servers, hooks, skills, `~/.claude.json` and `settings.json`; CLI does not read `claude_desktop_config.json`. | `claude mcp add-from-claude-desktop` | desktop |
| Continue in cloud (Desktop) | Session menu moves a local Desktop session to a cloud session with conversation summary. | Desktop **Continue in cloud** | desktop |
| Deep link | `claude-cli://open` opens Claude Code in a new terminal window with directory and pre-filled, unsent prompt. | `claude-cli://open?q=...&cwd=...&repo=...` | deep-links |
| Deep link parameters | `q` prompt (URL-encoded, max 5,000 characters, `%0A` newline); `cwd` absolute path (no network paths or `..`); `repo` `owner/name` resolved to known local clone; `cwd` wins. | URL query | deep-links |
| External-link warning | Line below input reads `Prompt from an external link` until sent or cleared; over 1,000 characters adds count and review advice; welcome header shows chosen path. | automatic | deep-links |
| Handler registration | Registered when anything is sent in an interactive session or agent view starts; user-level handler per OS; terminal chosen per platform (`$TERMINAL` on Linux). | `disableDeepLinkRegistration: "disable"` | deep-links |
| Open deep link from shell | OS opener passes URL to handler. | `open`, `xdg-open`, `Start-Process`, `start ""` | deep-links |
| Other link schemes | VS Code handler `vscode://anthropic.claude-code/open`; Claude Desktop `claude://` links. | URL | deep-links |
| Share session | Share cloud or Remote Control session by link from **Share**: **Private**, **Team** (Team/Enterprise) or **Public** (Pro/Max/Ultra); recipients see full transcript and tool results; not live. | claude.ai/code **Share** | share-sessions |
| Share controls | **Require repository access** and **Show your name** under Settings > Privacy; set back to **Private** to stop; org can disable sharing. | claude.ai settings | share-sessions |

## Goal / loop / scheduled tasks / workflows - Verified 2026-12-01 against goal, scheduled-tasks, routines, workflows

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / env var) | Doc slug |
| :- | :- | :- | :- |
| `/goal <condition>` | Sets a completion condition (up to 4,000 characters) and starts a turn; Claude keeps taking turns until an evaluator model judges it met or impossible. One goal per session. | `/goal <condition>` | goal |
| Goal active indicator | `◎ /goal active` indicator shows how long the goal has been running. | automatic | goal |
| Goal verdicts in transcript | Transcript shows each evaluator verdict (not yet met, met, impossible); `Ctrl+O` shows the reason; achieved or failed entry recorded. | `Ctrl+O` | goal |
| Goal status | Shows condition, running time, turns evaluated, token spend, latest evaluator reason; or last achieved goal's stats. | `/goal` | goal |
| Clear goal | Removes active goal; prints `Goal cleared:` plus condition or `No goal set`; aliases `stop`, `off`, `reset`, `none`, `cancel`; `/clear` also removes it. | `/goal clear` | goal |
| Goal on resume | Active goal restored on every resume route (picker included from v2.1.239); turn count and timer reset. | `--continue`, `--resume` | goal |
| Goal non-interactive | Runs loop to completion in one invocation; Ctrl+C stops; works in desktop app and Remote Control. | `claude -p "/goal ..."` | goal |
| Goal evaluator | Session-scoped prompt-based Stop hook on the small fast model; no tools; billed extra; stalls without tool use stop loop with a warning. | `ANTHROPIC_DEFAULT_HAIKU_MODEL` | goal |
| Goal failure notices | Unrecoverable error: `Goal cleared after an unrecoverable error ... Run /goal again to continue`; transient: `Goal still active` retry notice (max three); `Goal paused` otherwise. v2.1.269+. | automatic | goal |
| Goal check-ins | Background work defers evaluation; check-in after 30 minutes, backing off; at most three idle check-ins between prompts. Requires v2.1.234+ (idle v2.1.236+). | `CLAUDE_CODE_GOAL_CHECKIN_MINUTES` (`0` disables) | goal |
| Goal availability | Follows hooks workspace-trust rule; unavailable with `disableAllHooks` or `allowManagedHooksOnly`; does not change permission mode. | settings | goal |
| `/loop` fixed interval | Bundled skill; converts interval to cron, confirms cadence and job ID; units `s`, `m`, `h`, `d`; leading `30m` or trailing `every 2 hours`; rounds odd intervals. | `/loop 5m <prompt>` | scheduled-tasks |
| `/loop` self-paced | Without interval Claude picks a delay of one minute to one hour each iteration and prints delay and reason; may use Monitor tool instead. | `/loop <prompt>` | scheduled-tasks |
| `/loop` maintenance prompt | Bare `/loop` runs built-in maintenance prompt (unfinished work, PR upkeep, cleanup) or `loop.md`. | `/loop`; `/loop 15m` | scheduled-tasks |
| `loop.md` | Replaces default prompt; project `.claude/loop.md` beats `~/.claude/loop.md`; truncated beyond 25,000 bytes; edits apply next iteration. | file | scheduled-tasks |
| Loop with skill | A skill can be the loop prompt; built-in commands, model-invocation-disabled skills and MCP prompts reach Claude as plain text. | `/loop 20m /review-pr 1234` | scheduled-tasks |
| Stop self-paced loop | `Esc` on empty prompt while waiting, or `Ctrl+C` while idle; notice `Pending wakeup cancelled`; Claude can end via `ScheduleWakeup` with `stop: true`. | `Esc`; `Ctrl+C` | scheduled-tasks |
| Stop fixed loop | Ask Claude to cancel; `Esc` and `Ctrl+C` do not stop it. | natural language; `CronDelete` | scheduled-tasks |
| Detach without stopping | In attached background session, `Ctrl+C` twice on empty prompt detaches and loop keeps running. Requires v2.1.295+. | `Ctrl+C` twice | scheduled-tasks |
| One-time reminder | Natural-language request schedules a single-fire task that deletes itself. | e.g. `remind me at 3pm to ...` | scheduled-tasks |
| Cron tools | `CronCreate` (5-field cron, prompt, recurring or once), `CronList`, `CronDelete`; 8-character task IDs; up to 50 tasks per session. | tools | scheduled-tasks |
| Task rows | Row under `CronCreate`/`CronList` calls shows schedule and e.g. `next run 10:21 AM`. Requires v2.1.299+. | automatic | scheduled-tasks |
| Scheduling behaviour | Fires between turns in local timezone; recurring tasks start late by up to half the gap to the next run, at most 30 minutes (`*/5 * * * *`, i.e. `/loop 5m`, starts 4 min 45 s after the previous run instead); one-shots at `:00`/`:30` run up to 90 seconds early; no catch-up. | automatic | scheduled-tasks |
| Task expiry and resume | Recurring tasks expire after 30 days (7 before v2.1.330); restored on `--resume`/`--continue` unless expired; lost with `Exit and stop tasks`. | automatic | scheduled-tasks |
| Loop keepalive | Optional extra iteration about 20 minutes after a self-paced loop stops scheduling. | `CLAUDE_CODE_LOOP_KEEPALIVE` | scheduled-tasks |
| Disable scheduler | Disables `CronCreate` and `/loop`; scheduled tasks stop firing. | `CLAUDE_CODE_DISABLE_CRON=1` | scheduled-tasks |
| Dynamic workflows | JavaScript script orchestrating many subagents in background. All paid plans, API and third-party providers; on Pro enable Dynamic workflows row in `/config`. | ask for a workflow; `ultracode` keyword | workflows |
| `/deep-research` | Bundled workflow: multi-angle web search, cross-checked claims, cited report. Needs WebSearch tool. | `/deep-research <question>` | workflows |
| `/workflows` view | Lists running and completed runs (opens the only run directly); progress view shows phases with agent counts and per-agent token usage. | `/workflows` | workflows |
| Workflow view keys | `↑`/`↓` select; `Enter`/`→` drill in; `Esc`/`←` back; `j`/`k` scroll; `f` filter by status; `p` pause/resume; `x` stop; `r` restart agent; `s` save. | keys in `/workflows` | workflows |
| Task panel progress line | One-line workflow summary below input box; down arrow focuses, Enter expands; shows `Large workflow` warning (over 25 agents or 1.5 million projected tokens) and limit reset time. | `↓` then `Enter` | workflows |
| `ultracode` keyword | Typed keyword is highlighted and makes Claude write a workflow for that task; dismiss with backticks, Backspace after word, or `Alt+W`; not honoured from `-p` or scheduled prompts. | type `ultracode`; `Alt+W`; `/config` Ultracode keyword trigger | workflows |
| Ultracode session mode | Claude plans a workflow for each substantive task; skips large-workflow warning and first-launch approval. | `/effort ultracode [off]`; `--effort ultracode`; `ultracode` setting | workflows |
| Workflow approval prompt | Shows planned phases with options **Yes, run it**, **Yes, and don't ask again for `<name>` in `<path>`**, **View raw script**, **No**; `Ctrl+G` opens script in editor; `Tab` adds a comment. | prompt keys | workflows |
| Approval by permission mode | Auto: first launch only; Manual/accept edits: every run; Bypass and `-p`: no prompt (permission rules apply). | `Workflow`, `Workflow(<name>)` allow rules | workflows |
| Save workflow | `s` in `/workflows` opens save dialog; Tab toggles `.claude/workflows/` or `~/.claude/workflows/`; runs later as `/<name>`; plugin workflows `/plugin:name`. | `s`, `Tab`, `Enter` | workflows |
| Edit / reload workflow | Edit `.js` file, `/workflow-authoring` skill loads reference (v2.1.248+), `/reload-skills` re-reads directories. | `/workflow-authoring`; `/reload-skills` | workflows |
| Workflow limits | 16 concurrent agents by default (1 to 256 via env, v2.1.269+), 4,096 items per call, 1,000 agents per run, no mid-run input, no `import()`. | `CLAUDE_CODE_WORKFLOW_MAX_CONCURRENT_AGENTS` | workflows |
| Resume workflow | `p` resumes paused run; stopped run relaunched by asking Claude; completed agents return saved results; `nothing to resume` error if results missing. | `p`; ask Claude | workflows |
| Usage-limit pause | Run pauses at claude.ai usage limit and continues after reset (interactive terminal, `autoContinueAtUsageLimit` on). Requires v2.1.271+. | `autoContinueAtUsageLimit` | workflows |
| Stalled agent restart | Stalled agent restarts up to five times; name gains `(retry 1)`, detail shows `attempt 2 (stalled)`. | `CLAUDE_ASYNC_AGENT_STALL_TIMEOUT_MS`; `stallMs` | workflows |
| Size guideline | `unrestricted`, `small` (<5), `medium` (<10, default), `large` (<50) agents; `Running in background` line names size. | `/config` Dynamic workflow size; `workflowSizeGuideline` | workflows |
| Turn workflows off | Removes `/workflows`, workflow commands, `ultracode` trigger and Ultracode toggle. | `/config` Dynamic workflows; `disableWorkflows`; `CLAUDE_CODE_DISABLE_WORKFLOWS=1` | workflows |
| Loop expiry and cap | Recurring loops and tasks end 30 days after creation (they fire once more, then delete themselves); a loop you do not cancel also ends then. 8-character task IDs; up to 50 per session. | automatic | scheduled-tasks |
| Persisted session tasks | With feature-flag fetching off, a task you ask to keep across sessions is stored in the project; while the file holds tasks `CronList`/`CronDelete` stay available even with the scheduler disabled. | `.claude/scheduled_tasks.json` | scheduled-tasks |
| Scheduling options compared | Cloud scheduled tasks (formerly routines; Anthropic-managed or self-hosted environment, no open session needed, fresh clone), Desktop scheduled tasks (your machine), `/loop` (your machine, needs open session, restored on `--resume`). | see rows below | scheduled-tasks |
| Cloud scheduled task | Saved prompt plus repositories plus connectors that runs in the cloud on triggers: schedule (preset or cron, UTC unless `CRON_TZ=`; hour-exact runs may start minutes late; one-off timestamps), API (token), GitHub events. Research preview. Limits: 100 scheduled runs/hour per account; Run now/API/rerun 30 per hour per task. | `/schedule`; web `claude.ai/code/routines` | routines |
| `/schedule` subcommands | Conversational create (`/schedule daily PR review at 9am`, one-offs in natural language), `/schedule list`, `/schedule update`, `/schedule run`, run-history questions. GitHub trigger from CLI needs v2.1.225. | `/schedule ...` | routines |

## Settings keys that affect the TUI - Verified 2026-12-01 against settings-reference

Generated from the `settings-reference` index table (key, description, category, scope), grouped by the doc's own categories; descriptions shortened. `Scope` is the doc's column: `Any file` means user, project, local or managed; `User or managed` means project files cannot set it. Categories omitted as not TUI-facing: Sandbox settings, Authentication and providers, Enterprise and managed settings, Git and attribution, Privacy and telemetry, Updates and versioning. Per-key detail (values, defaults) is in the `### \`key\`` sections of the page and was not re-read.

### Settings: Interface and terminal

| Setting key | What it does | Scope | Doc slug |
| :- | :- | :- | :- |
| `askUserQuestionTimeout` | Let an unanswered question auto-continue after idle time | User or managed | settings-reference |
| `autoContinueAtUsageLimit` | Wait in the open session and continue the task automatically after a claude.ai usage limit resets | User or managed | settings-reference |
| `autoScrollEnabled` | Follow new output to the bottom in fullscreen rendering | Any file | settings-reference |
| `axScreenReader` | Render screen-reader friendly output | User or managed | settings-reference |
| `bashEditDiffEnabled` | Record the files that changed while a Bash command ran in every permission mode | User or managed | settings-reference |
| `companyAnnouncements` | Show your organization's announcements at startup | Any file | settings-reference |
| `defaultShell` | Choose whether Bash or PowerShell runs the shell commands you type with the `!` prefix | Any file | settings-reference |
| `dialogExpiry` | Set how long Claude Code waits for Remote Control or an SDK host to answer a forwarded dialog before it cancels the dialog | User or managed | settings-reference |
| `editorMode` | Use vim key bindings in the input prompt | Any file | settings-reference |
| `emojiCompletionEnabled` | Turn off `:shortcode:` emoji suggestions and replacement in the prompt input | Any file | settings-reference |
| `fileSuggestion` | Supply `@` file autocomplete from your own command | Any file | settings-reference |
| `footerLinksRegexes` | Make issue or review IDs in output into clickable links below the input box | User or managed | settings-reference |
| `keybindingFlavor` | Deprecated and has no effect; the word-editing shortcuts always follow readline conventions | Any file | settings-reference |
| `maxProseWidth` | Cap how wide the prose in Claude's responses runs in a wide terminal | Any file | settings-reference |
| `prefersReducedMotion` | Reduce or turn off spinner, shimmer, and flash animations | Any file | settings-reference |
| `promptSuggestionEnabled` | Hide the grayed-out prompt suggestions in the input box | Any file | settings-reference |
| `respectGitignore` | Keep gitignored files out of the `@` file picker | Any file | settings-reference |
| `respondToBashCommands` | Stop Claude from responding after a `!` shell command runs | Any file | settings-reference |
| `showClearContextOnPlanAccept` | Show a "clear context" option on the plan accept screen | Any file | settings-reference |
| `showTurnDuration` | Hide the "Cooked for" duration after each response | Any file | settings-reference |
| `spellcheck` | Underline misspelled words in the prompt input with a spell checker you install | User or managed | settings-reference |
| `spinnerTipsEnabled` | Hide tips in the spinner while Claude works | Any file | settings-reference |
| `spinnerTipsOverride` | Add your own tips to the spinner rotation, or replace the built-in tips | Any file | settings-reference |
| `spinnerVerbs` | Add or replace the verbs shown while a turn runs | Any file | settings-reference |
| `statusLine` | Run your own command to render a status line below the prompt | Any file | settings-reference |
| `syntaxHighlightingDisabled` | Turn off syntax highlighting in diffs and code blocks | Any file | settings-reference |
| `terminalProgressBarEnabled` | Hide the terminal progress bar in terminals that support it | Any file | settings-reference |
| `terminalTitleFromRename` | Stop `/rename` and `--name` from changing the terminal tab title | Any file | settings-reference |
| `theme` | Pick the interface color theme, built-in or custom | Any file | settings-reference |
| `timeFormat` | Show the times in the interface on a 12-hour or 24-hour clock, in UTC, or with a strftime pattern | Any file | settings-reference |
| `timeZone` | Show the times in the interface in a time zone other than your system's | Any file | settings-reference |
| `tui` | Choose the fullscreen or classic terminal renderer | Any file | settings-reference |
| `verbose` | Show full tool output instead of truncated summaries; `viewMode` takes precedence when both are set | Any file | settings-reference |
| `viewMode` | Start every session in default, verbose, or focus view | Any file | settings-reference |
| `vimInsertModeRemaps` | Map a two-key INSERT-mode sequence such as `jj` to Escape | User or managed | settings-reference |
| `voice` | Turn on voice dictation and pick hold or tap mode | Any file | settings-reference |
| `voiceEnabled` | Turn on voice dictation with the older single-key form | Any file | settings-reference |
| `wheelScrollAccelerationEnabled` | Turn off mouse-wheel acceleration in fullscreen rendering | Any file | settings-reference |

### Settings: Model and responses

| Setting key | What it does | Scope | Doc slug |
| :- | :- | :- | :- |
| `advisorModel` | Pick which model answers when Claude asks the advisor tool | Any file | settings-reference |
| `alwaysThinkingEnabled` | Turn extended thinking off for every session | Any file | settings-reference |
| `availableModels` | Restrict which models people can pick | Any file | settings-reference |
| `availableModelsMatch` | Make each `availableModels` model ID entry permit only the version it names | Managed | settings-reference |
| `deniedModels` | Block specific models, even ones `availableModels` permits | Managed | settings-reference |
| `effortLevel` | Set a default effort level for models without a saved level of their own | Any file | settings-reference |
| `enforceAvailableModels` | Keep the `/model` Default choice inside your `availableModels` allowlist | Any file | settings-reference |
| `fallbackModel` | Name backup models for when the primary is overloaded | Any file | settings-reference |
| `fastMode` | Turn fast mode on for sessions where it's available | Any file | settings-reference |
| `fastModePerSessionOptIn` | Require people to turn fast mode on each session | Any file | settings-reference |
| `language` | Have Claude respond in a language other than English | Any file | settings-reference |
| `maxEffortLevel` | Cap the effort level for every model or per model, on every provider | Any file | settings-reference |
| `model` | Change the model Claude Code starts with | Any file | settings-reference |
| `modelOverrides` | Map model IDs to your provider's IDs, such as Bedrock ARNs | Any file | settings-reference |
| `modelPicker` | Choose which models the `/model` picker lists, in your own order and with your own labels | User or managed | settings-reference |
| `modelPricing` | Report spend at your organization's contracted rates instead of list price | Managed | settings-reference |
| `modelSettings` | Keep a saved effort level or auto-compact window per model, or cap one model's effort | Any file | settings-reference |
| `outputStyle` | Change Claude's role, tone, and output format with an output style | Any file | settings-reference |
| `promptCacheTtl` | Choose the prompt cache lifetime for the main conversation | Any file | settings-reference |
| `showThinkingSummaries` | See summaries of Claude's thinking instead of a collapsed stub | Any file | settings-reference |
| `subagentPromptCacheTtl` | Choose the prompt cache lifetime for subagents and other requests outside the main conversation | Any file | settings-reference |
| `switchModelsOnFlag` | Switch models automatically or pause when a safety classifier flags a request | Any file | settings-reference |
| `ultracode` | Have Claude plan a workflow for each substantive task without being asked | Any file | settings-reference |

### Settings: Remote, desktop, and notifications

| Setting key | What it does | Scope | Doc slug |
| :- | :- | :- | :- |
| `agentPushNotifEnabled` | Let Claude send a push notification to your phone when it decides to | Any file | settings-reference |
| `awaySummaryEnabled` | Turn off the session recap shown when you come back to the terminal | Any file | settings-reference |
| `disableArtifact` | Deprecated; use `enableArtifact` to turn the Artifact tool off | Any file | settings-reference |
| `disableDeepLinkRegistration` | Stop Claude Code from registering the `claude-cli://` handler | Any file | settings-reference |
| `disableDesktopLocalSessions` | Turn off Desktop Code sessions that run on the device, leaving SSH to other hosts and cloud | Managed | settings-reference |
| `disableRemoteControl` | Turn off Remote Control everywhere it can start | Any file | settings-reference |
| `disableRemotePreviewScripts` | Turn off scripts in HTML files that people open in the desktop app's SSH and WSL sessions | Managed | settings-reference |
| `enableArtifact` | Turn the Artifact tool off with a `false` in any file; no file can turn it back on | Any file | settings-reference |
| `inputNeededNotifEnabled` | Get a push notification when Claude is waiting on you | Any file | settings-reference |
| `preferredNotifChannel` | Choose a terminal bell or desktop notification for task completion | Any file | settings-reference |
| `remote.defaultEnvironmentId` | Pick the default cloud environment for `claude --cloud`; a self-hosted `ccpool_` ID is read only from user and managed settings and `--settings` | Any file | settings-reference |
| `remoteControlAtStartup` | Connect Remote Control automatically when a session starts | Any file | settings-reference |
| `sshConfigs` | Add SSH connections to the Desktop environment selector | User or managed | settings-reference |
| `sshHostAllowlist` | Limit which hosts Desktop SSH sessions can reach | Managed | settings-reference |
| `sshHostCommands` | Add SSH connections whose host comes from a command to the Desktop environment selector | User or managed | settings-reference |

### Settings: Agents, sessions, and worktrees

| Setting key | What it does | Scope | Doc slug |
| :- | :- | :- | :- |
| `agent` | Start sessions as a named subagent with its prompt, tools, and model | Any file | settings-reference |
| `crossSessionInbound` | Choose whether Claude Code delivers messages from your other sessions, shows a notice without delivering them, or refuses them | Any file | settings-reference |
| `disableAgentView` | Turn off background agents and agent view | Any file | settings-reference |
| `isolatePeerMachines` | Ask you before Claude messages one of your sessions on another machine | Any file | settings-reference |
| `processWrapper` | Run Claude Code's background processes through a corporate launcher on macOS and Linux | User or managed | settings-reference |
| `teammateMode` | Choose how agent team teammates display | Any file | settings-reference |
| `worktree` | Configure how Claude Code creates git worktrees | Any file | settings-reference |
| `worktree.baseRef` | Branch new worktrees from the remote default branch or your local HEAD | Any file | settings-reference |
| `worktree.bgIsolation` | Let background sessions edit the working copy without a worktree | Any file | settings-reference |
| `worktree.location` | Choose where Desktop SSH sessions create their worktrees on a remote machine | User | settings-reference |
| `worktree.sparsePaths` | Check out only the directories you need in each worktree | Any file | settings-reference |
| `worktree.symlinkDirectories` | Symlink large directories into each worktree instead of duplicating them | Any file | settings-reference |

### Settings: Memory and context

| Setting key | What it does | Scope | Doc slug |
| :- | :- | :- | :- |
| `autoCompactEnabled` | Turn automatic compaction off or on | Any file | settings-reference |
| `autoCompactWindow` | Set how full the context gets before Claude Code compacts | Any file | settings-reference |
| `autoMemoryDirectory` | Store auto memory in a directory you choose | Any file | settings-reference |
| `autoMemoryEnabled` | Turn auto memory off or on | Any file | settings-reference |
| `bashOutputMaxChars` | Set how much of a successful command's output Claude receives inline | Any file | settings-reference |
| `claudeMd` | Inject organization-wide CLAUDE.md instructions from managed settings | Managed | settings-reference |
| `claudeMdExcludes` | Skip specific CLAUDE.md files when memory loads | Any file | settings-reference |
| `env` | Set environment variables for every session and its subprocesses | Any file | settings-reference |
| `fileCheckpointingEnabled` | Turn off or on the file snapshots that `/rewind` restores | Any file | settings-reference |
| `idleCompaction` | Stop Claude Code from compacting a long conversation that you've stepped away from | Any file | settings-reference |
| `plansDirectory` | Choose where plan mode writes plan files | Any file | settings-reference |
| `skillListingBudgetFraction` | Reserve more or less context for the skill listing | Any file | settings-reference |
| `skillListingMaxDescChars` | Cap each skill's description length in the skill listing | Any file | settings-reference |
| `taskOutputMaxChars` | Removed in v2.1.277, together with the `TaskOutput` tool it sized | Any file | settings-reference |

### Settings: Hooks and automation

| Setting key | What it does | Scope | Doc slug |
| :- | :- | :- | :- |
| `allowedHttpHookUrls` | Limit which URLs HTTP hooks can target | Any file | settings-reference |
| `allowManagedHooksOnly` | Run only the hooks your organization deploys | Managed | settings-reference |
| `disableAllHooks` | Turn off hooks, a custom status line, and a custom `@` file suggestion command at once | Any file | settings-reference |
| `disableWorkflows` | Turn dynamic workflows off for everyone; use `enableWorkflows` for yourself | Any file | settings-reference |
| `enableWorkflows` | Turn dynamic workflows on or off against your plan's default | Any file | settings-reference |
| `hooks` | Run your own commands as hooks at points in Claude Code's lifecycle | Any file | settings-reference |
| `httpHookAllowedEnvVars` | Limit which env vars HTTP hooks can put in headers | Any file | settings-reference |
| `workflowKeywordTriggerEnabled` | Let the word `ultracode` in a prompt start a workflow; set `false` to type it without starting one | Any file | settings-reference |
| `workflowSizeGuideline` | Set the agent count Claude aims for in dynamic workflows | Any file | settings-reference |

### Settings: MCP

| Setting key | What it does | Scope | Doc slug |
| :- | :- | :- | :- |
| `allowAllClaudeAiMcps` | Load the claude.ai connectors Claude Code fetches itself alongside a deployed `managed-mcp.json` | Managed | settings-reference |
| `allowClaudeInChromeWithManagedMcp` | Let the built-in Claude in Chrome server run alongside a deployed `managed-mcp.json` | Managed | settings-reference |
| `allowedMcpServers` | Allowlist which MCP servers users can add | Any file | settings-reference |
| `allowManagedMcpServersOnly` | Make the managed MCP allowlist the only one that applies | Managed | settings-reference |
| `deniedMcpServers` | Block specific MCP servers by URL, command, or name | Any file | settings-reference |
| `disableClaudeAiConnectors` | Turn off claude.ai connectors so Claude Code doesn't fetch them | Any file | settings-reference |
| `disableDirectMcpSkills` | Turn skills from MCP servers other than connectors on or off for your organization | Managed | settings-reference |
| `disabledMcpjsonServers` | Reject specific servers from a project's `.mcp.json` | Any file | settings-reference |
| `enableAllProjectMcpServers` | Approve every server in project `.mcp.json` files without a prompt | Any file | settings-reference |
| `enabledMcpjsonServers` | Approve specific servers from a project's `.mcp.json` | Any file | settings-reference |
| `managedMcpServers` | Provide remote MCP servers to every user alongside the ones they add | Managed | settings-reference |

### Settings: Permission settings

| Setting key | What it does | Scope | Doc slug |
| :- | :- | :- | :- |
| `allowManagedPermissionRulesOnly` | Make managed settings the only settings source of permission rules | Managed | settings-reference |
| `autoMode` | Add your own allow and deny rules to the auto mode classifier | User or managed | settings-reference |
| `autoMode.classifyAllShell` | Send every shell command through the auto mode classifier, even ones a narrow allow rule matches | User or managed | settings-reference |
| `disableAutoMode` | Remove auto mode from the permission mode cycle | Any file | settings-reference |
| `permissions` | Set allow, ask, and deny rules and the default permission mode | Any file | settings-reference |
| `permissions.additionalDirectories` | Give Claude file access to directories outside the current one | Any file | settings-reference |
| `permissions.allow` | Approve listed tool uses without a prompt | Any file | settings-reference |
| `permissions.ask` | Prompt before listed tool uses | Any file | settings-reference |
| `permissions.blockReadsOutsideWorkingDirectories` | Make the file tools refuse reads outside the working directories in every permission mode | Any file | settings-reference |
| `permissions.blockWritesOutsideWorkingDirectories` | Make the `Write`, `Edit`, and `NotebookEdit` tools refuse paths outside the working directories in every permission mode, apart from some of Claude Code's own files | Any file | settings-reference |
| `permissions.defaultMode` | Set the default permission mode for new sessions | Any file | settings-reference |
| `permissions.deny` | Block listed tool uses, including reads of files that hold secrets | Any file | settings-reference |
| `permissions.denyInsteadOfPrompting` | Deny tool calls that would wait on a permission prompt, so a session nobody is watching keeps working | User or managed | settings-reference |
| `permissions.disableBypassPermissionsMode` | Prevent anyone from entering bypassPermissions mode | Any file | settings-reference |
| `skipAutoPermissionPrompt` | Skip the one-time notice Claude Code shows when you first enter auto mode yourself rather than through the built-in default | User or managed | settings-reference |
| `skipDangerousModePermissionPrompt` | Skip the confirmation dialog before bypassPermissions mode | User, local, or managed | settings-reference |
| `useAutoModeDuringPlan` | Let the auto mode classifier review shell commands in plan mode; set `false` to get prompts instead | User, local, or managed | settings-reference |

### Settings: Tools

| Setting key | What it does | Scope | Doc slug |
| :- | :- | :- | :- |
| `browserExternalPageTools` | Keep Claude's tools off external pages in the desktop Browser pane | Managed | settings-reference |
| `disableBrowserExternalNavigation` | Limit the desktop Browser pane to localhost for people and Claude | Managed | settings-reference |
| `disableMobileSimulatorTools` | Block Claude's tools in the desktop iOS Simulator pane | Managed | settings-reference |

### Settings: Plugins and skills

| Setting key | What it does | Scope | Doc slug |
| :- | :- | :- | :- |
| `allowedChannelPlugins` | Replace the default allowlist of channel plugins that can push messages | Managed | settings-reference |
| `appendPlugins` | Run your organization's mods after every mod a user installs | User or managed | settings-reference |
| `blockedMarketplaces` | Block plugin marketplace sources for your organization | Managed | settings-reference |
| `channelsEnabled` | Allow channels for your organization | Managed | settings-reference |
| `disableBundledSkills` | Turn off the skills and workflows included with Claude Code | Any file | settings-reference |
| `disableCommandPluginSources` | Block plugins that install by running a marketplace-declared command | Managed | settings-reference |
| `disableSkillShellExecution` | Stop skills and custom commands from running inline shell | Any file | settings-reference |
| `enabledPlugins` | Turn individual plugins on or off per scope | Any file | settings-reference |
| `extraKnownMarketplaces` | Register marketplaces for a repository or an organization | Any file | settings-reference |
| `pluginConfigs` | Store the answers you gave a plugin's configuration dialog | User or managed | settings-reference |
| `pluginSuggestionMarketplaces` | Choose which marketplaces can surface plugin install suggestions in `/plugin` | Managed | settings-reference |
| `pluginTrustMessage` | Add your own text to the plugin trust warning | Managed | settings-reference |
| `prependPlugins` | Run your organization's mods before every mod a user installs | User or managed | settings-reference |
| `skillOverrides` | Hide or collapse a skill without editing its SKILL.md | Any file | settings-reference |
| `strictKnownMarketplaces` | Allowlist the marketplace sources users can add and install from | Managed | settings-reference |
| `strictPluginOnlyCustomization` | Block skills, agents, hooks, and MCP servers from user and project sources | Managed | settings-reference |
| `strictPluginOnlyCustomization.agents` | Block agents from user and project sources | Managed | settings-reference |
| `strictPluginOnlyCustomization.hooks` | Block hooks from user and project sources | Managed | settings-reference |
| `strictPluginOnlyCustomization.mcp` | Block MCP servers from user and project sources | Managed | settings-reference |
| `strictPluginOnlyCustomization.skills` | Block skills from user and project sources | Managed | settings-reference |
| `syncClaudeAiPlugins` | Stop loading the plugins enabled on your claude.ai account and stop downloading new ones | User, local, or managed | settings-reference |
| `syncClaudeAiSkills` | Stop loading the skills enabled on your claude.ai account and stop downloading new ones | User, local, or managed | settings-reference |

### Settings: Global config settings

| Setting key | What it does | Scope | Doc slug |
| :- | :- | :- | :- |
| `autoConnectIde` | Connect to a running VS Code or JetBrains IDE automatically from an external terminal | Global config | settings-reference |
| `autoInstallIdeExtension` | Let `/ide` install the IDE extension from an external terminal | Global config | settings-reference |
| `claudeInChromeDefaultEnabled` | Turn on Chrome integration when a session starts, in the interactive CLI and the VS Code extension | Global config | settings-reference |
| `copyFullResponse` | Make `/copy` copy the full response without showing the picker | Global config | settings-reference |
| `copyOnSelect` | Turn off automatic copying of text you select with the mouse in fullscreen rendering and agent view | Global config | settings-reference |
| `defaultToAgentsView` | Open agent view instead of a new conversation when you run `claude` with no arguments | Global config | settings-reference |
| `diffTool` | Choose whether Claude's proposed file changes open in the VS Code or JetBrains diff viewer or stay in the terminal | Global config | settings-reference |
| `externalEditorContext` | Show Claude's last response as comments when you press Ctrl+G to edit | Global config | settings-reference |
| `leftArrowOpensAgents` | Turn off the `←` shortcut that backgrounds the session and opens agent view | Global config | settings-reference |
| `permissionExplainerEnabled` | Removed in v2.1.257, together with the `Ctrl+E` command explanation on shell permission prompts | Global config | settings-reference |
| `prStatusFooterEnabled` | Turn off the prompt footer's PR review status badge and the pull request check behind it | Global config | settings-reference |
| `teammateDefaultModel` | Removed in v2.1.234; see Specify teammates and models for how Claude Code picks a teammate's model | Global config | settings-reference |

## Environment variables that affect the TUI - Verified 2026-12-01 against env-vars

Curated subset (about 170 of roughly 400 variables in `env-vars`) chosen by name for UI, rendering, model/effort, background work, session, tool, MCP, IDE, plugin and remote behaviour; descriptions copied from the doc table and shortened. Provider/auth/OTel/proxy variables are omitted. Variables can also be set in the settings `env` key.

| Environment variable | What it does | Doc slug |
| :- | :- | :- |
| `CLAUDE_CODE_NO_FLICKER` | Set to `1` to enable fullscreen rendering, a research preview that reduces flicker and keeps memory flat in long conversations. Overrides the `tui` setting; you can also switch with `/tui fullscreen` | env-vars |
| `CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN` | Set to `1` to disable fullscreen rendering and use the classic main-screen renderer. The conversation stays in your terminal's native scrollback so `Cmd+f` and tmux copy mode work as usual. Takes ... | env-vars |
| `CLAUDE_CODE_ALT_SCREEN_FULL_REPAINT` | Set to `1` to repaint the entire screen on every frame in fullscreen rendering instead of sending incremental updates. Use this if fullscreen mode shows stale or misplaced text fragments. Claude Code ... | env-vars |
| `CLAUDE_CODE_DISABLE_MOUSE` | Set to `1` to disable mouse tracking in fullscreen rendering. Keyboard scrolling with `PgUp` and `PgDn` still works. Use this to keep your terminal's native copy-on-select behavior | env-vars |
| `CLAUDE_CODE_DISABLE_MOUSE_CLICKS` | Set to `1` to disable click, drag, and hover handling in fullscreen rendering while keeping mouse-wheel scrolling. Use this when you want wheel scroll to work inside Claude Code but don't want clicks ... | env-vars |
| `CLAUDE_CODE_DISABLE_VIRTUAL_SCROLL` | Set to `1` to disable virtual scrolling in fullscreen rendering and render every message in the transcript. Use this if scrolling in fullscreen mode shows blank regions where messages should appear | env-vars |
| `CLAUDE_CODE_SCROLL_SPEED` | Set the mouse wheel scroll multiplier in fullscreen rendering. Accepts any positive value up to 20, including fractional values below 1 such as `0.5` to slow accelerated trackpad and wheel scrolling ... | env-vars |
| `CLAUDE_CODE_FORCE_SYNC_OUTPUT` | Set to `1` to force-enable DEC private mode 2026 synchronized output when your terminal supports it but is not auto-detected. Useful for emulators such as Emacs `eat` that implement BSU/ESU but do ... | env-vars |
| `CLAUDE_CODE_FORCE_STRIKETHROUGH` | Set to `1` to force strikethrough rendering for `~~text~~` in Claude's responses when your terminal supports it but is not auto-detected, such as over SSH without `TERM_PROGRAM` forwarded. Without ... | env-vars |
| `CLAUDE_CODE_FORCE_TERMINAL_IMAGES` | Set to `1` to draw mod `Image` elements as pictures when your terminal draws kitty graphics protocol images with Unicode placeholders and you still see an `Image`'s dimmed `alt` text. See which ... | env-vars |
| `CLAUDE_CODE_NATIVE_CURSOR` | Set to `1` to show the terminal's own cursor at the input caret instead of a drawn block. The cursor respects the terminal's blink, shape, and focus settings. Setting `0` reads the same as leaving ... | env-vars |
| `CLAUDE_CODE_NONBLOCKING_STDOUT` | Set to `1` to write terminal output through a second non-blocking file descriptor, so a terminal that stops reading, such as a paused tmux control-mode pane or a stalled SSH connection, can't freeze ... | env-vars |
| `CLAUDE_CODE_TMUX_TRUECOLOR` | Set to any non-empty value, such as `1`, to allow 24-bit truecolor output inside tmux. **Setting it to `0` or `false` still allows truecolor**, unlike most on/off variables; unset the variable to ... | env-vars |
| `FORCE_HYPERLINK` | Set to `1` to enable clickable OSC 8 hyperlinks when your terminal supports them but isn't auto-detected. When unset, Claude Code enables most hyperlinks only when it detects terminal support. The ... | env-vars |
| `CLAUDE_CODE_SYNTAX_HIGHLIGHT` | Set to `false` to disable syntax highlighting in diff output. Useful when colors interfere with your terminal setup. To also disable highlighting in code blocks and file previews, use the ... | env-vars |
| `CLAUDE_CODE_HIDE_CWD` | Set to `1` to hide the working directory in the startup logo. Useful for screenshares or recordings where the path exposes your OS username | env-vars |
| `CLAUDE_CODE_DISABLE_TERMINAL_TITLE` | Set to `1` to disable automatic terminal title updates based on conversation context. This also skips the background small/fast-model request that generates a session title, and turns off status ... | env-vars |
| `CLAUDE_CODE_BS_AS_CTRL_BACKSPACE` | Set to `0` to make Claude Code read the `0x08` byte, also written `^H`, as plain Backspace, or `1` to read it as Ctrl+Backspace. Either value replaces the platform default. By default, Claude Code ... | env-vars |
| `CLAUDE_AX_SCREEN_READER` | Set to `1` to render screen-reader friendly output: flat text without decorative borders or animations. Set to `0` to force screen-reader mode off even when `axScreenReader` is `true`. The ... | env-vars |
| `CLAUDE_AX_STARTUP_QUIET_MS` | In screen reader mode, how many milliseconds Claude Code holds the first interface render after the startup confirmation line. Your screen reader can then speak the line in full before new output ... | env-vars |
| `CLAUDE_AX_PREPARK_MS` | In screen reader mode, how many milliseconds Claude Code waits before it writes a new or changed line. Default `0`, so Claude Code doesn't wait. Before v2.1.287, the default was `50`. Claude Code ... | env-vars |
| `CLAUDE_CODE_ACCESSIBILITY` | Set to `1` to keep the native terminal cursor visible and disable the inverted-text cursor indicator. Allows screen magnifiers like macOS Zoom to track cursor position | env-vars |
| `CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION` | Set to `false` to turn off prompt suggestions, the grayed-out predictions that appear in your prompt input. Takes precedence over the `promptSuggestionEnabled` setting, which is what the **Prompt ... | env-vars |
| `CLAUDE_CODE_ENABLE_AWAY_SUMMARY` | Override session recap availability. Set to `0` to force recaps off regardless of the `/config` toggle. Set to `1` to force recaps on when `awaySummaryEnabled` is `false`. Takes precedence over the ... | env-vars |
| `CLAUDE_CODE_DISABLE_ATTACHMENTS` | Set to `1` to disable attachment processing. File mentions with `@` syntax are sent as plain text instead of being expanded into file content. Ignored in project and local settings | env-vars |
| `CLAUDE_CODE_DISABLE_FILE_MENTIONS` | Set to `1` to stop Claude Code from expanding `@` mentions of files and directories. Claude instead gets the mentioned paths with a note to read them using its file tools. Ignored in project and ... | env-vars |
| `CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY` | Set to `1` to disable the "How is Claude doing?" session quality surveys. Surveys are also disabled when `DISABLE_TELEMETRY`, `DO_NOT_TRACK`, or `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` is set, ... | env-vars |
| `CLAUDE_CODE_SEND_FEEDBACK` | Set to `0` to turn off Claude-drafted feedback for a session. Set to `1` to turn it on where your account already has access; the variable can't grant access itself, and the other switches that turn ... | env-vars |
| `DISABLE_FEEDBACK_COMMAND` | Set to `1` to disable the `/feedback` command and Claude-drafted feedback. Also disables `/bug` and `/share`, which report through the same path; before v2.1.212 they were aliases of `/feedback`, so ... | env-vars |
| `DISABLE_LOGIN_COMMAND` | Set to `1` to hide the `/login` command. Useful when authentication is handled externally via API keys or `apiKeyHelper` | env-vars |
| `DISABLE_LOGOUT_COMMAND` | Set to `1` to hide the `/logout` command | env-vars |
| `DISABLE_UPGRADE_COMMAND` | Set to `1` to hide the `/upgrade` command | env-vars |
| `DISABLE_DOCTOR_COMMAND` | Set to `1` to hide the `/doctor` setup checkup skill and its `/checkup` alias. Useful for managed deployments where users shouldn't run setup diagnostics from a session. The `claude doctor` terminal ... | env-vars |
| `DISABLE_EXTRA_USAGE_COMMAND` | Set to `1` to hide the `/usage-credits` command that lets users purchase additional usage beyond rate limits | env-vars |
| `DISABLE_INSTALL_GITHUB_APP_COMMAND` | Set to `1` to hide the `/install-github-app` command. Already hidden when using third-party providers (Amazon Bedrock, Google Cloud's Agent Platform, or Microsoft Foundry) | env-vars |
| `DISABLE_COST_WARNINGS` | Set to `1` to disable cost warning messages | env-vars |
| `IS_DEMO` | Set to any non-empty value, such as `1`, to enable demo mode: hides your email and organization name from the header and `/status` output, and skips onboarding. **Setting it to `0` or `false` still ... | env-vars |
| `CLAUDE_CODE_WARN_DISK_FREE_GIB` | Set to a whole number of GiB, such as `10`, to have Claude Code warn Claude when free space on the working directory's filesystem falls below that amount. The warning is a system reminder saying how ... | env-vars |
| `CLAUDE_CODE_WARN_MEMORY_FREE_GIB` | On Linux and WSL, set to a whole number of GiB such as `4` to have Claude Code warn Claude when available memory falls below that amount. The warning is a system reminder saying how much is ... | env-vars |
| `ANTHROPIC_MODEL` | Name of the model setting to use (see Model Configuration) | env-vars |
| `ANTHROPIC_DEFAULT_MODEL` | Model that new sessions start on by default. Requires Claude Code v2.1.236 or later. See Set a default model for new sessions | env-vars |
| `ANTHROPIC_DEFAULT_OPUS_MODEL` | Model ID that the `opus` alias resolves to, and that `opusplan` uses while Plan Mode is active. See Model configuration | env-vars |
| `ANTHROPIC_DEFAULT_SONNET_MODEL` | Model ID that the `sonnet` alias resolves to, and that `opusplan` uses when Plan Mode is not active. See Model configuration | env-vars |
| `ANTHROPIC_DEFAULT_HAIKU_MODEL` | Model ID that the `haiku` alias resolves to, also used for background functionality. See Model configuration | env-vars |
| `ANTHROPIC_DEFAULT_FABLE_MODEL` | Model ID that the `fable` alias resolves to, and the ID Claude Code recognizes as a Fable model for automatic model fallback on third-party providers. See Model configuration | env-vars |
| `ANTHROPIC_CUSTOM_MODEL_OPTION` | Model ID to add as a custom entry in the `/model` picker. Use this to make a non-standard or gateway-specific model selectable without replacing built-in aliases. See Model configuration | env-vars |
| `ANTHROPIC_CUSTOM_MODEL_OPTION_NAME` | Display name for the custom model entry in the `/model` picker. When not set, the entry shows the model's name if Claude Code recognizes the ID, and the model ID otherwise | env-vars |
| `ANTHROPIC_CUSTOM_MODEL_OPTION_DESCRIPTION` | Display description for the custom model entry in the `/model` picker. Defaults to `Custom model (<model-id>)` when not set | env-vars |
| `ANTHROPIC_SMALL_FAST_MODEL` | \[DEPRECATED] Name of Haiku-class model for background tasks | env-vars |
| `CLAUDE_CODE_EFFORT_LEVEL` | Set the effort level for supported models. Values: `low`, `medium`, `high`, `xhigh`, or `max`. Available levels depend on the model. Takes precedence over `--effort`, `/effort`, and the ... | env-vars |
| `CLAUDE_CODE_ALWAYS_ENABLE_EFFORT` | Set to `1` to send the effort parameter with every request, even when Claude Code does not recognize the model ID as effort-capable. Use this when routing through an LLM gateway or third-party ... | env-vars |
| `MAX_THINKING_TOKENS` | Fixed token budget for extended thinking. Claude Code caps it at one token below the request's max output tokens and never below 1,024. See `CLAUDE_CODE_MAX_OUTPUT_TOKENS` for how that limit is set. ... | env-vars |
| `CLAUDE_CODE_DISABLE_THINKING` | Set to `1` to omit the `thinking` parameter from the API requests for the main conversation's turns, subagent turns, and the compaction summary. This is a compatibility option for proxies and ... | env-vars |
| `CLAUDE_CODE_DISABLE_ADAPTIVE_THINKING` | Set to `1` to disable adaptive reasoning on Opus 4.6 and Sonnet 4.6 and fall back to the fixed thinking budget controlled by `MAX_THINKING_TOKENS`. Has no effect on Fable models, Sonnet 5 and later, ... | env-vars |
| `CLAUDE_CODE_DISABLE_ULTRATHINK` | Set to `1` to turn the `ultrathink` keyword off. Requires Claude Code v2.1.316 or later | env-vars |
| `CLAUDE_CODE_DISABLE_1M_CONTEXT` | Set to `1` to turn off 1M context window support. Claude Code removes `[1m]` model variants from the model picker and holds models that run with the 1M window by default to a 200K window. See Turn ... | env-vars |
| `CLAUDE_CODE_AUTO_COMPACT_WINDOW` | Set the auto-compact window, which is how full the context gets before compaction, to a token count of `100000` or more. Suffixed values such as `200k` require v2.1.304 or later. For precedence over ... | env-vars |
| `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE` | Set the percentage (1-100) of the auto-compact window at which auto-compaction triggers. Use lower values like `50` to compact earlier; the variable can't raise the threshold, so values above the ... | env-vars |
| `DISABLE_AUTO_COMPACT` | Set to `1` to disable automatic compaction when approaching the context limit, along with idle compaction. The manual `/compact` command remains available. Use when you want explicit control over ... | env-vars |
| `DISABLE_COMPACT` | Set to `1` to disable all compaction, including `/compact` and the rewind menu's summarize options | env-vars |
| `CLAUDE_CODE_MAX_CONTEXT_TOKENS` | Override the context window size Claude Code assumes for the active model. As of v2.1.193, how it applies depends on how Claude Code resolves the model ID; see Correct the window for a gateway or ... | env-vars |
| `CLAUDE_CODE_DISABLE_FAST_MODE` | Set to `1` to disable fast mode | env-vars |
| `CLAUDE_CODE_SUBAGENT_MODEL` | The default model for subagents, agent team teammates, and workflow agents that aren't assigned a model another way. Accepts an alias such as `haiku` or a full model name. Two sources take precedence ... | env-vars |
| `CLAUDE_CODE_SUBAGENT_EFFORT` | The default effort level for subagents and workflow agents: `low`, `medium`, `high`, `xhigh`, or `max`. It doesn't apply to forks, forked skills, or teammates. Requires Claude Code v2.1.315 or later | env-vars |
| `CLAUDE_CODE_MAX_OUTPUT_TOKENS` | Set the maximum number of output tokens for most requests. Defaults and caps vary by model; see max output tokens. Claude Code lowers a value above a model's cap to the cap. For a model ID Claude ... | env-vars |
| `CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY` | Set to `1` to populate the `/model` picker from your gateway's `/v1/models` endpoint when `ANTHROPIC_BASE_URL` points at an Anthropic-compatible gateway such as LiteLLM, Kong, or an internal proxy. ... | env-vars |
| `CLAUDE_CODE_DISABLE_BACKGROUND_TASKS` | Set to `1` to remove the `run_in_background` parameter from the Bash, PowerShell, and subagent tools and to turn off the Ctrl+B shortcut and background runs of forked skills. Claude Code then also ... | env-vars |
| `CLAUDE_AUTO_BACKGROUND_TASKS` | Set to `1` to force-enable automatic backgrounding of long-running agent tasks. When enabled, a subagent moves to the background after running for approximately two minutes. If Claude queued a tool ... | env-vars |
| `CLAUDE_CODE_DISABLE_CRON` | Set to `1` to disable session-scoped scheduled tasks. The `/loop` skill and `CronCreate` become unavailable and any already-scheduled tasks stop firing, including tasks that are already running ... | env-vars |
| `CLAUDE_CODE_LOOP_KEEPALIVE` | Set to `1` to run one extra iteration of an interactive self-paced `/loop` when its second or later iteration ends with nothing scheduled | env-vars |
| `CLAUDE_CODE_GOAL_CHECKIN_MINUTES` | How many minutes background work can keep an active goal waiting before Claude Code asks Claude to check on it. Default `30`. Set `0` to turn check-ins off. Give whole minutes in plain digits, at ... | env-vars |
| `CLAUDE_CODE_DISABLE_WORKFLOWS` | Set to `1` to disable workflows. Equivalent to the `disableWorkflows` setting | env-vars |
| `CLAUDE_CODE_WORKFLOW_MAX_CONCURRENT_AGENTS` | How many agents a single workflow run executes at once, from `1` to `256`. By default, a run executes up to 16 agents at once, fewer when Claude Code has fewer CPUs available; queued `agent()` calls ... | env-vars |
| `CLAUDE_CODE_DISABLE_AGENT_VIEW` | Set to `1` to turn off background agents and agent view: `claude agents`, `--bg`, `/background`, and the on-demand supervisor. Equivalent to the `disableAgentView` setting | env-vars |
| `CLAUDE_CODE_FORK_SUBAGENT` | Controls fork mode, which is on by default and lets Claude start forks on its own. Set to `0` to turn fork mode off, for example to let Claude wait for a subagent. For versions, see Turn fork mode off | env-vars |
| `CLAUDE_CODE_MAX_CONCURRENT_SUBAGENTS` | How many subagents can be running in one session before the Agent tool refuses to spawn another (default: 20). Accepts a positive whole number in plain digits; anything else is ignored, so the ... | env-vars |
| `CLAUDE_CODE_MAX_SUBAGENT_SPAWN_DEPTH` | Number of subagent layers allowed below the main conversation (default: 3). At the default, subagents can spawn their own subagents, and a subagent at the third layer can't spawn further; set `1` to ... | env-vars |
| `CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS` | Set to `1` to enable agent teams. Agent teams are experimental and disabled by default | env-vars |
| `CLAUDE_CODE_TASK_LIST_ID` | Share a task list across sessions. Set the same ID in multiple Claude Code instances to coordinate on a shared task list, in sessions that have the Task tools. See Task list | env-vars |
| `CLAUDE_CODE_ENABLE_TASKS` | Selects which task-tracking tools Claude Code provides in sessions that have them. By default, Claude Code provides the Task tools `TaskCreate`, `TaskUpdate`, `TaskGet`, and `TaskList`. Set to `0` to ... | env-vars |
| `CLAUDE_CODE_ENABLE_TODO_TOOLS` | Set to `1` to get the task-tracking tools on every model. Without it, Claude Code provides them by default only on the models listed under Task tool availability. `CLAUDE_CODE_ENABLE_TASKS` still ... | env-vars |
| `CLAUDE_CODE_USER_DIALOG_TIMEOUT_MS` | Deadline in milliseconds for the dialogs that `dialogExpiry` covers. Overrides that setting. For held cross-session messages, see Control inbound messages and non-interactive sessions. `0` or a ... | env-vars |
| `CLAUDE_CODE_PRINT_BG_WAIT_CEILING_MS` | Ceiling in milliseconds on idle waiting for background work, such as subagents and workflows, after the final turn in non-interactive mode with the `-p` flag. Idle waiting starts over each time ... | env-vars |
| `CLAUDE_CODE_SKIP_PROMPT_HISTORY` | Set to `1` to skip writing prompt history and session transcripts to disk. Sessions started with this variable set do not appear in `--resume`, `--continue`, or up-arrow history. Useful for ephemeral ... | env-vars |
| `CLAUDE_CODE_RESUME_INTERRUPTED_TURN` | Set to `1` to automatically resume if the previous session ended mid-turn. Used in SDK mode so the model continues without requiring the SDK to re-send the prompt. To turn this off, unset the ... | env-vars |
| `CLAUDE_CODE_RESUME_INTERRUPTED_TURN_MAX_AGE_MS` | Maximum age in milliseconds of the last transcript message for a session that ended mid-turn to continue automatically on resume. When the last message is older than this bound, Claude Code skips the ... | env-vars |
| `CLAUDE_CODE_RESUME_HINT_COMMAND` | In a wrapper script that starts Claude Code, set this to the name you type to run the wrapper, such as `mytool`. A local session then prints `mytool --resume <session-id>` at exit in place of `claude ... | env-vars |
| `CLAUDE_CODE_RESUME_SHOWS_CUT_OFF_CALLS` | Set to `1` to keep interrupted tool calls, marked as cut off, in a turn that `CLAUDE_CODE_RESUME_INTERRUPTED_TURN` continues. When unset, those calls are dropped before the turn continues. Some calls ... | env-vars |
| `CLAUDE_CODE_DISABLE_FILE_CHECKPOINTING` | Set to `1` to disable file checkpointing. The `/rewind` command will not be able to restore code changes. Overrides the `fileCheckpointingEnabled` setting | env-vars |
| `CLAUDE_CODE_ENABLE_SHARE_BUNDLE` | Set to `1` to make `/share` save its report and the whole session transcript to a local archive under `~/.claude/feedback-bundles/` instead of sending the report to Anthropic. If your organization's ... | env-vars |
| `CLAUDE_CONFIG_DIR` | Removes it | env-vars |
| `CLAUDE_CODE_DISABLE_AUTO_MEMORY` | Set to `1` to disable auto memory. Set to `0` to force auto memory on even when `--bare` mode or `autoMemoryEnabled: false` would otherwise disable it. When disabled, Claude does not create or load ... | env-vars |
| `CLAUDE_CODE_DISABLE_CLAUDE_MDS` | Set to `1` to prevent loading any CLAUDE.md memory files into context, including user, project, and auto memory files | env-vars |
| `CLAUDE_CODE_NEW_INIT` | Set to `1` to make `/init` run an interactive setup flow. The flow asks which files to generate, including CLAUDE.md, skills, and hooks, before exploring the codebase and writing them. Without this ... | env-vars |
| `CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD` | Set to `1` to load memory files from directories specified with `--add-dir`. Loads `CLAUDE.md`, `.claude/CLAUDE.md`, `.claude/rules/*.md`, and `CLAUDE.local.md`. By default, additional directories do ... | env-vars |
| `CLAUDE_CODE_SIMPLE` | Set to `1` to run with a minimal system prompt and the Bash, file read, and file edit tools. MCP tools from `--mcp-config` are still available. OAuth tokens and keychain credentials aren't read, so ... | env-vars |
| `CLAUDE_CODE_SAFE_MODE` | Set to `1` to start in safe mode: CLAUDE.md, skills, plugins, hooks, MCP servers, custom commands and agents, output styles, workflows, custom themes, custom keybindings, status line and ... | env-vars |
| `CLAUDE_CODE_SIMPLE_SYSTEM_PROMPT` | Choose between Claude Code's full system prompt and a shorter one with abbreviated tool descriptions. When unset, Haiku 4.5, Sonnet 5, Opus 4.7, and earlier models in those families use the full ... | env-vars |
| `CLAUDE_CODE_DISABLE_GIT_INSTRUCTIONS` | Set to `1` to remove built-in commit and PR workflow instructions and the git status snapshot from Claude's context. Useful when using your own git workflow skills. Takes precedence over the ... | env-vars |
| `CLAUDE_CODE_DISABLE_BUNDLED_SKILLS` | Set to `1` to disable the skills and workflows included with Claude Code: bundled skills and workflows are removed entirely, while built-in commands like `/init` stay typable but are hidden from the ... | env-vars |
| `BASH_DEFAULT_TIMEOUT_MS` | Default timeout for a foreground Bash or PowerShell tool command, in milliseconds (default: 120000, or 2 minutes). A value above the default time limit for background commands replaces that default ... | env-vars |
| `BASH_MAX_TIMEOUT_MS` | Maximum timeout the model can set for a foreground Bash or PowerShell tool command, in milliseconds (default: 600000, or 10 minutes). The effective ceiling is the larger of this and ... | env-vars |
| `BASH_MAX_OUTPUT_LENGTH` | Maximum number of characters of bash output that Claude Code reads back into a command's result (default: 30000; maximum: 150000). If you set the `bashOutputMaxChars` setting, Claude Code ignores ... | env-vars |
| `CLAUDE_BASH_MAINTAIN_PROJECT_WORKING_DIR` | Return to the original working directory after each Bash or PowerShell command in the main session | env-vars |
| `CLAUDE_CODE_BASH_EDIT_DIFF` | Set to `0` to turn off the diff of the files that changed while a Bash command ran, or `1` to record it in every permission mode. Takes precedence over the `bashEditDiffEnabled` setting. Requires ... | env-vars |
| `CLAUDE_ENV_FILE` | Path to a shell script whose contents Claude Code runs before each Bash command in the same shell process, so exports in the file are visible to the command. Use to persist virtualenv or conda ... | env-vars |
| `CLAUDE_CODE_USE_POWERSHELL_TOOL` | Controls the PowerShell tool. On Windows without Git Bash, the tool is enabled automatically; set to `0` to disable it. On Windows with Git Bash installed, the tool is on by default for claude.ai and ... | env-vars |
| `CLAUDE_CODE_SHELL` | Set the shell Claude Code uses to run Bash tool commands. Accepts a path to a `bash` or `zsh` binary, for example `/opt/homebrew/bin/bash`. Other shells such as `fish` are not supported. If the value ... | env-vars |
| `CLAUDE_CODE_SHELL_PREFIX` | Command prefix that wraps shell commands Claude Code spawns: Bash tool calls, hook commands, status line commands, and stdio MCP server startup commands. PowerShell hooks and exec-form hooks run ... | env-vars |
| `CLAUDE_CODE_GLOB_HIDDEN` | Set to `false` to exclude dotfiles from results when Claude invokes the Glob tool. Included by default. Does not affect `@` file autocomplete, `ls`, Grep, or Read | env-vars |
| `CLAUDE_CODE_GLOB_NO_IGNORE` | Set to `false` to make the Glob tool respect `.gitignore` patterns. By default, Glob returns all matching files including gitignored ones. Does not affect `@` file autocomplete, which has its own ... | env-vars |
| `CLAUDE_CODE_DISABLE_WEB_FETCH` | Set to `1` to turn off the WebFetch tool. The WebSearch tool stays available. Requires Claude Code v2.1.285 or later | env-vars |
| `CLAUDE_CODE_MAX_WEB_SEARCHES_PER_SESSION` | Cap on WebSearch calls (default: 200). When Claude reaches the cap, further WebSearch calls return a notice telling it to continue with the information it already gathered and say so in its answer. ... | env-vars |
| `CLAUDE_CODE_FILE_READ_MAX_OUTPUT_TOKENS` | Override the default token limit for file reads, which is 25,000 tokens. Useful when you need to read larger files in full. A read that Claude makes with the `allow_large` parameter can go past this ... | env-vars |
| `CLAUDE_CODE_TOOL_MEMORY_LIMIT` | On Linux and WSL, set to a size such as `4G` to cap the memory that Bash and PowerShell tool commands can use, and Monitor tool commands on v2.1.246 or later. Write the size in plain digits, alone ... | env-vars |
| `CLAUDE_CODE_PERFORCE_MODE` | Set to `1` to enable Perforce-aware write protection. When set, Edit, Write, and NotebookEdit fail with a `p4 edit <file>` hint if the target file lacks the owner-write bit, which Perforce clears on ... | env-vars |
| `CLAUDE_CODE_EXPERIMENTAL_CODE_MODE` | Set to `1` to start sessions in Code Mode, an experimental feature. Set to `0` to keep it off, or in managed settings to block it for an organization. The variable doesn't count in every settings ... | env-vars |
| `USE_BUILTIN_RIPGREP` | Set to `0` to use system-installed `rg` instead of `rg` included with Claude Code | env-vars |
| `ENABLE_TOOL_SEARCH` | Controls MCP tool search. Unset or `true` defers MCP tools, except in the cases that keep tool search off. `auto` turns tool search on once definitions reach 10% of the context window. `auto:N` sets ... | env-vars |
| `CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS` | Set to `1` to strip pre-release `anthropic-beta` request headers, the body fields that pair with them, and beta tool-schema fields such as `defer_loading` and `eager_input_streaming` from API ... | env-vars |
| `MCP_TIMEOUT` | Timeout in milliseconds for MCP server startup (default: 30000, or 30 seconds) | env-vars |
| `MCP_TOOL_TIMEOUT` | Timeout in milliseconds for MCP tool execution (default: 100000000, about 28 hours). For an HTTP, SSE, or claude.ai connector server, each request also times out after 60 seconds by default; set this ... | env-vars |
| `MAX_MCP_OUTPUT_TOKENS` | Maximum number of tokens allowed in MCP tool responses (default: 25000). Claude Code displays a warning when output exceeds 10,000 tokens. Tools that declare `anthropic/maxResultSizeChars` use that ... | env-vars |
| `MCP_SDK_GENERATION` | Pin which MCP client runtime this process connects to MCP servers with: `v1`, built on MCP TypeScript SDK 1.x, or `v2`, built on MCP TypeScript SDK 2.0. Without the variable, Claude Code uses v2, ... | env-vars |
| `MCP_PROTOCOL_NEGOTIATION` | On the v2 MCP client runtime only, controls whether Claude Code probes servers for MCP protocol revision 2026-07-28. Set `legacy` to keep every server on the earlier handshake, or `auto` to probe the ... | env-vars |
| `MCP_OAUTH_CALLBACK_PORT` | Fixed port for the OAuth redirect callback, as an alternative to `--callback-port` when adding an MCP server with pre-configured credentials | env-vars |
| `MCP_CONNECTION_NONBLOCKING` | Controls whether startup waits for MCP servers to connect before the first query. MCP startup is non-blocking by default: servers connect in the background and their tools become available as they ... | env-vars |
| `MCP_CONNECT_TIMEOUT_MS` | How long blocking MCP startup waits, in milliseconds, for the connection batch before snapshotting the tool list (default: 5000). Applies when `MCP_CONNECTION_NONBLOCKING=0` or for servers marked ... | env-vars |
| `MCP_CLIENT_SECRET` | OAuth client secret for MCP servers that require pre-configured credentials. Avoids the interactive prompt when adding a server with `--client-secret` | env-vars |
| `ENABLE_CLAUDEAI_MCP_SERVERS` | Set to `false` to stop Claude Code from fetching claude.ai MCP servers. Enabled by default for logged-in users. To disable per-project or per-org, set `disableClaudeAiConnectors` in settings instead | env-vars |
| `CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS` | Elapsed time in milliseconds before a still-running MCP tool call moves to a background task (default: 120000, or 2 minutes). Set to `0` to turn automatic backgrounding off. In an interactive ... | env-vars |
| `CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT` | Idle timeout in milliseconds for MCP tool calls. When a stdio, HTTP, SSE, WebSocket, or claude.ai connector MCP server sends no response and no progress notification for this long, the tool call ... | env-vars |
| `CLAUDE_CODE_MCP_STARTUP_WAIT_MS` | How long in milliseconds the first turn of a non-interactive session waits for MCP servers that are still connecting, in place of the default first-turn wait. In a self-hosted environment, it changes ... | env-vars |
| `CLAUDE_CODE_MCP_ALLOWLIST_ENV` | Set to `1` to spawn stdio MCP servers with only a safe baseline environment plus the server's configured `env`, instead of inheriting your shell environment | env-vars |
| `CLAUDE_CODE_DISABLE_MCP_TASK_BACKGROUND` | Set to `1` so that Claude waits for the result of an MCP task in an interactive terminal session. While automatic backgrounding is on, it still moves the call to the background after two minutes by ... | env-vars |
| `CLAUDE_CODE_MAX_MCP_DESCRIPTION_LENGTH` | Maximum length in characters of MCP tool descriptions and MCP server instructions that Claude Code sends to the model. The value you set replaces both default limits: 4096, and 16384 for the ... | env-vars |
| `CLAUDE_CODE_AUTO_CONNECT_IDE` | Override automatic IDE connection. By default, Claude Code connects automatically when launched inside a supported IDE's integrated terminal. Set to `false` to prevent this. Set to `true` to force a ... | env-vars |
| `CLAUDE_CODE_IDE_SKIP_AUTO_INSTALL` | Set to `1` to stop `/ide` from installing the IDE extension. Equivalent to setting `autoInstallIdeExtension` to `false`. Claude Code versions before v2.1.318 also install or update the extension when ... | env-vars |
| `CLAUDE_CODE_IDE_SKIP_VALID_CHECK` | Set to `1` to skip validation of IDE lockfile entries during connection. Use when auto-connect fails to find your IDE despite it running | env-vars |
| `CLAUDE_CODE_IDE_HOST_OVERRIDE` | Override the host address used to connect to the IDE extension. By default Claude Code auto-detects the correct address, including WSL-to-Windows routing | env-vars |
| `CLAUDE_CODE_PLUGIN_PREFER_HTTPS` | Set to `1` to clone GitHub `owner/repo` shorthand sources over HTTPS instead of SSH. Applies to plugin install and update, and to `/plugin marketplace add` and `update`. Useful in CI runners, ... | env-vars |
| `CLAUDE_CODE_SYNC_PLUGIN_INSTALL` | Set to `1` in non-interactive mode (the `-p` flag) to wait for plugin installation to complete before the first query. Without this, plugins install in the background and may not be available on the ... | env-vars |
| `CLAUDE_CODE_SYNC_SKILLS` | Set to `1` to make Claude Code download the skills enabled for your claude.ai account. In non-interactive mode with the `-p` flag, Claude Code also waits up to ... | env-vars |
| `CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL` | Set to `1` to disable automatic registration of the official plugin marketplace. Claude Code reads the variable when it is about to register the marketplace, usually during a machine's first ... | env-vars |
| `CLAUDE_CODE_PLUGIN_DIR_WATCH` | Controls whether a mod reloads when its code changes. By default, mods in skills directories reload in any session that takes more than one prompt, non-interactive included. Mods in `--plugin-dir` ... | env-vars |
| `SLASH_COMMAND_TOOL_CHAR_BUDGET` | Override the character budget for skill metadata shown to the Skill tool. The budget scales dynamically at 1% of the context window, with a fallback of 8,000 characters. Legacy name kept for ... | env-vars |
| `CLAUDE_REMOTE_CONTROL_SESSION_NAME_PREFIX` | Prefix for auto-generated Remote Control session names when no explicit name is provided. Defaults to your machine's hostname, producing names like `myhost-graceful-unicorn`. The ... | env-vars |
| `CLAUDE_CLIENT_PRESENCE_FILE` | Path to a file that an external tool, such as a screen-lock listener, creates when you unlock your screen and deletes when you lock it. While the file exists, Claude Code skips Remote Control mobile ... | env-vars |
| `CLAUDE_CODE_DISABLE_NOTIFICATION_PRESENCE_CHECK` | Set to `1` to keep receiving the `PushNotification` tool's desktop notification while you are typing in or focused on the terminal. Anthropic's servers can still suppress the tool's mobile push when ... | env-vars |
| `CLAUDE_CODE_DISABLE_PERMISSION_PROMPT_NOTIFY_HOOKS` | Set to `1` to stop Claude Code from running your `Notification` hooks for unanswered permission requests in sessions where Claude Code sends them to the Agent SDK's `canUseTool` callback, which is ... | env-vars |
| `CLAUDE_CODE_REMOTE` | Set automatically to `true` when Claude Code is running as a cloud session. Read this from a hook or setup script to detect whether you are in a cloud session | env-vars |
| `CLAUDE_CODE_BRIDGE_SESSION_ID` | Set automatically in Bash tool and hook command subprocesses while the session has an active Remote Control connection, and removed when the connection ends. The value is the session's ID in ... | env-vars |
| `CCR_FORCE_BUNDLE` | Set to `1` to force `claude --cloud` to bundle and upload your local repository instead of cloning from its remote | env-vars |
| `DISABLE_TELEMETRY` | Set to any non-empty value, such as `1`, to opt out of telemetry. **Setting it to `0` or `false` still opts out**, unlike most on/off variables; unset the variable to turn telemetry back on. ... | env-vars |
| `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` | Set to any non-empty value, such as `1`, to disable nonessential network traffic: auto-updates, telemetry, error reporting, the `/feedback` command, Claude-drafted feedback, release notes, the PR and ... | env-vars |
| `CLAUDE_CODE_ARTIFACT_AUTO_OPEN` | Set to `0` to stop Claude Code from opening the browser automatically when a new artifact is published | env-vars |
| `CLAUDE_CODE_DISABLE_ARTIFACT` | Set to `1` to turn off the Artifact tool, which publishes session output as a private web page on claude.ai. Once you set it, no settings file turns the tool back on. To turn the tool off from a ... | env-vars |
| `CLAUDE_CODE_DISABLE_SHIP` | Set to `1` to turn off `/ship` and `/steward`. Requires Claude Code v2.1.331 or later | env-vars |
| `CLAUDE_CODE_DEBUG_LOGS_DIR` | Override the debug log file path. Despite the name, this is a file path, not a directory. Requires debug mode to be enabled separately via `--debug`, `/debug`, or the `DEBUG` environment variable: ... | env-vars |
| `CLAUDE_CODE_DEBUG_LOG_LEVEL` | Minimum log level written to the debug log file. Values: `verbose`, `debug` (default), `info`, `warn`, `error`. Set to `verbose` to include high-volume diagnostics like full status line command ... | env-vars |
| `CLAUDE_CODE_FORWARD_SUBAGENT_TEXT` | Set to `1` to emit subagent text and thinking blocks in `claude -p --output-format stream-json` output, the same behavior as the `--forward-subagent-text` flag. Use the variable when a harness ... | env-vars |
| `CLAUDE_CODE_SUBPROCESS_ENV_SCRUB` | Set to `1` to strip credentials from the environments of the subprocesses Claude Code starts, such as Bash commands, hooks, and stdio MCP servers. The scrub recognizes a credential by its variable ... | env-vars |
| `CLAUDE_CODE_SESSIONEND_HOOKS_TIMEOUT_MS` | Override the time budget in milliseconds for SessionEnd hooks. The value is also the timeout for each hook that sets no `timeout` of its own. Applies to session exit, `/clear`, and switching sessions ... | env-vars |
| `CLAUDE_CODE_STOP_HOOK_BLOCK_CAP` | Maximum number of consecutive times a Stop or SubagentStop hook may block the turn from ending before Claude Code overrides it and ends the turn anyway (default: 8). Set to `0` to disable the cap. ... | env-vars |
| `CLAUDE_CODE_EXIT_AFTER_STOP_DELAY` | Time in milliseconds to wait after the query loop becomes idle before automatically exiting. Useful for automated workflows and scripts using SDK mode | env-vars |
| `CLAUDE_CODE_PROMPT_CACHE_TTL` | Set `5m` or `1h`, the only values Claude Code accepts, to choose the prompt cache TTL for the main conversation: your interactive, `-p`, and SDK turns, plus the helpers that run inline with them. ... | env-vars |
| `ENABLE_PROMPT_CACHING_1H` | Set to `1` to request a 1-hour prompt cache TTL instead of the default 5 minutes. Intended for API key, Amazon Bedrock, Google Cloud's Agent Platform, Microsoft Foundry, and Claude Platform on AWS ... | env-vars |
| `DISABLE_PROMPT_CACHING` | Set to `1` to disable prompt caching for all models (takes precedence over per-model settings) | env-vars |
| `DISABLE_AUTOUPDATER` | Set to `1` to disable automatic background updates. Manual `claude update` still works. Use `DISABLE_UPDATES` to block both | env-vars |
| `DISABLE_UPDATES` | Set to `1` to block all updates including manual `claude update` and `claude install`. Stricter than `DISABLE_AUTOUPDATER`. Use when distributing Claude Code through your own channels and users ... | env-vars |

<!-- END -->
