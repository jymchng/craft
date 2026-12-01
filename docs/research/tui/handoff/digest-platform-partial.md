# Claude Code 2.1.333 — platform feature inventory (digest of official docs)

Source: markdown copies of official docs pages in `/tmp/cc-docs-fetch/`. Doc slug = file name without `.md`. Only doc-stated facts.

## CLI launch flags and subcommands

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

## Headless / print mode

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

## Model, effort, thinking and fast mode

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
| Auto-compact window | Sets how full context gets before compaction; min 100K; forms `200000`, `500k`, `1M`, bare `200` = 200,000; saved per model (v2.1.288+). | `/autocompact <value\|auto>`; `--autocompact`; `autoCompactWindow`; `CLAUDE_CODE_AUTO_COMPACT_WINDOW` | model-config |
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

## Cost, usage and rate-limit UI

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

## Terminal setup, notifications, title, progress bar, themes, width cap, paste handling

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

## Accessibility, screen-reader mode, reduced motion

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

## Voice dictation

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

## IDE integration as seen from the terminal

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

## Remote Control, cloud (web) sessions, teleport, mobile, desktop handoff, deep links, session sharing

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
| Mobile push notifications | `/config` toggles **Push when Claude decides** and **Push when actions required**; `No mobile registered` warning; skipped while typing in terminal. | `/config`; `agentPushNotifEnabled`; `inputNeededNotifEnabled`; `CLAUDE_CLIENT_PRESENCE_FILE` | remote-control |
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

## Goal / loop / scheduled tasks / workflows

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
| Scheduling behaviour | Fires between turns in local timezone; jitter delays recurring tasks (up to 30 minutes); `:00`/`:30` one-shots up to 90 seconds early; no catch-up. | automatic | scheduled-tasks |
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

<!-- END -->
