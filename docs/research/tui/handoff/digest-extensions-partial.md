# Claude Code 2.1.333 — extension-surface feature inventory

Source: official docs pages downloaded to `/tmp/cc-docs-fetch/` (digest date 2026-12-01). Every row states only what the named doc page states. Doc slug = source file name without `.md`, with `_` written as `/`.

Row format: `| Feature | What it does | How invoked | Doc slug |`

Verification (2026-12-01): every doc page named below was re-fetched live from `https://code.claude.com/docs/en/<slug>.md`; the 96 pages in `/tmp/cc-docs-fetch/` were byte-identical to the live copies. Section headers carry `Verified 2026-12-01 against <slug>` where the section's key claims (setting keys, env vars, flags, defaults, numeric limits) were grepped against the live page; sections marked `Not verified` were not checked. Sections 1, 5, 14 and the hands-on list were written or added in this pass.

## 1. Hooks - Verified 2026-12-01 against hooks

Doc slugs read: `hooks` (reference, ~300 KB, headings, matcher table, exit-code tables, decision-control table, per-event input samples), `hooks-guide` (not read). Rows below are written from `hooks`.

### 1.1 Concepts, locations and handler types

| Feature | What it does | How invoked | Doc slug |
|---|---|---|---|
| Hook model | Three nesting levels: event, matcher group, handler(s). Matching handlers of one event run in parallel; identical handlers in several settings files run once. If more than 12 prompt/agent hooks match, 12 run at once and the rest wait. | `hooks` object in settings JSON | hooks |
| Hook locations | User, project, local, managed policy, plugin `hooks/hooks.json`, skill frontmatter, subagent frontmatter (only while that subagent runs). Entries merge across levels. Cloud sessions do not read local `~/.claude/settings.json`. | `~/.claude/settings.json`; `.claude/settings.json`; `.claude/settings.local.json`; managed settings; `hooks/hooks.json`; `hooks:` frontmatter | hooks |
| Hooks inside subagents | Settings, managed and plugin hooks also run inside subagents; input carries `agent_id` and `agent_type`. | automatic | hooks |
| Handler type `command` | Runs a shell command; JSON on stdin; result via exit code and stdout. Fields: `command`, `args` (exec form, no shell), `async`, `asyncRewake`, `shell` (`bash`/`powershell`), `onFailure`. | `{"type":"command","command":"..."}` | hooks |
| Handler type `http` | POSTs the event JSON (`Content-Type: application/json`) to `url`; response body uses the command JSON output schema. Fields: `url`, `headers` (`$VAR` interpolation only for names in `allowedEnvVars`), `allowedEnvVars`, `onFailure`. Non-2xx, plain-text 2xx, connection failure are non-blocking errors. | `{"type":"http","url":"..."}`; org limits `allowedHttpHookUrls`, `httpHookAllowedEnvVars` | hooks |
| Handler type `mcp_tool` | Calls a tool on a configured MCP server; tool text output treated like command stdout. Fields: `server` (plugin servers use `plugin:<plugin>:<server>`), `tool`, `input` (`${path}` substitution from hook input), `onFailure`. The doc lists five handler types: `command`, `http`, `mcp_tool`, `prompt`, `agent`. | `{"type":"mcp_tool","server":"...","tool":"..."}` | hooks |
| Handler type `prompt` | Single-turn LLM check. Model returns `{"ok": bool, "reason": str, "impossible": bool}`. `$ARGUMENTS` placeholder (JSON appended if absent). Fields: `prompt`, `model` (default background model), `timeout` (30 s), `continueOnBlock`. | `{"type":"prompt","prompt":"..."}` | hooks |
| Handler type `agent` | Experimental. Spawns a subagent with Read/Grep/Glob that investigates up to 50 turns, then returns `{"ok": ...}`; `ok:false` handled like prompt hook with `continueOnBlock:true`. Default timeout 60 s. | `{"type":"agent","prompt":"..."}` | hooks |
| Prompt-hook `ok:false` per event | `Stop`/`SubagentStop`: reason fed back, turn continues (unless `impossible:true`). `PreToolUse`: tool denied, turn ends unless `continueOnBlock`. `PostToolUse`: turn ends unless `continueOnBlock`. `UserPromptSubmit`, `UserPromptExpansion`, `PostToolBatch`: turn ends. `PostToolUseFailure`, `TaskCreated`: reason returned as tool error. `PermissionRequest`: no denial. | `continueOnBlock` | hooks |
| Common handler fields | `type`, `if`, `timeout`, `statusMessage`, `once`. `if` holds exactly one permission-rule string (e.g. `Bash(git *)`, `Edit(*.ts)`), evaluated only on `PreToolUse`, `PostToolUse`, `PostToolUseFailure`, `PermissionRequest`, `PermissionDenied`, `PreSkillShellCommand`. `once` honoured only in skill frontmatter. | handler JSON | hooks |
| Timeout defaults | 600 s for `command`/`http`/`mcp_tool`; 30 s `prompt`; 60 s `agent`. Lowered to 30 s on `UserPromptSubmit`, `PreModelSwitch`, `PostModelSwitch` and 10 s on `MessageDisplay`. `SessionEnd` hooks share a 1.5 s budget. `PreModelSwitch` timeout blocks the switch; a `PreToolUse` timeout does not block unless `onFailure:"block"`. | `timeout` field | hooks |
| `onFailure` | `"continue"` or `"block"`: whether the triggering action goes ahead when the hook fails (cannot start, timeout, non-2xx). Requires v2.1.295. | handler field | hooks |
| Async hooks | `async:true` (command hooks only): runs in background, cannot block; `additionalContext`/`systemMessage` delivered next turn; killed at `-p` teardown; completion notices hidden unless `Ctrl+O` verbose or `--verbose`. `asyncRewake:true` wakes Claude on exit 2 even when idle. | `async`, `asyncRewake` | hooks |
| Matcher evaluation | `"*"`/empty/omitted matches all; only letters/digits/`_`/`-`/space/`,`/`\|` means exact list; anything else is an unanchored JavaScript regex. `FileChanged` and `StopFailure` use a narrower exact set (letters, digits, `_`, `\|`). Matcher on an event without matcher support is silently ignored. | `matcher` | hooks |
| `/hooks` menu | Read-only browser of configured hooks labelled by source (user/project/local/plugin/session); `All events` entry lists events without hooks. | `/hooks` | hooks |
| Disable hooks | `disableAllHooks:true` turns off hooks (also custom status line and file suggestion); cannot disable managed hooks unless set in managed settings. `allowManagedHooksOnly` (managed) blocks user, project, local and plugin hooks. `--settings '{"disableAllHooks": true}'` for one run. Settings edits are hot-reloaded. | `disableAllHooks`; `allowManagedHooksOnly` | hooks |
| Environment | `$CLAUDE_CODE_REMOTE` is `"true"` in remote web environments; `$CLAUDE_CODE_BRIDGE_SESSION_ID` carries Remote Control session ID (v2.1.199). No `$CLAUDE_MODEL`; use `PostModelSwitch`. Hook processes lose `OTEL_*` exporter vars. If cwd vanished, command hooks fall back to start dir, project root, home, or temp. | env | hooks |

### 1.2 Hook events (33 documented)

Matcher column = what the matcher filters. Exit 2 column = effect of exit code 2 (`hooks`, "Exit code 2 behavior per event").

| Event | Fires when | Matcher filters | Exit 2 effect | Doc slug |
|---|---|---|---|---|
| `SessionStart` | session begins or resumes | `startup`, `resume`, `clear`, `compact`, `fork` | no block; stderr to user only | hooks |
| `Setup` | `--init-only`, or `--init`/`--maintenance` with `-p` | `init`, `maintenance` | ignored | hooks |
| `UserPromptSubmit` | prompt submitted, before processing; also on turns Claude Code starts itself | no matcher | blocks prompt | hooks |
| `UserPromptExpansion` | typed command expands into a prompt | command name | blocks expansion | hooks |
| `PreSkillShellCommand` | before a skill's injected `!` shell command runs | `Bash`, `PowerShell` | blocks command; skill loads without output | hooks |
| `PreToolUse` | before a tool call | tool name | blocks tool call | hooks |
| `PermissionRequest` | tool call needs a permission decision | tool name | not read as decision (use `decision` object) | hooks |
| `PermissionDenied` | auto mode denied a call | tool name | ignored (use `retry:true`) | hooks |
| `PostToolUse` | tool call succeeded | tool name | stderr shown to Claude | hooks |
| `PostToolUseFailure` | tool call failed | tool name | stderr shown to Claude | hooks |
| `PostToolBatch` | after a parallel tool batch, before next model call | no matcher | stops agentic loop | hooks |
| `Notification` | Claude Code sends a notification | `permission_prompt`, `idle_prompt`, `auth_success`, `auth_storage_failure`, `elicitation_dialog`, `elicitation_url_dialog`, `elicitation_complete`, `elicitation_response`, `agent_needs_input`, `agent_completed`, `quota_auto_resume_fired`, `quota_auto_resume_stale`, `quota_auto_resume_disabled`, `plugin_notification` | ignored | hooks |
| `MessageDisplay` | while assistant message text is displayed (batches of whole lines; `final` flag) | no matcher | original text displayed | hooks |
| `SubagentStart` | subagent spawned | agent type | stderr shown in subagent transcript only | hooks |
| `SubagentStop` | subagent finished | agent type | prevents subagent stopping | hooks |
| `TaskCreated` | task being created via `TaskCreate` | no matcher | rolls back creation | hooks |
| `TaskCompleted` | task being marked completed | no matcher | prevents completion | hooks |
| `Stop` | Claude finishes responding | no matcher | prevents stopping, conversation continues | hooks |
| `StopFailure` | turn ends on API error | `rate_limit`, `authentication_failed`, `oauth_org_not_allowed`, `account_on_hold`, `billing_error`, `invalid_request`, `model_not_found`, `server_error`, `max_output_tokens`, `cloud_credential_error` (v2.1.267), `unknown` | output ignored except `terminalSequence` | hooks |
| `TeammateIdle` | agent-team teammate about to go idle | no matcher | keeps teammate working | hooks |
| `InstructionsLoaded` | CLAUDE.md or `.claude/rules/*.md` loaded | `session_start`, `nested_traversal`, `path_glob_match`, `include`, `compact` | ignored | hooks |
| `ConfigChange` | config file changes mid-session | `user_settings`, `project_settings`, `local_settings`, `policy_settings`, `skills` | blocks change (not `policy_settings`) | hooks |
| `CwdChanged` | working directory changes (e.g. `cd`) | no matcher | stderr to user | hooks |
| `DirectoryAdded` | `/add-dir` or SDK `register_repo_root` | `slash_command`, `register_repo_root` | stderr to debug log | hooks |
| `FileChanged` | watched file changes; matcher gives literal filenames to watch | literal filenames, e.g. `.envrc\|.env` | stderr to user | hooks |
| `WorktreeCreate` | worktree being created (`--worktree`, `isolation:"worktree"`, background session); replaces default git behaviour | no matcher | any non-zero exit fails creation | hooks |
| `WorktreeRemove` | hook-created worktree being removed | no matcher | non-zero fails removal if dir remains | hooks |
| `PreCompact` | before compaction | `manual`, `auto` | blocks compaction | hooks |
| `PostCompact` | after compaction | `manual`, `auto` | stderr to user | hooks |
| `PreModelSwitch` | before a requested model switch | canonical model name of `to_model` | blocks switch | hooks |
| `PostModelSwitch` | after the session model changes (incl. restore on resume) | canonical model name | stderr to user | hooks |
| `Elicitation` | MCP server requests user input | MCP server name | declines request, no dialog | hooks |
| `ElicitationResult` | after user answers an elicitation, before reply to server | MCP server name | blocks response (becomes decline) | hooks |
| `SessionEnd` | session terminates | `clear`, `resume`, `logout`, `prompt_input_exit`, `other` | stderr to user | hooks |

Cadences: per session (`SessionStart`, `SessionEnd`); per turn (`UserPromptSubmit`, `Stop`, `StopFailure`); per tool call (`PreToolUse`, `PostToolUse`; `EndConversation` skips both).

### 1.3 Hook input and output

| Feature | What it does | How invoked | Doc slug |
|---|---|---|---|
| Common input fields | JSON on stdin (command) or POST body (http): `session_id`, `prompt_id` (absent before first input), `transcript_path` (written asynchronously, may lag), `cwd`, `scratchpad_dir` (v2.1.257), `permission_mode` (Manual arrives as `"default"`), `effort.level`, `hook_event_name`; plus `agent_id`/`agent_type` inside subagents or with `--agent`. | automatic | hooks |
| Event-specific input (samples) | `SessionStart`: `source`, `model` (may be absent), `agent_type`, `session_title`, resume cache fields (`seconds_since_last_response`, `context_tokens`, `prompt_cache_likely_expired`, `estimated_cache_write_usd`). `UserPromptSubmit`: `prompt`. `UserPromptExpansion`: `expansion_type`, `command_name`, `command_args`, `command_source`, `prompt`. `PreToolUse`/`PostToolUse`: `tool_name`, `tool_input`, `tool_use_id`, plus `tool_response`, `duration_ms` on post. `PostToolUseFailure`: `error`, `is_interrupt`. `PostToolBatch`: `tool_calls[]`. `PermissionRequest`: `permission_suggestions[]`. `PermissionDenied`: `reason`. `Notification`: `message`, `notification_type`. `Stop`/`SubagentStop`: `stop_hook_active`, `last_assistant_message`, `background_tasks[]`, `session_crons[]`. `StopFailure`: `error`, `error_details`, `last_assistant_message`. `TaskCreated`/`TaskCompleted`: `task_id`, `task_subject`, `task_description`, `teammate_name`. `ConfigChange`: `source`, `file_path`. `CwdChanged`: `old_cwd`, `new_cwd`. `FileChanged`: `file_path`, `event` (`change`/`add`/`unlink`). `PreCompact`: `trigger`, `custom_instructions`. `PostCompact`: `trigger`, `compact_summary`. `PreModelSwitch`: `from_model`, `to_model`, `requested_model`, `source`, `context_tokens`, `prompt_cache_warm`, `cache_ttl`, `estimated_cache_write_usd`, `pricing`. `SessionEnd`: `reason`. `Elicitation`: `mcp_server_name`, `message`, `mode`, `requested_schema`. `ElicitationResult`: `mcp_server_name`, `action`, `content`, `mode`. | automatic | hooks |
| Exit code 0 | Success; stdout JSON fields applied. For `UserPromptSubmit`, `UserPromptExpansion`, `SessionStart`, `PostModelSwitch`, plain-text stdout becomes context for Claude; `PreCompact` stdout becomes compaction instructions. Claude never sees stderr of a successful hook. | `exit 0` | hooks |
| Exit code 2 | Blocking error on events that can block; stderr (or JSON `reason`) is the message. JSON `continue:false` beats exit 2 on `Stop`/`SubagentStop`. `PreToolUse` stays blocked even if JSON says `allow`. Invalid JSON with exit 2 still blocks. | `exit 2` | hooks |
| Other exit codes | Non-blocking error: `<hook name> hook error` notice (`Failed with non-blocking status code: ...`); action proceeds. Exit 1 is NOT blocking. Missing script (`No such file`) on `Stop`/`SubagentStop`/`TaskCompleted`/`TeammateIdle`/plugin `UserPromptSubmit` makes exit 2 non-blocking. | any other code | hooks |
| Stdout parsing | Counts as JSON only if the whole stdout is one JSON object; anything else is plain text or a parse failure. Strings `additionalContext`, `systemMessage`, `initialUserMessage` and plain stdout capped at 10,000 chars (excess saved to a file, preview 2,000 chars). | stdout | hooks |
| Universal JSON fields | `continue` (default true), `stopReason`, `suppressOutput` (no effect), `systemMessage` (warning shown to user), `terminalSequence` (OSC 0/1/2/9/99/777 and BEL only; for notifications/title). | JSON stdout | hooks |
| Decision control: top-level `decision` | `"block"` + `reason` for `UserPromptSubmit`, `UserPromptExpansion`, `PostToolUse`, `PostToolUseFailure`, `PostToolBatch`, `Stop`, `SubagentStop`, `ConfigChange`, `PreCompact`. Only value is `"block"`; omit to allow. `Stop`/`SubagentStop` also accept `hookSpecificOutput.additionalContext`. | JSON stdout | hooks |
| Decision control: `PreToolUse` | `hookSpecificOutput.permissionDecision` = `allow`/`deny`/`ask`/`defer`, `permissionDecisionReason`, `updatedInput` (replaces whole input), `additionalContext`. Precedence across hooks: `deny` > `defer` > `ask` > `allow`. Old top-level `decision`/`reason` deprecated. `ask` prompt labelled `[settings]`, `[plugin:<name>]` or `[skill]`. | JSON stdout | hooks |
| Decision control: `PermissionRequest` | `hookSpecificOutput.decision`: `behavior` `allow`/`deny`; for allow: `updatedInput`, `updatedPermissions` (permission update entries, can change session mode); for deny: `message`, `interrupt`. Cannot approve what a deny rule refuses. | JSON stdout | hooks |
| Decision control: other | `PostToolUse`: `updatedToolOutput` replaces result. `PermissionDenied`: `retry:true`. `MessageDisplay`: `displayContent` (display-only). `SessionStart`: `additionalContext`, `initialUserMessage` (`-p`), `sessionTitle`, `watchPaths`, `reloadSkills`. `UserPromptSubmit`: `additionalContext`, `sessionTitle`, `suppressOriginalPrompt`. `PreModelSwitch`/`PreSkillShellCommand`: `permissionDecision` or `decision:"block"`. `Elicitation`/`ElicitationResult`: `action` (`accept`/`decline`/`cancel`), `content`. `TeammateIdle`/`TaskCompleted`: exit 2 or `decision:"block"`. `WorktreeCreate`: command prints path; http returns `hookSpecificOutput.worktreePath`. | JSON stdout | hooks |
| No decision control | `Setup`, `Notification`, `SessionEnd`, `PostCompact`, `InstructionsLoaded`, `StopFailure`, `CwdChanged`, `DirectoryAdded`, `FileChanged`, `SubagentStart`, `PostModelSwitch` (context only for the last two). | n/a | hooks |
| Persist env from hooks | `CLAUDE_ENV_FILE` (path) is available only to `SessionStart`, `Setup`, `CwdChanged`, `FileChanged` command hooks (not PowerShell-run hooks); append `export` lines to persist variables for later Bash commands. | `$CLAUDE_ENV_FILE` | hooks |
| Stop-loop protection | `Stop`/`SubagentStop` `decision:"block"` or `additionalContext` keep the turn going; input `stop_hook_active` and an 8-consecutive-continuation cap guard against loops. | `stop_hook_active` | hooks |
| Workspace trust | Interactive sessions hold back hooks from every settings file (including user) until the trust dialog is accepted; `-p`/SDK sessions treat the folder as trusted, so repo hooks run in never-trusted folders (use `--bare` or `disableAllHooks`). | trust dialog | hooks |

## 2. Skills and custom commands - Verified 2026-12-01 against skills

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / file path) | Doc slug |
|---|---|---|---|
| Skill (concept) | `SKILL.md` with YAML frontmatter plus Markdown instructions; body loads only when used. Claude invokes when relevant or user types `/skill-name`. Follows Agent Skills open standard. | `/<skill-name>`; `<dir>/SKILL.md` | skills |
| Custom commands merged into skills | `.claude/commands/` Markdown files still work and Claude may invoke them; same frontmatter except `name` and `paths`; no supporting files. | `.claude/commands/<name>.md` gives `/<name>` | skills |
| Command subdirectory namespacing | Subdirectory path under `commands/` with `/` replaced by `:`. | `.claude/commands/frontend/component.md` gives `/frontend:component` | skills |
| Minimal first skill | Docs example: frontmatter with only `description`, body using `` !`git diff HEAD` `` then instructions. | `~/.claude/skills/summarize-changes/SKILL.md`; `/summarize-changes` | skills |
| Location: Enterprise | Loads for all users where organisation deploys it. | `.claude/skills/<skill-name>/SKILL.md` in managed settings directory (e.g. `/etc/claude-code/.claude/skills/` on Linux) | skills |
| Location: Personal | All projects on this machine; not Cowork or cloud sessions. | `~/.claude/skills/<skill-name>/SKILL.md` | skills |
| Location: Project | Sessions in this repository; loaded from start directory and every parent up to repo root. `/cd` adds new directory's project skills (v2.1.246). | `.claude/skills/<skill-name>/SKILL.md` | skills |
| Location: Nested | Skills below start directory load when Claude first reads/edits a file there; until then absent from `/` menu. `/add-dir` loads sooner (v2.1.257). | `<subdir>/.claude/skills/<skill-name>/SKILL.md` | skills |
| Nested name clash | Both stay: `/deploy` runs root skill, `/apps/web:deploy` runs nested one; Claude gets directory-qualified variants. | `/<subdir path>:<skill>` | skills |
| Location: Additional directory | Loads that directory's `.claude/skills/`, `.claude/commands/`, `.claude/agents/`. `permissions.additionalDirectories` setting grants file access only. | `--add-dir <dir>`; `/add-dir` | skills |
| Added-directory name clash | Clashing skill gets folder-name prefix, e.g. `/cli:verify`; first added directory wins between two. Requires v2.1.309. | `/<prefix>:<skill-name>` | skills |
| Location: Plugin | Namespaced; bare name also works unless taken. Plugin-root `SKILL.md` uses frontmatter `name` or plugin directory name. | `<plugin>/skills/<skill-name>/SKILL.md` gives `/plugin-name:skill-name` | skills |
| Location: claude.ai account (synced) | Account skills download to a `synced` folder at session start, re-checked about every 10 min active, 40 min idle. Terminal sync requires v2.1.273. Download-only. | `~/.claude/skills/synced/`; `/anthropic-skills:<name>` or `/<name>` | skills |
| Synced skill restrictions | In terminal/VS Code: `!` commands not run, `@` files not attached, `${CLAUDE_PROJECT_DIR}`/`${CLAUDE_SESSION_ID}` not substituted; display text sanitised. Requires v2.1.228. | n/a | skills |
| Synced skill labels | `/skills` and `/context` group them under `claude.ai sync`; `/` menu marks them as from claude.ai; note under `/skills` list explains lost short names (v2.1.281). | `/skills`; `/context`; `/` | skills |
| Stop syncing | Stops download; next start moves synced skills to trash folder. | `syncClaudeAiSkills: false`; `~/.claude/skills/.trash/`; `CLAUDE_CODE_SYNC_SKILLS=1` forces wait in `-p` | skills |
| Reserved names | Folder `synced` skipped; `anthropic-skills` or `anthropic-skills:*` names do not load (startup notice). Own `ship`, `ship-local`, `steward` not loaded where `/ship` available. | n/a | skills |
| Refused name characters | Zero-width/control, private-use, bidi, irregular blanks, `<`, `>` make a skill/command not load; startup notice; debug log tag `[names]`. | `claude --debug` | skills |
| Symlinked skill folders | Enterprise/personal/project skill entry may be a symlink; loaded once per target. | n/a | skills |
| Skill folder as plugin | Adding a manifest to a personal/project skill folder loads it as plugin `<name>@skills-dir`; project location needs workspace trust accepted. | `.claude-plugin/plugin.json` in skill folder | skills |
| Precedence: same name | Enterprise over personal over project; skill over `.claude/commands/` file; own skill replaces bundled skill and (local terminal) built-in command but not aliases. | n/a | skills |
| Skills from MCP servers | MCP servers can provide skills; many frontmatter fields, `!` commands, `@` refs ignored. Requires v2.1.331. | MCP server | skills |
| Live change detection | Add/edit/remove under `~/.claude/skills/`, project `.claude/skills/`, `--add-dir` skills picked up in session (not bare mode). Covers `SKILL.md` text only. | `/reload-skills` if not shown | skills |
| Frontmatter parsing rules | All optional; opening `---` must be first line; unknown fields ignored silently; bad YAML loads body with no fields; booleans accept `yes/no/on/off/1/0`. | `SKILL.md` frontmatter | skills |
| `name` | Command name shown in `/` menu; default directory name (directory name also invokes). | frontmatter | skills |
| `description` | What/when; Claude uses it to decide; default first non-empty body line. With `when_to_use` truncated at 1,536 characters in listing. `<`/`>` display as `&lt;`/`&gt;`. | frontmatter | skills |
| `when_to_use` | Extra trigger context appended to description in listing. | frontmatter | skills |
| `argument-hint` | Hint shown during autocomplete after the command name, e.g. `[issue-number]`. | frontmatter | skills |
| `arguments` | Named positional arguments for `$name` substitution; space-separated string or YAML list. | frontmatter | skills |
| `disable-model-invocation` | `true`: Claude cannot load skill on its own; description not in context; not preloaded into subagents. Default `false`. | frontmatter | skills |
| `user-invocable` | `false`: hidden from `/` menu and typing `/name` does not run it; Claude still can. Default `true`. | frontmatter | skills |
| `allowed-tools` | Tools usable without permission during the invoking turn; clears at next user message; does not restrict other tools. Ignored under `allowManagedPermissionRulesOnly` (v2.1.282). | frontmatter, e.g. `Bash(git add *) Bash(git commit *)` | skills |
| `disallowed-tools` | Tools removed from pool while skill active; clears at next user message; cannot remove `EndConversation` while other tools remain. | frontmatter | skills |
| `model` | Model for the turn when user runs `/name`; `/model` values or `inherit`. With `context: fork` it is the subagent's model. | frontmatter | skills |
| `effort` | Effort for rest of turn: `low`, `medium`, `high`, `xhigh`, `max`. Does not override `CLAUDE_CODE_EFFORT_LEVEL`. | frontmatter | skills |
| `context` | `fork` runs skill as prompt of a new subagent without conversation history (not a conversation fork). | frontmatter | skills |
| `agent` | Subagent type for `context: fork`: `Explore`, `Plan`, `general-purpose` or custom; default `general-purpose`. | frontmatter | skills |
| `background` | With `context: fork` only. Default `true` (runs in background, result arrives later); `false` waits in the turn. Also waits in `-p`, with `CLAUDE_CODE_DISABLE_BACKGROUND_TASKS=1`. | frontmatter | skills |
| `hooks` | Hooks registered when skill invoked, kept for rest of session. | frontmatter | skills |
| `paths` | Glob patterns for files that activate the skill; relative to working directory; same glob format as path-specific rules. | frontmatter | skills |
| `shell` | Shell for injected commands: `bash` (default) or `powershell` (needs PowerShell tool; `CLAUDE_CODE_USE_POWERSHELL_TOOL`). | frontmatter | skills |
| `metadata`, `license`, `compatibility` | Accepted, not acted on. `compatibility` up to 500 characters. | frontmatter | skills |
| Spec-only fields outside Claude Code | claude.ai uploads/Skills API accept only `name`, `description`, `license`, `compatibility`, `metadata`, `allowed-tools`; others cause hard error. | n/a | skills |
| `$ARGUMENTS` | All arguments as typed. If no placeholder receives an argument, `ARGUMENTS: <value>` is appended. | skill body | skills |
| `$ARGUMENTS[N]` / `$N` | 0-based positional argument, shell-style quoting. Missing index stays literal. | skill body | skills |
| `$name` | Named argument from `arguments`; missing expands to empty string. | skill body | skills |
| Escaping `$` | Single backslash before placeholder keeps literal, e.g. `\$1.00`. Argument values containing `$1` are not re-expanded. | skill body | skills |
| `${CLAUDE_SESSION_ID}`, `${CLAUDE_EFFORT}` | Session ID; current effort level. | skill body | skills |
| `${CLAUDE_SKILL_DIR}`, `${CLAUDE_PROJECT_DIR}` | Skill directory; project root. Substituted in body and in Bash rules of `allowed-tools`. | skill body, `allowed-tools` | skills |
| `${CLAUDE_PLUGIN_ROOT}`, `${CLAUDE_PLUGIN_DATA}` | Plugin install dir; persistent plugin data dir. Plugin skills only. | skill body, `allowed-tools` | skills |
| Supporting files | Extra files in skill directory referenced from `SKILL.md`, loaded when needed; scripts executed. Keep `SKILL.md` under 500 lines. | `my-skill/reference.md`, `scripts/…` | skills |
| Inline dynamic context | Shell command run before content is sent; output replaces placeholder; single pass; `!` must start a line or follow whitespace. | `` !`<command>` `` | skills |
| Fenced dynamic context | Multi-line commands block. | fenced block opened with ` ```! ` | skills |
| Disable shell injection | Replaces each command with `[shell command execution disabled by policy]`; bundled/managed skills unaffected. | `"disableSkillShellExecution": true` | skills |
| Injected command execution | Runs via Bash or PowerShell tool in session cwd; stderr merged; 2-minute default timeout; large output as file path plus preview. | n/a | skills |
| Injected command failure | Any failure aborts invocation: `Shell command failed for pattern "..."`. Exit 1 from search/comparison commands tolerated; use `\|\| true` otherwise. | n/a | skills |
| Missing bash error | `Skill <name> requires bash (…) but Git Bash was not found` on Windows without Git Bash. | n/a | skills |
| Injected command permissions | Never prompts; deny match aborts with `Shell command permission check failed for pattern "..."`; non-allow aborts outside auto mode. `PreToolUse` hooks do not fire. | `allowed-tools`; `PreSkillShellCommand` hook | skills |
| `ultrathink` in skill | Including the word requests deeper reasoning when skill runs. | skill body | skills |
| Direct vs permitted invocation | Name at message start runs skill directly; `/name` later as separate word only permits Claude to run it. | `/deploy staging` | skills |
| Stacked skills | Terminal prompt expands first skill plus up to five more; trailing text is `$ARGUMENTS` for each. `-p`/SDK load only first. | `/write-tests /fix-issue 123` | skills |
| Content lifecycle | Rendered skill stays in conversation; re-invocation with identical content adds only a note; after compaction first 5,000 tokens each, 25,000 combined. | n/a | skills |
| Skill tool permission rules | `Skill` deny disables all skills; `Skill(name)` exact, `Skill(name *)` prefix; `Skill(skill:deploy)` parameter form; synced via `Skill(anthropic-skills:pdf)`. | `/permissions` | skills |
| Built-in commands via Skill tool | `/init` and `/security-review` are available through the Skill tool; `/compact` is not. | n/a | skills |
| `skillOverrides` setting | Per-skill state `"on"`, `"name-only"`, `"user-invocable-only"`, `"off"`. Not applied to plugin skills. Hidden skill by full name returns the `skillOverrides` error. | `skillOverrides` in settings | skills |
| `/skills` menu | Lists skills (omits bundled); `Space` cycles state on highlighted skill, `Esc` saves to `.claude/settings.local.json`; labels `user-invocable-only` as `user-only`. | `/skills` | skills |
| `/skill-doctor` | Report of per-skill context cost and usage; opens in `/plugin` manager **Stats** tab; printed as text in `-p`. Requires v2.1.252. Unavailable over Remote Control. | `/skill-doctor` | skills |
| Listing budget | Listing holds every name; descriptions dropped least-used first when over 1% of context window. `/context` Skills row shows post-budget size. | `skillListingBudgetFraction`; `SLASH_COMMAND_TOOL_CHAR_BUDGET`; `skillListingMaxDescChars` | skills |
| Bundled skills | Prompt-based skills such as `/doctor`, `/code-review`, `/batch`, `/debug`, `/loop`, `/claude-api`; some feature-gated (`/workflow-authoring`). | `disableBundledSkills`; `DISABLE_DOCTOR_COMMAND` | skills |
| `/doctor` | Setup checkup (installation, extensions, `CLAUDE.md`, permissions, usage); reports first, asks before changing. Alias `/checkup`. `prompt-audit` subcommand requires v2.1.283. | `/doctor`; `/doctor prompt-audit`; shell `claude doctor` | skills |
| `/run`, `/verify`, `/run-skill-generator` | Launch/drive app; build and run to confirm change; record launch recipe as project skill. | `.claude/skills/run-<name>/`; `.claude/skills/verify/SKILL.md` | skills |
| Pre-commit skill run | Own skill named `verify` or `simplify` is run before each commit (not docs/tests changes). Requires v2.1.286; needs `includeGitInstructions` on. | skill named `verify`/`simplify` | skills |
| `/claude-api` | Loads Claude API reference; subcommands `migrate`, `upgrade`, `api-version`, `managed-agents-onboard`, `managed-agents-secure`, `prompt-audit`, `cost-optimize`, `latency-optimize`, `build-eval`, `hillclimb`, `preserved-thinking-migration`. | `/claude-api <subcommand>` | skills |
| Remove a skill | Delete directory (personal/project), disable plugin, turn off on claude.ai, or settings for bundled. | `disableBundledSkills`; `skillOverrides` `"off"` | skills |
| Validate skill frontmatter | Finds `SKILL.md` files whose frontmatter does not parse. Requires v2.1.233. | `claude plugin validate .claude/skills` | skills |
| Evals | `skill-creator` plugin runs with/without comparisons (`evals/evals.json`, `grading.json`, `benchmark.json`); `claude plugin eval` for plugin skills. | `/plugin install skill-creator@claude-plugins-official` | skills |
| `/status` checks | Shows `Enterprise managed settings`; lists skills under `allowed-tools ignored this session`. | `/status` | skills |

## 3. Plugins and marketplaces - Verified 2026-12-01 against plugins/install, plugins/overview (token and number spot-check; panel key bindings not re-read)

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / file path) | Doc slug |
|---|---|---|---|
| Plugin (concept) | Directory of skills, agents, hooks, hooks module (mod), MCP servers or other components, installed and loaded as one unit; usually has a manifest. | `/plugin`; `claude plugin …` | plugins/overview |
| Plugin manifest | JSON giving plugin name; may add version, description, other metadata. | `.claude-plugin/plugin.json` | plugins/overview |
| Example plugin layout | Diagram shows `skills/review/SKILL.md`, `agents/reviewer.md`, `hooks/hooks.json`, `.mcp.json` under `my-plugin`; skill runs as `/my-plugin:review`. | plugin directory | plugins/overview |
| Marketplace (concept) | Repo or directory with a catalog file listing plugins and where to fetch each; not a hosted store. Not the same as claude.com/marketplace website. | `.claude-plugin/marketplace.json` | plugins/overview |
| Official marketplace auto-add | Anthropic's official marketplace is added at first interactive terminal session unless managed policy blocks; community marketplace is not auto-added. | `claude-plugins-official` | plugins/overview |
| Marketplace tiers | Official (e.g. `claude-plugins-official`, `claude-code-plugins`), Community (e.g. `claude-community`), Third-party (all others). Official/community names accepted only for `github.com/anthropics/` sources. | marketplace name | plugins/overview |
| Enabled-plugin footprint | Names/descriptions of model-invocable skills, agents, commands sit in context every turn; plugin MCP servers run per session; hooks fire; everything runs as the user. | n/a | plugins/overview |
| Three layers for availability | Settings (marketplaces + enabled plugins), Disk (fetched/installed copies), Session (loaded at startup or on reload). | `~/.claude/plugins/`; `/reload-plugins` | plugins/overview |
| Cloud sessions | Do not load plugins from local settings; add at claude.ai/customize/plugins and start a new session. User/local-scope installs unavailable there. | claude.ai/customize/plugins | plugins/overview, plugins/install |
| Session-only load | Loads a plugin from a folder for one session, without installing. | `--plugin-dir` | plugins/overview, plugins/install |
| `/plugin` panel | Opens plugin panel on **Discover** tab; type to search; **Enter** opens a plugin's details. Tabs named: **Discover**, **Installed**, **Marketplaces**, **Errors**. **Tab** key moves between tabs. | `/plugin` | plugins/install |
| `/plugin install` (session) | Does not install at once: opens the panel on that plugin's details for review and scope choice. | `/plugin install <plugin>@<marketplace>` | plugins/install |
| Plugin details pane | Shows description; may show **Will install** (commands, agents, skills, hooks, MCP and LSP servers), **Last updated** (official marketplace), **Context cost**. | `/plugin` details | plugins/install |
| Context cost estimate | Official-marketplace plugins: **Every turn** and **When invoked** token estimates. Shown when opened by marketplace name or via **Marketplaces** tab; not from **Discover** list. | `/plugin` details | plugins/install, plugins/overview |
| Undiscovered components text | Local/custom marketplace plugins may show `Components will be discovered at installation`. | `/plugin` details | plugins/install |
| Install scope options | **Install for you (user scope)**; **Install for all collaborators on this repository (project scope)**; **Install for you, in this repo only (local scope)**. | `/plugin` details | plugins/install |
| Scope storage and precedence | `enabledPlugins` entry in `~/.claude/settings.json` (user), `.claude/settings.json` (project), `.claude/settings.local.json` (local). Local overrides project overrides user. | `enabledPlugins` | plugins/install |
| Project scope caveat | Committed entry enables but does not download; each collaborator runs install with `--scope project` once per clone. | `claude plugin install <name>@<marketplace> --scope project` | plugins/install |
| Install summary lines | `Plugin is now active.`; note starting `Its bundled MCP server needs`; `Run /reload-plugins to apply.` (panel closes, reload runs); text including `The plugin couldn't` on load failure. | after scope choice | plugins/install |
| Cache-invalidating reload | If reload would invalidate prompt cache, it warns and leaves plugin/changes pending; force costs one uncached request. | `/reload-plugins --force` | plugins/install |
| Confirm install | Plugin skills appear in `/` menu as `/<plugin>:<skill>`; plugin listed on **Installed** tab with scope. | `/`; `/plugin` | plugins/install |
| `claude plugin list` | Prints installed plugins with `Version`, `Scope`, `Status` lines. | `claude plugin list` | plugins/install |
| `defaultEnabled` plugins | Author may ship a plugin turned off; stays installed but off until enabled. | `claude plugin enable <name>`; **Installed** tab | plugins/install |
| Non-interactive runs | `/plugin` unavailable in `claude -p`; reply `/plugin isn't available in this environment.` Installed plugins still load. | `claude -p` | plugins/install |
| JetBrains / Agent SDK | JetBrains uses terminal steps; Agent SDK loads plugins via its plugin option. | n/a | plugins/install |
| Desktop app install | **+** button next to prompt box, **Add plugins** (or **Plugins** then **Browse plugins**, or **Manage plugins**); choose scope. | desktop **Code** tab | plugins/install |
| VS Code install | `/plugins` opens **Manage plugins**; **Plugins** tab search and **Install**; scopes **Install for you**, **Install for this project**, **Install locally**; **Marketplaces** tab. Applies without restart. | `/plugins` in VS Code | plugins/install |
| Synced claude.ai plugins | Plugins enabled on claude.ai account/org sync in background at startup; shown as `<name>@synced`, source `synced`. Terminal requires v2.1.273. Local installs do not sync back. | `/plugin`; `claude plugin list` | plugins/install |
| Synced-plugin notice | On sync of added/updated/removed plugin: `Plugins changed. Run /reload-plugins to activate.` Remove by turning off on claude.ai. | `/reload-plugins` | plugins/install |
| `claude plugin install` (shell) | Installs without a session; default user scope; prints `Installed plugin: formatter@your-org (scope: project)` style line. Loads at next start or `/reload-plugins`. | `claude plugin install <p>@<m> [--scope project\|local]` | plugins/install |
| `command` source confirmation | Plugins installed via a marketplace-named command: command shown and acceptance asked before running. | `--yes` accepts in scripts | plugins/install |
| Marketplace add | Sources: GitHub `owner/repo[#ref]`; full git URL `[#ref]`; local dir/file path starting `./` or `../` (or absolute); `https://` URL of hosted `marketplace.json`; `git@host:path` SSH. | `/plugin marketplace add <source>`; `claude plugin marketplace add <source>`; alias `/plugin market` | plugins/install |
| Bare host path rejected | A URL without `https://` is read as GitHub shorthand and rejected. | n/a | plugins/install |
| Install with `--marketplace` (session) | Adds unknown marketplace after showing resolved source and asking confirmation, then opens details. Source cannot contain spaces. Plugin name without `@marketplace`. Requires v2.1.275. | `/plugin install <plugin> --marketplace <source>` | plugins/install |
| Install with `--marketplace` (shell) | Adds marketplace without confirmation; prints `Added marketplace: <name> (declared in user settings)`; declared in user settings even with `--scope project`. Requires v2.1.292. | `claude plugin install <plugin> --marketplace <source>` | plugins/install |
| Private marketplace | Cloned with existing git credentials, never prompts. HTTPS uses credential helpers (askpass off); SSH needs `known_hosts` entry and passphrase-free key; honours `GIT_SSH_COMMAND`, `GIT_SSH`, `core.sshCommand`. | `CLAUDE_CODE_PLUGIN_PREFER_HTTPS=1` forces HTTPS for GitHub shorthand | plugins/install |
| claude.ai marketplaces | **Marketplaces** tab lists claude.ai marketplaces to add by name; shell list shows `From claude.ai:` section; registered under local name starting `claudeai-`. Requires v2.1.273. | `claude plugin marketplace add --claudeai <name>` | plugins/install |
| **Installed** tab | Lists plugins with enable/disable/update/uninstall. Type filters; **Space** toggles enable; **f** favourites; **Enter** opens details. Disabled plugins under collapsed header at bottom. | `/plugin` then **Tab**; `/plugin enable`, `/plugin disable`, `/plugin uninstall` | plugins/install |
| Details menu actions | **Disable plugin** / **Enable plugin**, **Update now**, **Uninstall**; **Configure options** (manifest `userConfig`); **Configure** (bundled MCP server `user_config`). | **Installed** tab details | plugins/install |
| **Managed** scope plugins | Installed by organisation via managed settings; cannot be enabled, disabled or uninstalled in the tab. | **Installed** tab | plugins/install |
| **Built-in** group | **Installed** tab lists built-in mods under **Built-in**; cannot be updated or uninstalled. | **Installed** tab | plugins/mods/overview |
| **Not used recently** group | Header on **Installed** tab listing self-installed plugins not used recently. | **Installed** tab | plugins/install, plugins/overview |
| Auto reload on close | Closing panel with pending changes runs `/reload-plugins` automatically (unless cache-invalidating). | close `/plugin` | plugins/install |
| Uninstall of project-enabled plugin | Asks **Disable for me** (writes `false` in `.claude/settings.local.json`) or **Uninstall for everyone** (removes from `.claude/settings.json`). | **Uninstall**; `/plugin uninstall` | plugins/install |
| `claude plugin details` | Shows `Always-on` token line and per-component rows for an installed plugin. | `claude plugin details <name>` | plugins/install |
| Plugin dependencies | Install also installs/enables declared dependencies at same scope; enable enables them or fails; disable refused if still needed (prints chained command); leftovers removed by prune. | `claude plugin prune` | plugins/install |
| Shell management | `enable`/`disable` act on most specific scope listing the plugin; `install`/`uninstall` default to user scope; each takes `--scope`. | `claude plugin enable\|disable\|uninstall <p>@<m> [--scope …]` | plugins/install |
| Auto-update | After session start, marketplaces with auto-update refresh and update on-disk plugin copies. Notice `Plugin updated: <name> · Run /reload-plugins to apply`. | **Marketplaces** tab menu toggles per marketplace | plugins/install |
| Auto-update defaults | On: official marketplace names except `knowledge-work-plugins` and `first-party-plugins`, plus claude.ai marketplaces. Off: community, third-party, local. | n/a | plugins/install |
| Manual update | One plugin: **Update now** or shell. All from one marketplace: **Update marketplace**. No update-everything command. `command`-source or `headersHelper` plugins skipped by marketplace update. | `claude plugin update <plugin>@<marketplace>` | plugins/install |
| **Marketplaces** tab | Lists registered marketplaces with source; select to browse plugins, update listing, toggle auto-update, remove. | `/plugin` | plugins/install |
| Marketplace list/update/remove | Shell and in-session forms. Shell update with no name refreshes all listings but not installed plugins. | `claude plugin marketplace list\|update <name>\|remove <name>`; `/plugin marketplace list\|update\|remove` | plugins/install |
| Marketplace removal effect | Uninstalls every plugin installed from it and removes `enabledPlugins` entries; tab names them before confirming. | **Marketplaces** tab; remove command | plugins/install |
| `claude plugin validate` | Lists, without running, events a mod handles and API calls it makes (`hooks:` and `calls:` output lines). | `claude plugin validate ./some-mod` | plugins/mods/overview |
| Managed controls | Organisation can allowlist/block marketplaces, force-install plugins, turn off session-only loading. Details on another page. | managed settings | plugins/overview |

## 4. Mods (built-in and custom UI extensions) - Verified 2026-12-01 against plugins/mods/overview, plugins/mods/interface (spot-check)

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / file path) | Doc slug |
|---|---|---|---|
| Mod (concept) | Plugin with a hooks module: JS/TS event handlers run inside Claude Code that observe, rewrite or answer events and draw UI. On by default; terminal requires v2.1.287, Desktop v2.1.286. | plugin with `hooks/hooks.json` `modules` | plugins/mods/overview |
| Mod file layout | Three files: manifest, `hooks.json` pointing at code, code file exporting `register(on)`. | `.claude-plugin/plugin.json`; `hooks/hooks.json` (`{"modules": ["./register.js"]}`); `hooks/register.js` | plugins/mods/overview, plugins/mods/interface |
| Hook handler shape | `on(event, [matcher], async ($, e, next) => …)`; return `next(e)` (observe), `next({...e, …})` (rewrite) or own value (answer). | `export function register(on)` | plugins/mods/overview |
| Mods API as sole capability | Draw, add command, call model, read file, start process, network: only through the mods API, so calls can be listed before install. | `$.…` methods | plugins/mods/overview |
| Install/update a mod | Installs as a plugin from a marketplace; shell install/update during open session needs reload. | `/plugin install <name>@<marketplace>`; `claude plugin install …`; `/reload-plugins` | plugins/mods/overview |
| Mod under skills dir | A mod directory placed under `~/.claude/skills/` loads at session start; saving its files hot-reloads in a running session (send a message if not shown). | `~/.claude/skills/<mod>/` | plugins/mods/interface |
| Sample mods | `token-weather` (context forecast above prompt), `blast-radius` (holds risky shell command with proceed/cancel buttons), `replay-theater` (`/replay` steps through last turn's edits). Unsupported samples. | `--plugin-dir` on clone of `claude-code-playground`; marketplace `claude-code-playground-mods` | plugins/mods/overview |
| Trust model | Mod runs with user permissions, unsandboxed: files, processes, network, secrets, sees/rewrites prompts and tool calls, can approve tool calls, can spend usage. | n/a | plugins/mods/overview |
| Built-in guard | `cc-plugin-sec-default` stops user mods approving calls that deny/ask rules or `PreToolUse` hooks would stop; its presence on **Installed** tab means guard loaded. | `/plugin` **Installed** | plugins/mods/overview |
| Pre-install review | Lists handled events (`hooks:`) and requested calls (`calls:`) without running the mod. | `claude plugin validate ./some-mod` | plugins/mods/overview |
| Turn one mod off | Disable or uninstall its plugin. | `/plugin` **Installed** tab | plugins/mods/overview |
| Turn installed mods off for a session | Also disables other customisations. Does not stop built-in mods. | `--safe-mode` (also `--bare` named as stopping installed mods) | plugins/mods/overview |
| Turn installed mods off everywhere | Also stops settings hooks and custom status line; organisation-managed items keep running; rest of plugin still loads. | `"disableAllHooks": true` in `~/.claude/settings.json` | plugins/mods/overview |
| Organisation limit | Admin setting stops user mods, leaving rest of plugin loaded. | `allowManagedModsOnly` (managed settings) | plugins/mods/overview |
| Obsolete env var | Early-access variable ignored from v2.1.287; `0` does not keep mods off. | `CLAUDE_CODE_ENABLE_FUNCTION_HOOKS` | plugins/mods/overview |
| Mods-active line | Dim line under `/plugin` tabs gives count and names, e.g. `1 mod active · first-mod`. Omits built-in mods. | `/plugin` | plugins/mods/overview |
| Where mods run | Terminal: hooks and drawing. Desktop Code tab: yes except terminal-only elements; not WSL/SSH sessions. VS Code: drawing needs extension 2.1.299 (2.1.304 without feature flags). `claude -p`/SDK: hooks only. | n/a | plugins/mods/overview |
| Built-in `cc-plugin-agents-md` | Loads `AGENTS.md` as project instructions. | disable in `/plugin` | plugins/mods/overview |
| Built-in `cc-plugin-diff` | Takes over `/diff` and draws its pane in interactive terminal sessions; if disabled, built-in `/diff` answers. | `/diff`; disable in `/plugin` | plugins/mods/overview |
| Built-in `cc-plugin-plugin-authoring` | Provides the `plugin-authoring` skill for writing mods; holds no mod code. | disable in `/plugin` | plugins/mods/overview |
| Built-in `cc-plugin-sec-default` | Guards organisation-managed items from user-installed mods. Cannot be turned off by user. | managed settings order | plugins/mods/overview |
| Built-in `cc-plugin-telemetry` | Sends analytics records logged by Claude Code and built-in mods. | disable in `/plugin`; `DISABLE_TELEMETRY` | plugins/mods/overview |
| Built-in `cc-plugin-you-should-know` | Side agent shows a note above the prompt for something possibly missed. Off until turned on. | disable in `/plugin` | plugins/mods/overview |
| Built-in `cc-plugin-easel` | Chart-drawing tool plus automatic chart under MCP time-series results. Needs claude.ai subscription, v2.1.321 (Team/Enterprise v2.1.326), macOS or Linux outside WSL. | **Auto charts** toggle in `/config`; disable in `/plugin` | plugins/mods/overview |
| Built-in mod source | Public source for `diff`, `agents-md`, `sec-default`, `telemetry`. | `mods` dir of the Claude Code GitHub repo | plugins/mods/overview |
| Render-site map (terminal) | Mod can add: pane (right sidebar), toast (top right of transcript), log line in transcript, band above prompt, status line under prompt. Can redraw messages, tool rows, spinner. Prompt is not moddable. | `ui.render` event | plugins/mods/interface |
| `ui.render` event | Fired before each render site is drawn; hook returns element tree. `e.component` site, `e.surface` app (`terminal`, `vscode`, …), `e.props` data, `e.requestId` pane id. | `on('ui.render', { component: '<Site>' }, …)` | plugins/mods/interface |
| Pane | Sidebar beside transcript in wide fullscreen terminal, else framed region above prompt. Several panes: each gets a titled tab. Top border has `✕` close mark. | `$.ui.open({ id })`; site `Pane` | plugins/mods/interface |
| `$.ui.open` fields | `id`, `title`, `focus`, `closeOnEscape`, `holdToasts`, `rows` (default a third of space), `columns` (max 45% width; user-resized width remembered). Boolean fields accept only `true`. Rejects duplicate id from another mod. | `$.ui.open({...})`; `$.ui.close({ id })` | plugins/mods/interface |
| Pane placement result | Resolves `{ isPlaced: true }` or `isPlaced: false` with `reason`. Mod-initiated panes need 144 columns (110 after user opened once); user-initiated appear at any width. | `$.ui.open` | plugins/mods/interface |
| Band above prompt | Strip directly above prompt input; one row per mod, stacked in mod run order. Before v2.1.323 all mods shared one drawing. | site `AbovePrompt` | plugins/mods/interface |
| Band collapse | `[-]` mark at right end of first row (click in fullscreen) or keys collapse band to one dim row `▸ plugin panel hidden · ctrl+x ctrl+a or click to show`. Persists across `/clear`; `e.props.isCollapsed` (v2.1.321). | Ctrl+X then Ctrl+A; keybinding action `abovePrompt:toggle` | plugins/mods/interface |
| Redrawable built-in sites | `UserMessage`, `AssistantMessage`, `ToolUse`, `ToolResult`, `ToolGroup`, `CommandOutput`, `AskUserQuestion` (cannot be replaced), `Spinner`, `ToolProgress`, `TurnDuration`, `InfoNotice`, `SessionMode`, `PromptHint`, `AgentRow`. | `ui.render` matcher `component` | plugins/mods/interface |
| Spinner suffix | Passing changed `props.suffix` to `next` appends text after spinner word, e.g. `Thinking · tool calls: 2…`. | `next({ ...e, props: { ...e.props, suffix } })` | plugins/mods/interface |
| Engine reference | At built-in sites `next(e)` returns `{ type: 'engine', ref }`; may be returned as is or nested in a `Box`. `AskUserQuestion` tree must hold it exactly once. | `await next(e)` | plugins/mods/interface |
| Transcript row | Row added after latest message, stays there, invisible to Claude. Id 1-64 letters/digits/`_`/`-`. Gone on conversation end, rewind, or compaction outside fullscreen. Requires v2.1.314. | `$.ui.place({ id })`; site `Placed` | plugins/mods/interface |
| Toast | Shows a toast notification without opening a pane; `holdToasts` panes delay toasts (incl. Claude Code's short notifications). | `$.ui.toast('…')` | plugins/mods/interface |
| Log line | Writes a line to the transcript (used for error text in examples). | `$.ui.log(message)` | plugins/mods/interface |
| Command from a mod | Registers a `/command` run by mod code; reply `{}` prints nothing, `{ text }` prints text; `immediate: true` allows running during a turn. | `$.command.register({ name, description })`; `on('command.run', { command }, …)` | plugins/mods/interface |
| Theme (Desktop/mobile) | One theme per session: backdrop, colors, message style, sound; any `$.theme.set`/`clear` replaces/removes all. Terminal draws no backdrop and keeps own colors. Requires v2.1.319 (replaces removed `$.ui.backdrop`). | `$.theme.set({ backdrop, colors, style, sound, overrideColorScheme })`; `$.theme.clear()`; site `Backdrop` | plugins/mods/interface |
| Shader backdrop | `Shader` element wraps an `Svg`, runs a TS-subset shader file from `claude-code/shader`; up to eight `values`; `ui.pointer` event on backdrop clicks. Desktop Code tab, v2.1.326. | `Shader({ module, values, children })`; `on('ui.pointer', …)` | plugins/mods/interface |
| Desktop colors | `makeColors` (copied from `plugin-authoring` skill) builds a theme from hex anchors for light/dark. Requires v2.1.324 in Code tab. Removal: **Settings**, search `code appearance`, **Remove colors**. | `$.theme.set({ colors: theme })` | plugins/mods/interface |
| Desktop message style | `style` keys `Text`, `Heading`, `UserMessage`, `AssistantMessage`, `ToolUse` with text/box properties and `rotate` (-3..3). Requires v2.1.329. Under 3:1 contrast the app's colors are used. | `$.theme.set({ style })` | plugins/mods/interface |
| Theme sound | `sound.ambience` and `sound.cues.{send,tool,compact,done,ask,error,click}` as tone/noise layers; off until user enables via title-bar speaker button. Desktop Code tab, v2.1.329. | `$.theme.set({ sound })` | plugins/mods/interface |
| Elements | `Box`, `Text`, `Button`, `Link`, `Code`, `Markdown` (everywhere); `Input`, `Select` (terminal, Desktop, VS Code); `Shader` (Desktop); `Svg` (Desktop, VS Code); `Client` (terminal, Desktop); `Raster`, `Image` (terminal). JSX allowed in `.tsx`/`.jsx`. | `$.ui.resolve(e)` | plugins/mods/interface |
| `Box` / `Text` props | `Box`: `flexDirection`, `borderStyle`, `width`, `overflowX` (v2.1.326), spacing as number or step `'xs'`..`'xl'`. `Text`: `color`, `bold`, `dimColor`, `italic`, `wrap`, `maxLines` (v2.1.326), `size`/`weight`/`mono`/`tabular` (v2.1.299). | element props | plugins/mods/interface |
| `Button` rendering | Default draws `[ Add one ]` with no hotkey shown; `plain: true` draws `1: One`. `hotkey` is one digit or lowercase letter. VS Code: hotkeys do nothing. | `Button({ key, label, hotkey, plain, onPress })` | plugins/mods/interface |
| `Input` rendering | Draws `Label: placeholder ⏎ submitLabel`; `onSubmit(value)` on Enter, `onInput(value)` on change; `rows` >= 2 multi-line. Submitting does not start a turn. | `Input({ key, label, placeholder, value, submitLabel, onSubmit })` | plugins/mods/interface |
| `Select` | Dropdown; `onSelect(value)`; `options` list with unique values. `Input` and `Select` require `key`. | `Select({ key, options, onSelect })` | plugins/mods/interface |
| `Raster` and blit | Grid of cells (code point, fg, bg as 24-bit RGB; `0x01000000` = terminal default) packed base64; `$.ui.blit` repaints without re-running render hook. Terminal only. | `Raster({ key, columns, rows, cells })`; `$.ui.blit({...})` | plugins/mods/interface |
| `Client` element and faults | Region drawn by a second file without mods API; posts data arriving as `ui.message`; failure fires `ui.fault` (v2.1.289) and terminal shows dimmed `my-mod: Client …: boom` line. | `Client`; `on('ui.fault', …)` | plugins/mods/interface |
| Control events | Before a control's callback, Claude Code fires `ui.press`, `ui.input` or `ui.select` with key in `e.element`; other mods may hook them. | `on('ui.press'\|'ui.input'\|'ui.select', …)` | plugins/mods/interface |
| Pane keyboard focus | Gained by `focus: true` open from command/press, by Ctrl+X then Tab, or click (terminal needs fullscreen rendering). Granted only when prompt empty and nothing else focused. | Ctrl+X then Tab | plugins/mods/interface |
| Keys in focused pane/band | Tab next control; Up/Down move or scroll; Enter press/submit/pick; hotkey presses button; Page Up/Down, Home, End scroll; Esc returns focus to prompt (closes with `closeOnEscape`). Tab/arrows not rebindable by mods. | keys listed | plugins/mods/interface |
| Pane resize/close keys | Ctrl+X then arrow resizes (Left/Up more room, Right/Down less; max 45% width); Ctrl+X then X closes pane. | Ctrl+X chords | plugins/mods/interface |
| `autoFocus` | Chooses the control focused when the pane opens; accepts only `true`; no effect in VS Code. | `autoFocus: true` | plugins/mods/interface |
| Redraw triggers | Automatic on site prop change or terminal width change; otherwise mod calls invalidate; calls are throttled and coalesced per site. | `$.ui.invalidate('ui.render')`; `$.clock.every(ms, fn)` | plugins/mods/interface |
| State: module variable | Lasts until module reloads. | module-level `let` | plugins/mods/interface |
| State: `$.state` | Reactive session state; lasts until session ends or `/clear`, `/resume`, `/branch`; writing redraws readers; declared in `types/index.d.ts` `PluginState`, manifest `types` field. | `atom`, `read`, `update` from `claude-code`; `$.state.get/set` | plugins/mods/interface |
| State: `$.store` | Persistent per-plugin JSON key-value store shared by local sessions (non-atomic get/set); expires after `cleanupPeriodDays` unused; per-VM in cloud sessions. | `$.store.get/set/delete`; `~/.claude/plugins/store/` | plugins/mods/interface |
| Reload after reset | `session.start` does not refire after `/clear`, `/resume`, `/branch`; `classic.SessionStart` fires with `e.source` `clear`, `resume`, `fork`. | `on('classic.SessionStart', { source: [...] }, …)` | plugins/mods/interface |
| Other API names mentioned | `$.plugin.name`, `$.prompt.suggest`, `$.prompt.submit`, events `session.start`, `tool.call`, `turn.start`, `command.run`. Full API is on other pages (not digested). | mods API | plugins/mods/interface |
| VS Code panel differences | Panes dock at >= 800 px (`placement` `'dock'`) else inline with 12 rows; toasts/status lines stack above prompt box; frames labelled **From the … plugin** / **Edited by the … plugin**; status line cut at 200 chars, toast at 500. | `e.surface === 'vscode'` | plugins/mods/interface |
| Bad tree diagnostic | Invalid tree fails the hook; a `hook skipped` line names mod and rule, e.g. `my-mod: ui.render hook skipped: returned the wrong shape (…)`. | n/a | plugins/mods/interface |
| `Link` restrictions | Desktop/VS Code draw plain text unless `href` is `https:` or `http://localhost`, has no `@`, and is normalised. No restriction in terminal. | `Link({ href, label })` | plugins/mods/interface |

## 5. MCP - Verified 2026-12-01 against mcp, channels

Doc slugs read: `mcp` (full headings, scopes, OAuth, resources, prompts, tool search, timeouts, connectors, `claude mcp serve`), `channels` (intro/enterprise headings), `env-vars` (MCP rows), `cli-reference` (subcommand rows). Not read: `managed-mcp`, `channels-reference`, `mcp-quickstart`.

| Feature | What it does | How invoked | Doc slug |
|---|---|---|---|
| Add HTTP server | Remote server over streamable HTTP; recommended for OAuth. `-t`/`--transport`, `-H`/`--header`, `-e`/`--env`, `-s`/`--scope` flags. | `claude mcp add --transport http <name> <url>` | mcp |
| Add SSE server | Remote server over SSE. | `claude mcp add --transport sse <name> <url>` | mcp |
| Add stdio server | Local process. Stdio servers get stopped on exit by a documented sequence ("How Claude Code stops a stdio server"). | `claude mcp add <name> -- <command> [args...]` | mcp |
| Add WebSocket server | Persistent bidirectional connection; header-only auth; configured through `.mcp.json` or `add-json` (no `--transport ws` shortcut). Accepts `url`, `headers`, `headersHelper`, `timeout`, `alwaysLoad`. | `claude mcp add-json <name> '{"type":"ws","url":"wss://..."}'` | mcp |
| Add from JSON | Adds a server from a JSON block (including an `oauth` object with client ID and callback port). | `claude mcp add-json <name> '<json>'` | mcp |
| Add from other client's instructions | Doc gives recipes for translating URL, `npx`/`uvx`/binary command, or `mcpServers` JSON block into `claude mcp add`. | `claude mcp add ...` | mcp |
| Import from Claude Desktop | Interactive dialog to choose servers to import. | `claude mcp add-from-claude-desktop` | mcp |
| List / get / remove | `list` shows health (`✔ Connected`, `! Needs authentication`, `✘ Failed to connect`) and config-decision states without connecting (`⏸ Pending approval`, `✘ Rejected`, `⊘ Disabled for this project`, `✘ Blocked by enterprise managed policy`). `remove` also deletes stored OAuth tokens and client registration (does not revoke them server-side). | `claude mcp list`; `claude mcp get <name>`; `claude mcp remove <name>` | mcp |
| Reset project approvals | Clears remembered approve/reject choices for `.mcp.json` servers. | `claude mcp reset-project-choices` | mcp |
| Claude Code as MCP server | Serves Claude Code's own tools over stdio; the client must do its own confirmation. Bash/PowerShell results can carry `backgroundOutputPath` (v2.1.295). | `claude mcp serve` | mcp |
| Add connector to claude.ai | Registers a remote server as a claude.ai connector, finishing on claude.ai. Requires v2.1.330 and Pro/Max/Ultra. | `claude mcp add --web <name> <url>` | mcp, cli-reference |
| Scopes | `local` (default; current project, private, stored in `~/.claude.json`), `project` (`.mcp.json` in project root, shared via VCS), `user` (all projects, `~/.claude.json`). Chosen with `-s`/`--scope`. | `claude mcp add --scope local\|project\|user` | mcp |
| Scope precedence | Same server name: local over project over user over plugin-provided over claude.ai connectors (connectors rank above plugin servers in `-p`, SDK and VS Code). Whole entry used, never merged. `managedMcpServers` (v2.1.259) outranks all. Plugins/connectors are deduplicated by endpoint (URL/command), others by name. | n/a | mcp |
| Project server approval | Interactive sessions prompt before using `.mcp.json` servers; `claude -p`, SDK and cloud sessions load them without asking. Block with `disabledMcpjsonServers`, `--setting-sources`, or `--strict-mcp-config`. | prompt; `enabledMcpjsonServers`, `disabledMcpjsonServers` | mcp |
| Env expansion in `.mcp.json` | `${VAR}` and `${VAR:-default}` allowed in `command`, `args`, `env`, `url`, `headers`. | `.mcp.json` | mcp |
| `/mcp` panel | In-session server list and status (connected, pending while reconnecting, needs auth, `retrying`, disabled, hidden duplicate, `managed`, `session token rejected`); authenticate with **Re-authenticate**, revoke with **Clear authentication**, toggle a server off per project, reconnect; claude.ai section collapses never-used connectors behind `Show unused connectors`. Also shows exact MCP tool names. | `/mcp`; `/mcp reconnect <name>` | mcp, tools-reference |
| Disable without removing | Panel toggle stored per project in `~/.claude.json`: `disabledMcpServers` (opt-out list) or `enabledMcpServers` (opt-in for default-off built-ins like `computer-use`). Unrelated to `enabledMcpjsonServers`/`disabledMcpjsonServers` (project-file approval). | `/mcp` toggle | mcp |
| OAuth 2.0 (remote servers) | Server answering `401`/`403` is flagged in `/mcp`; browser flow; tokens stored and refreshed; stored token rejected: refresh and retry once, else connect without token. If browser redirect fails, paste callback URL into the prompt. Works with HTTP servers. Servers with an explicit `Authorization` header configured are not sent to OAuth. | `/mcp` then follow browser | mcp |
| OAuth from shell | Runs a server's OAuth flow without a session; `--no-browser` prints the URL (SSH) and asks to paste the redirect URL. `logout` clears credentials. | `claude mcp login <name> [--no-browser]`; `claude mcp logout <name>` | mcp |
| Fixed callback port | Pre-registered redirect URI `http://localhost:PORT/callback`; works alone (dynamic client registration) or with `--client-id`. | `claude mcp add --callback-port <port>`; `MCP_OAUTH_CALLBACK_PORT` | mcp |
| Pre-configured OAuth creds | For servers without dynamic client registration: client ID flag and masked `--client-secret` prompt; env `MCP_CLIENT_SECRET` avoids the prompt. Also OAuth metadata discovery override and scope restriction options exist. | `claude mcp add --client-id <id> --client-secret`; `add-json` `oauth` object | mcp |
| `headersHelper` | Command run at connect time whose output is merged into request headers (Kerberos, short-lived tokens). Needs trusted folder. | `"headersHelper": "<command>"` in server entry | mcp |
| MCP tools in permissions | Tools named `mcp__<server>__<tool>`; rules `mcp__<server>`, `mcp__<server>__*`; plugin servers `mcp__plugin_<plugin>_<server>__*`; connectors `mcp__claude_ai_<server>__<tool>`. | `permissions.allow/deny` | mcp, permissions |
| Tool search (deferral) | Default: MCP tool definitions deferred, only names and server instructions load at start; `ToolSearch` loads on demand. Values `true`, `auto` (load upfront under 10% of context), `auto:N`, `false`. Per server `alwaysLoad: true/false`. Descriptions cut at 4,096 chars upfront / 16,384 via search. Off with deny `ToolSearch` or `CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS`. | `ENABLE_TOOL_SEARCH`; `alwaysLoad` | mcp |
| `list_changed` dynamic updates | Server may change tools/prompts/resources and send `list_changed`; interactive sessions refetch lists; `-p`/SDK refresh tools only; failed refresh keeps old lists. v2 runtime holds an open notification stream. | automatic | mcp |
| Client runtime v1/v2 | v1 = MCP TS SDK 1.x, v2 = SDK 2.0 with protocol revision 2026-07-28 (default in many cases from v2.1.274; feature-flag sessions from v2.1.232). v2 fails OAuth on unexpected issuer and sends credentials only to https/localhost token endpoints; does not register channel servers on the new revision. | `MCP_SDK_GENERATION=v1\|v2`; `MCP_PROTOCOL_NEGOTIATION=auto\|legacy` | mcp |
| Automatic reconnection | Remote servers reconnect up to 5 times with exponential backoff from 1 s; interactive notice `MCP server "<name>" disconnected · still retrying · open /mcp to reconnect now` (retries up to about a day) or `... · open /mcp to reconnect`. `-p`/SDK continue without the server's tools. Stdio servers that exit are handled separately. | automatic; `/mcp` | mcp |
| Startup timeout | Server startup wait, default 30 s; `-p` waits for pending servers up to this. | `MCP_TIMEOUT`; `--mcp-config` | mcp, cli-reference |
| Tool call timeouts | Per-server `timeout` (ms, hard wall clock, minimum 1000 else ignored) or `MCP_TOOL_TIMEOUT` (default about 28 hours); idle timeout 5 min (HTTP/SSE/WS/connectors) or 30 min (stdio), `0` disables. | `timeout` in server entry; `CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT` | mcp, env-vars |
| Auto-backgrounding | Main-conversation MCP call still running after 2 minutes becomes a background task visible in `/tasks`; not for subagents, IDE servers, `-p` (unless `CLAUDE_AUTO_BACKGROUND_TASKS=1`) or while an elicitation dialog is open. | `CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS` (`0` off); `CLAUDE_CODE_DISABLE_BACKGROUND_TASKS=1` | mcp |
| MCP tasks (server-side) | Calls that run on the server as MCP tasks: stop, get result, answer questions from the task, survive exit/clear/resume cases, status messages, wait option; separate cloud-session behaviour. | `/tasks` | mcp |
| Output limits | Warning above 10,000 tokens; cap `MAX_MCP_OUTPUT_TOKENS` default 25,000; text results over 50,000 chars saved to a file and replaced by a path; tools may raise their own limit with `_meta["anthropic/maxResultSizeChars"]` (ceiling 500,000); error text over about 11,000 chars keeps first and last 5,000; HTTP/SSE/WS messages over 16 MiB fail. | `MAX_MCP_OUTPUT_TOKENS` | mcp |
| Approval annotation | Tool entry `_meta["anthropic/requiresUserInteraction"]: true` forces a prompt every call, even in `auto`/`bypassPermissions`, with no "don't ask again"; not satisfiable via `--permission-prompt-tool`. | MCP server annotation | mcp |
| Idempotency annotations | `idempotentHint`/`readOnlyHint` let Claude Code retry a pending call once on a new connection; read-only calls run in parallel. | MCP server annotation | mcp |
| Elicitation | Servers can request input mid-task: form mode (dialog fields) or URL mode (asks to open browser; over-long URLs can only be declined). Auto-answer with the `Elicitation` hook. Cloud sessions answer on a card. | automatic; `Elicitation`/`ElicitationResult` hooks | mcp, hooks |
| Resources | `@` in the prompt lists resources of all connected servers alongside files; reference as `@server:protocol://path`; auto-attached; fuzzy search. Claude gets tools to list/read resources (`ListMcpResourcesTool`, `ReadMcpResourceTool`). `ui://` MCP Apps resources are excluded from suggestions. In `-p` a resource mention stays plain text. | `@github:issue://123` | mcp, tools-reference |
| Prompts as commands | Server prompts appear in the `/` menu as `/servername:promptname (MCP)`; also typed `/mcp__<server>__<prompt> [args]` (args split on whitespace; non-`[A-Za-z0-9_-]` chars in server name become `_`). Results injected into conversation. Prompts from server `anthropic-skills` are hidden. | `/mcp__github__pr_review 456` | mcp |
| MCP skills | Servers can provide skills (v2.1.331); many frontmatter fields, `!` commands and `@` refs are ignored; approvals and security scanning documented; org controls. | skill invocation | mcp, skills |
| Channels | Server declaring `claude/channel` capability pushes messages (CI, alerts, chat) into the running session, optionally two-way. Research preview; claude.ai or Console API-key auth only; Team/Enterprise must enable; Telegram, Discord, iMessage plugins supported; requires Bun. | `claude --channels plugin:<name>@<marketplace>`; `--dangerously-load-development-channels` | channels, mcp, cli-reference |
| Plugin-provided servers | Plugins bundle MCP servers in `.mcp.json` or manifest; start with plugin; scoped name `plugin:<plugin>:<server>`. | plugin install | mcp, plugins/components |
| claude.ai connectors | Servers added at claude.ai are fetched automatically when logged in with a claude.ai subscription (not with API key, `apiKeyHelper`, Bedrock/Vertex/Foundry, `CLAUDE_CODE_OAUTH_TOKEN`); marked in `/mcp`; user-added server of same URL hides the connector; retry fetch up to 3 times. | `/mcp`; disable with `disableClaudeAiConnectors` or `ENABLE_CLAUDEAI_MCP_SERVERS=false` | mcp |
| Org controls | Managed MCP configuration: fixed set via `managed-mcp.json`, `managedMcpServers`, allowlists/denylists (`deniedMcpServers` by name or URL pattern); connector tool controls. Details live on `managed-mcp` (not read). | managed settings | mcp |
| Load only specific servers | `--mcp-config <file\|json>` loads servers; `--strict-mcp-config` ignores all other sources. | flags | cli-reference, mcp |
| `CLAUDE_CODE_MCP_ALLOWLIST_ENV` | `1` spawns stdio servers with only a safe baseline environment plus the server's `env`. | env var | env-vars |
| `CLAUDE_CODE_MCP_STARTUP_WAIT_MS` | How long first turn of a non-interactive session waits for still-connecting servers. | env var | env-vars |

## 6. Subagents - Verified 2026-12-01 against sub-agents

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / file path) | Doc slug |
|---|---|---|---|
| Subagent (concept) | Worker with own context window, system prompt, tools, permissions inside one session; returns only a final result. Delegation driven by `description`. | Agent tool | sub-agents |
| Description budget warning | Combined non-built-in descriptions over 15,000 tokens trigger a startup warning with total token count; all still load. | n/a | sub-agents |
| Built-in `Explore` | Fast read-only search agent (Write, Edit denied); parent's model (Opus when parent is Fable on some connections); thoroughness quick / medium / very thorough. Skips CLAUDE.md and git status. | `Agent(Explore)` | sub-agents |
| Built-in `Plan` | Read-only research agent used in plan mode; inherits parent model; skips CLAUDE.md and git status. | `Agent(Plan)` | sub-agents |
| Built-in `general-purpose` | All tools available to subagents; parent's model by default; fallback when `subagent_type` omitted (else error `subagent_type is required`). | Agent tool | sub-agents |
| Built-in `claude` | Catch-all with every subagent tool; also default agent of a dispatched background session. | Agent tool | sub-agents |
| Built-in `statusline-setup` | Sonnet; used when `/statusline` runs. | `/statusline` | sub-agents |
| Built-in `claude-code-guide` | Haiku; used for questions about Claude Code features. | automatic | sub-agents |
| Built-in `web-fetch` | Haiku (or caller's model); reads web pages in sessions that use it; always foreground. | automatic | sub-agents |
| Disable built-ins | Remove Explore/Plan only (v2.1.198), or all built-ins in non-interactive/SDK. | `CLAUDE_CODE_DISABLE_EXPLORE_PLAN_AGENTS=1`; `CLAUDE_AGENT_SDK_DISABLE_BUILTIN_AGENTS=1` | sub-agents |
| Definition file | Markdown with YAML frontmatter (`name`, `description` required) and system-prompt body. Subagent gets that prompt plus environment details, not the Claude Code system prompt. | `.claude/agents/<file>.md`; `~/.claude/agents/<file>.md` | sub-agents |
| Scope precedence | 1 managed settings dir `.claude/agents/`; 2 `--agents` JSON; 3 project `.claude/agents/`; 4 user `~/.claude/agents/`; 5 plugin `agents/`. Nested project dirs: closest wins. | file location | sub-agents |
| Recursive scan | Project/user `agents` dirs scanned recursively; subfolder does not affect identity. Plugin subfolders become part of scoped id (`my-plugin:review:security`). | `agents/review/security.md` | sub-agents |
| `--agents` flag | Session-only JSON map of name to definition (`prompt` plus frontmatter fields; `color`, `experimental` ignored). File path accepted only in non-interactive mode (v2.1.281). | `claude --agents '{…}'`; `claude -p --agents ./agents.json` | sub-agents |
| Live reload of agent files | Changes under `~/.claude/agents/` and `.claude/agents/` detected within seconds; not for `--add-dir` directories or with `--disable-slash-commands`. | n/a | sub-agents |
| `/agents` command | Prints a reminder to ask Claude or edit the agent directories. On v2.1.197 and earlier it opened a wizard with **Running** and **Library** tabs. | `/agents` | sub-agents, agents |
| `claude agents` (shell) | Opens agent view (background sessions screen), separate from `/agents`. Research preview. | `claude agents` | agents |
| `name` field | Unique id, max 256 chars, no `:`, not starting `-`; passed to hooks as `agent_type`. | frontmatter | sub-agents |
| `description` field | When Claude should delegate; "use proactively" encourages delegation. | frontmatter | sub-agents |
| `tools` field | Allowlist (comma string or YAML list); omitted inherits all subagent tools; MCP entries like `mcp__github__*`; `Agent(worker, researcher)` restricts spawnable types for a `--agent` main thread. | frontmatter | sub-agents |
| `disallowedTools` field | Denylist applied first; entry with specifier still removes whole tool; `mcp__*` withholds all MCP tools. | frontmatter | sub-agents |
| `model` field | `sonnet`, `opus`, `haiku`, `fable`, full model ID, or `inherit`. Order: per-invocation parameter, field, `CLAUDE_CODE_SUBAGENT_MODEL`, parent's model. | frontmatter; `CLAUDE_CODE_SUBAGENT_MODEL_FORCE=1` (v2.1.257) | sub-agents |
| `permissionMode` field | `default` (alias `manual`), `acceptEdits`, `auto`, `dontAsk`, `bypassPermissions`, `plan`. Ignored when parent is in bypass, acceptEdits or auto; ignored for plugin subagents. | frontmatter | sub-agents |
| `maxTurns` field | Maximum agentic turns; at limit output returned marked partial (v2.1.246) and can be resumed. | frontmatter | sub-agents |
| `autoCompactWindow` field | Lowers auto-compact window to an integer token count >= 100000. Requires v2.1.296. | frontmatter | sub-agents |
| `skills` field | Preloads full content of listed skills (first 32 names); not skills with `disable-model-invocation: true`. | frontmatter | sub-agents |
| `mcpServers` field | List of server-name references or inline definitions (`stdio`, `http`, `sse`, `ws`); inline ones connect at subagent start. Project agent files need folder trust (v2.1.238). | frontmatter | sub-agents |
| `hooks` field | Hooks active only while the subagent runs; `Stop` converted to `SubagentStop`. Project-level agent hooks need this exact folder trusted. Ignored for plugin subagents. | frontmatter | sub-agents |
| `memory` field | Persistent memory scope `user`, `project`, `local`; injects first 200 lines or 25KB of `MEMORY.md`; enables Read, Write, Edit. No effect if auto memory off. | `~/.claude/agent-memory/<name>/`; `.claude/agent-memory/<name>/`; `.claude/agent-memory-local/<name>/` | sub-agents |
| `background` field | `true` keeps subagent in background even when Claude asks to wait. | frontmatter | sub-agents |
| `omitClaudeMd` field | `true` starts without user/project/local CLAUDE.md. Requires v2.1.271. Ignored for main-session agent. | frontmatter | sub-agents |
| `effort` field | `low`, `medium`, `high`, `xhigh`, `max`; per-invocation `effort` parameter overrides (v2.1.292); `CLAUDE_CODE_EFFORT_LEVEL` wins. | frontmatter; `CLAUDE_CODE_SUBAGENT_EFFORT` | sub-agents |
| `isolation` field | `worktree` runs the subagent in a temporary git worktree branched from the default branch; removed if no changes. Bash/PowerShell commands checked to stay inside. | frontmatter | sub-agents |
| `color` field | Display colour in task list and transcript: `red`, `blue`, `green`, `yellow`, `purple`, `orange`, `pink`, `cyan`. | frontmatter | sub-agents |
| `initialPrompt` field | Auto-submitted first user turn when the agent runs as main session agent. Ignored for plugin subagents. | frontmatter | sub-agents |
| `experimental.cacheTtl` | `5m` or `1h` prompt cache lifetime for the subagent. Requires v2.1.248. | frontmatter `experimental:` map | sub-agents |
| Skipped agent files | No `name`, opening `---` not first line, bad `name`, missing `description`, or unparseable YAML: file skipped (reasons in debug log). | `claude --debug`; `claude plugin validate .claude/agents` | sub-agents |
| Unknown-field diagnostics | Debug log names up to five unrecognised fields; search for `does not recognize or apply`. Requires v2.1.296. | `~/.claude/debug/<session-id>.txt` | sub-agents |
| Transcript row for delegation | Delegation appears as a tool call row: subagent name plus short task description, e.g. `code-improver(Suggest code improvements)`. | n/a | sub-agents |
| Natural-language invocation | Naming the subagent in the prompt; Claude decides whether to delegate. | "Use the test-runner subagent to …" | sub-agents |
| @-mention invocation | `@` typeahead lists subagents (plugin ones under scoped name, running named background subagents with status). Manual form shows file matches while typing but still resolves. | `@"code-reviewer (agent)"`; `@agent-<name>`; `@agent-my-plugin:code-reviewer` | sub-agents |
| Session-wide agent | Main thread takes the agent's prompt, tools, model; system prompt replaced unless prompt empty. Startup header shows `@<name>`. Flag overrides setting. | `claude --agent <name>`; `"agent": "code-reviewer"` in `.claude/settings.json` | sub-agents |
| Foreground vs background | Foreground blocks the main conversation and passes prompts through. Background runs concurrently; prompts surface in main session naming the subagent; Esc denies one call. | n/a | sub-agents |
| Default background | Subagents (except `web-fetch`) spawned from the main conversation start in background; in interactive sessions Claude can wait only if fork mode is off. | `CLAUDE_CODE_FORK_SUBAGENT=0` | sub-agents |
| Ctrl+B | While Claude waits on a subagent, moves it to background so the user can keep working; VS Code has **Run in background**. Disabled by `CLAUDE_CODE_DISABLE_BACKGROUND_TASKS=1`. | **Ctrl+B** | sub-agents |
| Background tool set | Background subagents keep MCP tools plus a fixed built-in list (Read, Grep, Glob, LSP, Bash, Edit, Write, WebFetch, WebSearch, Skill, etc.); most other built-ins removed silently. | n/a | sub-agents |
| Tools never given to subagents | `AskUserQuestion`, `EndConversation`, `EnterPlanMode`, `ExitPlanMode` (unless `permissionMode` `plan`), `propose_skills`, `ScheduleWakeup`, `WaitForMcpServers`, `Workflow`, `Agent` at depth limit. | n/a | sub-agents |
| Subagent panel | Rows below the prompt input; successful finish removes row and footer shows `/tasks to see subagents` for 30 seconds; failed/stopped rows stay 30 seconds, `x` clears. | `x`; `/tasks` | sub-agents |
| `/tasks` for subagents | Lists background items; row shows model and effort (v2.1.242); `Enter` opens transcript; completed stay 30 seconds; **Earlier in this session** row reopens older transcripts (v2.1.319). | `/tasks` | sub-agents, agents |
| Nested subagents | Up to three layers below main by default; panel shows a tree with `(+N)` descendant counts. `1` turns nesting off. | `CLAUDE_CODE_MAX_SUBAGENT_SPAWN_DEPTH` | sub-agents |
| Concurrent limit | 20 running subagents by default; further spawn fails with `Concurrent subagent limit reached`. Requires v2.1.217. | `CLAUDE_CODE_MAX_CONCURRENT_SUBAGENTS` | sub-agents |
| Startup context | Own system prompt, task message, CLAUDE.md hierarchy, git status snapshot, preloaded skills, sibling roster. No conversation history, output style, or main auto memory. | n/a | sub-agents |
| Resume | Claude resumes by `SendMessage` with agent ID or name; history retained; user-stopped agents do not auto-resume; typing into the open transcript resumes manually. | natural language; `SendMessage` | sub-agents |
| Subagent transcripts | Stored per session; unaffected by main compaction; deleted after `cleanupPeriodDays` (30 days default). | `~/.claude/projects/{project}/{sessionId}/subagents/agent-{agentId}.jsonl`; `agent-{agentId}.meta.json` | sub-agents |
| Auto-compaction | Subagents compact as their own window fills; `compact_boundary` events logged in transcript. | `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE`; `CLAUDE_CODE_AUTO_COMPACT_WINDOW` | sub-agents |
| Fork (concept) | Subagent inheriting full conversation, system prompt, tools, model; shares prompt cache; cannot spawn further forks; can take `isolation: "worktree"`. | Agent tool with fork mode | sub-agents |
| `/subtask` | Starts a fork with a task; named from first words; runs in background; result arrives as a message. With agent view off, `/fork` does this and `/subtask` is unavailable. | `/subtask <task>` | sub-agents, agents |
| `/fork` | With agent view on: copies whole session into a new background session. | `/fork` | sub-agents, agents |
| Fork panel keys | `↑`/`↓` move rows; `Enter` opens fork transcript for follow-ups; `x` stops or dismisses; `Esc` returns focus to prompt. | keys listed | sub-agents |
| Commands in an open agent transcript | Messages and skills go to that agent; `/compact`, `/clear`, `/rewind` ask confirmation; `/model`, `/fast` refuse with a notice; `/btw` answers from it (v2.1.314). | `Ctrl+Enter` or `Ctrl+X Ctrl+S` interrupts waiting agent (v2.1.286) | sub-agents |
| Fork mode switch | On by default from v2.1.302 (interactive terminal from v2.1.232). Deny only forks or turn mode off. | `"deny": ["Agent(fork)"]`; `CLAUDE_CODE_FORK_SUBAGENT=0` | sub-agents |
| Disable specific subagents | Deny rule per agent type, built-in or custom. | `"deny": ["Agent(Explore)"]`; `claude --disallowedTools "Agent(Explore)"` | sub-agents |
| Subagent lifecycle hooks | `SubagentStart` / `SubagentStop` in settings, matcher on agent type name (plugin ids are regex; anchor with `^…$`). | `hooks.SubagentStart`, `hooks.SubagentStop` | sub-agents |
| Named subagents | With agent teams enabled Claude may pass `name`; such a spawn launches as a teammate unless fork or call-level `isolation`. | Agent tool `name` | sub-agents |
| API errors | Foreground: partial output with note, or `Agent terminated early due to an API error`. Fallback notice line starts `⚠ This agent switched to <model>`. | n/a | sub-agents |
| Output scanning | Final reports scanned: backslash inserted into imitation tags; marker line `[harness: subagent output matched instruction-shaped pattern(s):` prepended. | n/a | sub-agents |
| Append to subagent prompts | Non-interactive only: appends text to every subagent system prompt (v2.1.205; file form v2.1.261). | `--append-subagent-system-prompt`; `--append-subagent-system-prompt-file` | sub-agents |
| Plugin subagent limits | `hooks`, `mcpServers`, `permissionMode`, `initialPrompt` ignored for plugin subagents. | plugin `agents/` | sub-agents |
| Parallel-work overview | Five approaches: subagents, agent view, agent teams, projects, dynamic workflows; `/workflows` lists workflow runs; `/batch` splits a change into 5-30 worktree subagents. | `/workflows`; `/batch` | agents |

## 7. Agent teams - Verified 2026-12-01 against agent-teams

Not in this doc version: the page names no `Shift+Down` key and no "delegate mode"; teammate selection is by arrow keys in the agent panel.

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / file path) | Doc slug |
|---|---|---|---|
| Agent teams (concept) | Lead session plus teammate Claude Code instances with own context windows, direct messaging and shared task list. Experimental, disabled by default; interactive sessions only. | `CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS=1` (env or settings `env`) | agent-teams |
| Starting a team | Ask in natural language for teammates; Claude launches a teammate when it calls the Agent tool with a `name` (not a fork, no call-level `isolation`). No confirmation. | prompt, e.g. "Spawn three teammates …" | agent-teams |
| Side effect on delegation | While enabled, any subagent Claude names launches as a teammate, so teams can form unasked. Setting `0` in settings takes effect without restart. | `CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS=0` | agent-teams |
| Non-interactive | With `-p` or Agent SDK Claude does not spawn teammates; named subagents run as ordinary subagents. | `claude -p` | agent-teams |
| Agent panel | Lead's terminal lists teammates (and subagents) in the agent panel below the prompt input; panel alone does not prove a team formed. | n/a | agent-teams |
| Panel keys | Up/Down select a teammate; Enter opens its transcript to message it; Escape clears selection, or interrupts that teammate's turn while viewing its transcript. | Up, Down, Enter, Escape | agent-teams |
| Idle rows | Idle rows hide 30 seconds after the whole panel is idle and reappear on next turn; more than three idle collapse to a row such as `2 idle agents` (Enter expands, Esc collapses). | Enter, Esc | agent-teams |
| In-process mode | Default. All teammates run inside the main terminal; works in any terminal. | `teammateMode` unset | agent-teams |
| Split-pane mode | Each teammate in its own pane; click into a pane to interact. Requires tmux, or iTerm2 with `it2` CLI and Python API enabled. | `"teammateMode": "auto"` in `~/.claude/settings.json` | agent-teams |
| `teammateMode` values | `"auto"`: panes inside tmux/iTerm2, else in-process. `"tmux"`: panes in a separate tmux session (command shown on `View teammates` line). `"iterm2"`: iTerm2 panes only. | `teammateMode` | agent-teams |
| `--teammate-mode` flag | Sets the mode for one session. Experimental; not shown in `claude --help`. | `claude --teammate-mode auto` | agent-teams |
| iTerm2 setup prompt | If a setup prompt for `it2` appears, select **Install it2 now**. tmux `-CC` in iTerm2 is the suggested tmux entrypoint. | **Install it2 now** | agent-teams |
| Teammate model | Order: model named in spawn prompt; subagent definition `model`; `CLAUDE_CODE_SUBAGENT_MODEL`; lead's model. `teammateDefaultModel` removed in v2.1.234. Model and fast mode fixed at spawn. | prompt; `CLAUDE_CODE_SUBAGENT_MODEL_FORCE=1` | agent-teams |
| Plan before implementing | Teammate spawned while lead is in plan mode works in plan mode, then sends a plan approval request, auto-approved by Claude Code unless its mode was changed. | lead in plan mode | agent-teams |
| `Shift+Tab` on a teammate | Cycles a running teammate's permission mode: in its pane (split) or while viewing its session (in-process). Putting it in plan mode this way makes the lead review its plan. | `Shift+Tab` | agent-teams |
| Direct messaging (in-process) | Select teammate, Enter, type to message. `x` on a selected teammate stops it. Ctrl+T toggles the task list. | Enter, `x`, Ctrl+T | agent-teams |
| Commands while viewing a teammate | Plain text and skills go to the teammate; built-ins go to lead; `/compact`, `/clear`, `/rewind` ask confirmation; `/model`, `/fast` refuse with a notice. | n/a | agent-teams |
| Shared task list | States pending, in progress, completed; dependencies show as blocked; lead assigns or teammates self-claim; claiming uses file locking; dependents unblock automatically. Needs Task tools. | Ctrl+T | agent-teams |
| Teammate messaging | Message one teammate by name; no broadcast (one message per recipient); idle notifications carry final answer to lead. | `SendMessage` | agent-teams |
| Mailbox | Per-agent JSON inbox file; invalid entries removed and reported; send reported only when write succeeds. | `~/.claude/teams/{team-name}/inboxes/{agent-name}.json` | agent-teams |
| Team storage | Team name is `session-` plus first eight characters of session ID. Config removed at session end; task directory stays (subject to `cleanupPeriodDays`). | `~/.claude/teams/{team-name}/config.json`; `~/.claude/tasks/{team-name}/` | agent-teams |
| Team config contents | `members` array with name, agent ID, agent type (`team-lead` for lead). Not hand-editable; no project-level equivalent. | config.json | agent-teams |
| Shutdown | Ask lead to shut a teammate down by name; teammate approves or rejects. Shared directories cleaned automatically at session end. | prompt | agent-teams |
| Quality-gate hooks | `TeammateIdle`, `TaskCreated`, `TaskCompleted`; exit code 2 sends feedback and keeps working / prevents creation / prevents completion. | hooks settings | agent-teams |
| Subagent definitions as teammates | Name an agent type when spawning; `tools`, `model` apply in both modes; `disallowedTools`, `effort`, `autoCompactWindow`, appended body for in-process; body replaces prompt and `mcpServers` apply for split-pane; `skills` never. | prompt, e.g. "using the security-reviewer agent type" | agent-teams |
| Teammate permissions | New teammate starts in lead's mode (Manual if lead is `dontAsk`). In-process teammate follows lead's `acceptEdits`/`auto`/`bypassPermissions`. Prompts appear in the lead session. | n/a | agent-teams |
| CLI flags and split panes | Split-pane teammates inherit `--disallowedTools` and `--tools` (v2.1.309) but not `--allowedTools`; use `--settings` allow rules. | `claude --settings '{"permissions":{"allow":["Bash(npm *)"]}}'` | agent-teams |
| Inter-agent trust | Receiving agent is told a message came from another Claude session; teammates cannot approve prompts; auto mode classifier reviews `SendMessage`. | n/a | agent-teams |
| Teammate context | Loads CLAUDE.md, MCP servers, skills and the spawn prompt; not the lead's history; honours `--setting-sources`. | n/a | agent-teams |
| Cache TTL | In-process teammate cache holds five minutes by default. | `subagentPromptCacheTtl: "1h"` | agent-teams |
| Limitations | No resume of in-process teammates (`/resume`, `/rewind`); one team per session; no nested teams; lead fixed; no background subagents from in-process teammates; slow shutdown. | n/a | agent-teams |
| Orphaned tmux sessions | Leftover tmux session can be listed and killed manually. | `tmux ls`; `tmux kill-session -t <session-name>` | agent-teams |

## 8. Sandboxing - Verified 2026-12-01 against sandboxing

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / file path) | Doc slug |
|---|---|---|---|
| Bash sandbox (concept) | OS-enforced boundary around Bash, PowerShell, Monitor commands and their children: filesystem and network limits. Off by default. Built on open-source `@anthropic-ai/sandbox-runtime`. | `/sandbox`; `sandbox.enabled: true` | sandboxing |
| Platform support | macOS (Seatbelt), Linux and WSL2 (`bubblewrap` plus `socat`). Native Windows runs unsandboxed; WSL1 shows `Sandboxing needs WSL2` / `Sandboxing requires WSL2`. | `sudo apt-get install bubblewrap socat` | sandboxing |
| `/sandbox` panel | Three tabs: **Mode**, **Overrides**, **Config**; plus **Dependencies** tab on Linux when the optional seccomp filter is missing (it is the only tab shown when the sandbox cannot start yet). | `/sandbox` | sandboxing |
| **Mode** tab | Choose auto-allow or regular permissions; marks the mode in effect. Choice saved to project local settings (file added to global gitignore). | `.claude/settings.local.json` | sandboxing |
| **Overrides** tab | Whether failed sandboxed commands may fall back to unsandboxed; shows the setting as **Strict sandbox mode**. | `sandbox.allowUnsandboxedCommands` | sandboxing |
| **Config** tab | Shows resolved sandbox settings, including protected paths mixed with own `denyWrite` entries. | `/sandbox` | sandboxing |
| **Dependencies** tab | Lists which of `ripgrep`, `bubblewrap`, `socat`, seccomp filter are missing; check runs at startup, restart after installing. Seccomp filter optional. | `npm install -g @anthropic-ai/sandbox-runtime` | sandboxing |
| `/sandbox` refusals | `Sandbox settings can't be changed here. Higher-priority settings override them.` (panel stays closed) and `Sandbox settings not changed` (cannot save; reason in parentheses). | `/status` `Setting sources` line | sandboxing |
| Auto-allow mode | Sandboxed commands approved with no prompt, independent of permission mode (not plan mode). Deny rules, content-scoped ask rules, critical-path `rm`/`rmdir`, Monitor commands still gated. | `sandbox.autoAllowBashIfSandboxed: true` | sandboxing |
| Regular permissions mode | All Bash commands go through normal permission flow even when sandboxed. | **Mode** tab | sandboxing |
| Commands still prompting in auto-allow | Forms like `FOO=bar npm test`, `make CC=clang`, `eval "ls"` use regular flow; matching allow rule stops prompt (wildcard `Bash(eval *)` does not). | `Bash(make *)`, `Bash(eval "ls")` | sandboxing |
| Default write access | Working directory, per-user temp directory (`$TMPDIR` redirected), added directories; in linked worktrees also the main repo `.git` (not `hooks/`, `config`). | `--add-dir`; `/add-dir`; `permissions.additionalDirectories` | sandboxing |
| Default read access | Most of the machine, including credential files such as `~/.ssh` and `~/.aws/credentials`. No built-in credential deny list. | `sandbox.filesystem.denyRead`; `sandbox.credentials` | sandboxing |
| Filesystem settings | `allowWrite`, `denyWrite`, `denyRead`, `allowRead` (re-allow inside denied region; narrower path wins; deny holds inside wider allow). Arrays merge across scopes; edits apply to running session. | `sandbox.filesystem.allowWrite` etc. | sandboxing |
| Sandbox path conventions | `/tmp/build` absolute, `~/.kube` home-relative, `.` relative to settings file's root; differs from Read/Edit rule prefixes. Nonexistent `allowWrite` path has no effect on Linux. | `sandbox.filesystem.*` | sandboxing |
| Disable filesystem layer | Keeps network isolation only. Honoured only from user, managed, `--settings`; ignored with `CLAUDE_CODE_SUBPROCESS_ENV_SCRUB`. | `sandbox.filesystem.disabled: true` | sandboxing |
| Protected paths | Always write-denied: `.claude` settings, skills, agents, commands, hooks, `.mcp.json`, shell rc files, `.gitconfig`, `.vscode`, `.idea`, `.git/hooks`, `.git/config`, bare-repo files, most of `~/.claude`, `~/.claude.json`. | n/a | sandboxing |
| Bare-repo file cleanup | New top-level `HEAD`, `objects`, `refs` deleted after a sandboxed command, or renamed `<name>.claude-sandbox-quarantine-<hex>`. | n/a | sandboxing |
| Credential deny | `mode: "deny"` blocks reads of listed files and unsets listed env vars for sandboxed commands; deny entries merge and cannot be removed by another scope. | `sandbox.credentials.files`, `sandbox.credentials.envVars` | sandboxing |
| Credential mask | `mode: "mask"` shows a per-session sentinel; proxy substitutes real value to `injectHosts`. Needs `network.tlsTerminate`; trusted scopes only. Files need v2.1.221; macOS blocks file instead. | `sandbox.credentials.*`; `extract`, `decode`, `maskClaims`, `onExtractNoMatch`, `maskDuplicates`; `awsPairs`, `sigv4`, `allowPlaintextInject` | sandboxing |
| Network isolation | No direct route out; all traffic via local proxy set through `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`; allowlist starts empty. Non-proxy tools (ssh, DB drivers) and non-TCP cannot connect. | `sandbox.network.allowedDomains`; `sandbox.network.deniedDomains` | sandboxing |
| Domain approval prompt | First use of a new domain prompts: Yes allows host for the session; "Yes, and don't ask again" saves a `WebFetch(domain:...)` allow rule to local settings. | prompt | sandboxing |
| Unallowed host by mode | `bypassPermissions`: allowed. Manual, `acceptEdits`, plan: prompt. Auto mode: refused unless listed on command and classifier approved. `dontAsk`: refused. | n/a | sandboxing |
| Strict allowlist | Denies any host outside allowlist instead of prompting; user/managed/`--settings` only. Requires v2.1.219. | `sandbox.network.strictAllowlist: true` | sandboxing |
| Managed domain lockdown | Only managed `allowedDomains` and managed `WebFetch(domain:...)` rules honoured; others blocked without prompt. | `sandbox.network.allowManagedDomainsOnly` | sandboxing |
| Per-command allowed domains | In auto mode each sandboxed command may carry a host list reviewed by the classifier; valid for that command only. Requires v2.1.271. | automatic | sandboxing |
| Local-address check | Allowed hostname resolving only to loopback/link-local/own addresses is refused: `Connection to myapp.test blocked: resolved to a loopback address`; add the IP with port. | `"127.0.0.1:8080"` in `allowedDomains` | sandboxing |
| IPv6 entries | Bracketed form `"[::1]"` or `"[::1]:443"` (v2.1.229); doctor warning for ambiguous spellings. | `claude doctor` | sandboxing |
| Other network keys | `allowUnixSockets`, `allowAllUnixSockets`, `allowLocalBinding` (macOS), `allowMachLookup`, `httpProxyPort`, `socksProxyPort`, `tlsTerminate` (experimental). | `sandbox.network.*` | sandboxing |
| Custom proxy | Replaces built-in proxy with own localhost proxy; Claude Code's domain controls then stop applying to that traffic. | `sandbox.network.httpProxyPort`; `sandbox.network.socksProxyPort` | sandboxing |
| Corporate proxy | Allowlist enforced, then allowed connections tunnel through upstream proxy. | `HTTPS_PROXY`, `HTTP_PROXY`, `NO_PROXY` in settings `env` | sandboxing |
| Unsandboxed retry (escape hatch) | Claude may retry a failed command with `dangerouslyDisableSandbox`. Manual/`acceptEdits`: prompt titled "Bash command (unsandboxed)"; bypass: no prompt; auto: classifier; `dontAsk`: denied. | ask rule `Bash(dangerouslyDisableSandbox:true)` | sandboxing |
| Strict sandbox mode | `false` disables the retry; from managed or `--settings` it makes the sandbox admin-required. | `"allowUnsandboxedCommands": false` | sandboxing |
| `excludedCommands` | Patterns (Bash rule syntax, end with ` *`) whose matching calls run outside the sandbox through normal permission flow; every command in the call must match. | `sandbox.excludedCommands: ["docker compose *"]` | sandboxing |
| `!` shell-mode commands | Commands the user types run unsandboxed in most sessions; sandboxed in background sessions under strict mode or with `CLAUDE_CODE_SUBPROCESS_ENV_SCRUB` on Linux. | `!` prompt | sandboxing |
| `failIfUnavailable` | Exit at startup if sandbox unsupported or dependencies missing; later failures refuse commands with `Sandbox is required …` messages. Default is silent unsandboxed fallback. | `sandbox.failIfUnavailable: true` | sandboxing |
| Weakening keys | `enableWeakerNestedSandbox` (containers), `enableWeakerNetworkIsolation`, `allowAppleEvents` (macOS), `allowNestedUserNamespaces` (Linux, v2.1.305), `ignoreViolations`, `bwrapPath` (managed). | `sandbox.*` | sandboxing |
| Managed locks | `allowManagedReadPathsOnly`, `allowManagedDomainsOnly`; admin-required sandbox ignores repository settings that loosen it (v2.1.285). | managed settings | sandboxing |
| One-session sandbox | Starts a sandboxed session without writing settings. | `claude --settings '{"sandbox": {"enabled": true, "allowUnsandboxedCommands": false}}'` | sandboxing |
| What is not sandboxed | Built-in file and web tools (Read, Edit, Write, WebFetch, WebSearch), hooks, local MCP servers, plugin monitors, LSP servers, status line command, `apiKeyHelper`, mods. | n/a | sandboxing |
| Permission-rule merge | `Edit` allow rules grant sandbox write; `Read`/`Edit` deny rules block; `WebFetch(domain:...)` rules feed domain lists (wildcards only leading `*.` or bare `*`). | permission rules | sandboxing |
| Verify sandbox | Ask Claude to run `touch ~/sandbox-probe` (fails `Operation not permitted` / `Read-only file system`) and `curl --noproxy '*' https://example.com` (fails `Could not resolve host`). | n/a | sandboxing |
| Ubuntu AppArmor | Message `Ubuntu's AppArmor restriction on user namespaces stops bubblewrap here`; fix with AppArmor profile or sysctl. | `/etc/apparmor.d/bwrap`; `sysctl kernel.apparmor_restrict_unprivileged_userns=0` | sandboxing |
| Leftover placeholders | Linux 0-byte read-only files at `.claude` settings paths can stop "Yes, and don't ask again" saving; doctor lists them. | `claude doctor` | sandboxing |
| Clipboard workaround | `pbcopy`/`xclip`/`wl-copy` may fail in sandbox; `/copy` writes from the Claude Code process. | `/copy` | sandboxing |
| Scope notes | Subagents use the parent's sandbox configuration; background sessions use their own settings; computer use is not sandboxed. | n/a | sandboxing |

## 9. Output styles - Verified 2026-12-01 against output-styles

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / file path) | Doc slug |
|---|---|---|---|
| Output style (concept) | Instruction set fixing Claude's role, tone, response format for every response in a session. Instruction only, not enforced. Four built-ins besides Default. | `outputStyle` setting; `/output-style`; `/config` | output-styles |
| Default style | No style selected; no style instructions added; standard software-engineering system prompt. Listed as `default` in `/output-style` list. | `/output-style default` | output-styles |
| Proactive style | Starts implementing at once, assumes on routine decisions, no plan mode unless asked. Still checks in chat before destructive/shared-system actions. Does not change permission mode. | `/output-style proactive`; `"outputStyle": "Proactive"` | output-styles |
| Concise style | First sentence states result/answer; no lead-in, narration, recap; simple question answered in 1-3 sentences. Full length kept for requested detail and safety content. | `/output-style concise`; `"outputStyle": "Concise"` | output-styles |
| Explanatory style | Default behaviour plus short blocks labelled `Insight` (2-3 points) before/after code. Rendered as `★ Insight ───…` block with closing rule line. | `/output-style explanatory`; `"outputStyle": "Explanatory"` | output-styles |
| Learning style | Insight blocks plus leaves design-decision code for user: writes `TODO(human)` comment, sends `● Learn by Doing` request with `Context:`, `Your Task:`, `Guidance:`; then stops and waits. | `/output-style learning`; `"outputStyle": "Learning"` | output-styles |
| `/output-style` command | With argument switches style (case ignored). Without argument lists pickable styles and marks current. Works in non-interactive mode, Agent SDK, Remote Control (built-ins only). Requires v2.1.269. | `/output-style [style]` | output-styles |
| `/config` Output style menu | Terminal menu entry **Output style** opens a style picker; picker shows style `name` and `description`. | `/config` then **Output style** | output-styles |
| VS Code Output styles menu | Command menu `/` entry **Output styles** picks a style incl. custom (requires v2.1.257); can also create a style file (requires v2.1.261). | VS Code prompt box `/` | output-styles |
| Desktop app | No menu; set `outputStyle` in a settings file. `/config` there opens **Settings > Code** or **Settings > Claude Code**. | `outputStyle` in `.claude/settings.local.json` | output-styles |
| Where choice is saved | Command and both menus save to local project level. | `.claude/settings.local.json` | output-styles |
| `outputStyle` setting | Case-sensitive style name. Non-matching value (e.g. `explanatory`) silently gives Default. User-level default overridden by project settings files. | `outputStyle` in `~/.claude/settings.json` or project settings | output-styles |
| Mid-session switch | New style applies from next message. Before v2.1.251 it applied only after `/clear` or a new session. | `/output-style`, `/config` | output-styles |
| Custom style file | Markdown file: YAML frontmatter then instructions. File name is style name unless `name` set. Terminal reads style files at startup; restart after create/edit. | `~/.claude/output-styles/*.md`; `.claude/output-styles/*.md`; managed settings dir `.claude/output-styles` | output-styles |
| Nested project styles | Loads every `.claude/output-styles/` from working directory up to repo root; same name: closest to working directory wins. | `.claude/output-styles/` | output-styles |
| Plugin output styles | Plugins ship styles in an `output-styles/` directory. | plugin `output-styles/` | output-styles |
| Frontmatter `name` | Optional. Style name shown in `/config` picker. Default: file name. | frontmatter | output-styles |
| Frontmatter `description` | Optional. Shown in `/config` picker. | frontmatter | output-styles |
| Frontmatter `keep-coding-instructions` | `true` keeps built-in software-engineering instruction section (present only in full system prompt). Default `false`. No effect on shorter system prompt. | frontmatter; `CLAUDE_CODE_SIMPLE_SYSTEM_PROMPT=0` selects full prompt | output-styles |
| Frontmatter `force-for-plugin` | Plugin styles only. `true` applies style whenever plugin enabled, overriding `outputStyle`. Several plugins: first loaded wins. Default `false`. | frontmatter | output-styles |
| Frontmatter error handling | Misspelled field ignored without error. Unparseable YAML: style loads under file name with no fields. | `claude --debug` shows parse error | output-styles |
| Scope of a style | Applies to main conversation and forks. Other subagents run own system prompt, unaffected. Style instructions sent with every request. | n/a | output-styles |
| Alternative to styles | Appends to system prompt at startup without removing anything. | `--append-system-prompt` | output-styles |

## 10. Status line - Verified 2026-12-01 against statusline

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / file path) | Doc slug |
|---|---|---|---|
| Status line (concept) | Customisable bar at bottom running a shell command; JSON session data on stdin, stdout displayed. Own row above built-in footer badges, which stay. Runs locally, no API tokens. | `statusLine` setting | statusline |
| Hidden footer hints | With custom status line, some footer hints stop showing, e.g. `? for shortcuts` and `hold space to speak`. | `statusLine` | statusline |
| Footer link badges alternative | Clickable link badges in footer for IDs seen in conversation, no script. | `footerLinksRegexes` setting | statusline |
| `/statusline` command | Natural-language description; Claude Code generates a script in `~/.claude/` and updates settings; may ask file-edit permission. | `/statusline <description>` | statusline |
| Remove status line | Ask `/statusline` to delete/clear/remove, or delete `statusLine` field. | `/statusline delete`, `/statusline clear` | statusline |
| `statusLine.type` / `command` | `type` must be `"command"`; `command` is script path or inline shell command, run in a shell. User or project settings. | `{"statusLine": {"type": "command", "command": "~/.claude/statusline.sh"}}` in `~/.claude/settings.json` | statusline |
| `statusLine.padding` | Extra horizontal spacing in characters, added to built-in spacing. Default `0`. | `statusLine.padding` | statusline |
| `statusLine.refreshInterval` | Re-runs command every N seconds in addition to event updates. Minimum `1`. Unset means events only. | `statusLine.refreshInterval` | statusline |
| `statusLine.hideVimModeIndicator` | `true` suppresses built-in `-- INSERT --` text below the prompt. | `statusLine.hideVimModeIndicator` | statusline |
| Settings auto-reload | Settings reload automatically; script runs as soon as settings file is saved. | n/a | statusline |
| Update triggers | Session start/resume; new assistant message; `/compact` finishes; permission mode change; vim mode toggle; `command` changed; `refreshInterval` timer; rate-limit `resets_at` reached; prompt-cache `expires_at` reached. | n/a | statusline |
| Debounce and cancellation | Updates debounced at 300ms; `command` change skips debounce; in-flight script cancelled when a new update triggers. | n/a | statusline |
| Hidden during some UI | Temporarily hides during certain interactions, including help menu and permission prompts. | n/a | statusline |
| Multi-line output | Each printed line is a separate row. | `echo` twice | statusline |
| ANSI colours | ANSI escape codes such as `\033[32m` honoured if terminal supports them. | script output | statusline |
| OSC 8 links | Clickable text (Cmd+click macOS, Ctrl+click Windows/Linux) in terminals such as iTerm2, Kitty, WezTerm; not Terminal.app; SSH/tmux may strip. | OSC 8 sequences; `FORCE_HYPERLINK=1` | statusline |
| Terminal size for script | Width in `COLUMNS`, height in `LINES` env vars, updated each run. Keep lines 4 columns narrower (minus twice `padding`) to avoid `…` truncation. | `COLUMNS`, `LINES` | statusline |
| JSON: model | `model.id`, `model.display_name`. | stdin | statusline |
| JSON: directories | `cwd`, `workspace.current_dir` (same value), `workspace.project_dir`, `workspace.added_dirs`, `workspace.git_worktree` (linked worktrees only). | stdin | statusline |
| JSON: repo | `workspace.repo.host`, `.owner`, `.name` from `origin` remote; absent without git/origin. GitLab subgroup owner support since v2.1.260. | stdin | statusline |
| JSON: cost | `cost.total_cost_usd` (client-side estimate; resets on `/clear`), `cost.total_duration_ms`, `cost.total_api_duration_ms`, `cost.total_lines_added`, `cost.total_lines_removed`. | stdin | statusline |
| JSON: context window | `context_window.total_input_tokens`, `.total_output_tokens`, `.context_window_size`, `.used_percentage`, `.remaining_percentage` (may be `null` early), `.current_usage`. | stdin | statusline |
| JSON: `current_usage` | `input_tokens`, `output_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens`; `null` before first response or after `/compact`. `used_percentage` uses input tokens only. | stdin | statusline |
| JSON: flags | `exceeds_200k_tokens` (fixed threshold), `fast_mode`, `effort.level` (absent if model lacks effort), `thinking.enabled`. | stdin | statusline |
| JSON: rate limits | `rate_limits.five_hour.used_percentage`/`.resets_at`, `rate_limits.seven_day.*`; only Pro/Max/Ultra subscribers after first API response; windows independently absent. | stdin | statusline |
| JSON: spend limit | `rate_limits.spend_limit.used_percentage`, `.resets_at` (v2.1.251); `.used_usd`, `.limit_usd`, `.period` (`daily`/`weekly`/`monthly`; v2.1.284). Behind Claude apps gateway only. | stdin | statusline |
| JSON: prompt cache | `prompt_cache.warm`, `caching_observed`, `ttl` (`"5m"`/`"1h"`), `expires_at`, `requests`, `misses`, `expected_rebuilds`, `hit_ratio`, `cache_write_tokens`, `miss_recache_tokens`, `last_miss_at`, `recache_tokens_if_cold`. Requires v2.1.251. | stdin | statusline |
| JSON: cache miss cause | `prompt_cache.last_miss_cause` (`causes` e.g. `tools_changed`, `system_prompt_changed`, `ttl_expired_5m`, `likely_server_side`; `tools_added`, `tools_removed`, `system_char_delta`), `miss_causes`. Requires v2.1.260. | stdin | statusline |
| JSON: session | `session_id`, `session_name` (custom or AI title; absent otherwise), `prompt_id` (after first input), `transcript_path`, `version`. | stdin | statusline |
| JSON: style, vim, agent | `output_style.name`; `vim.mode` (`NORMAL`, `INSERT`, `VISUAL`, `VISUAL LINE`; only in vim mode); `agent.name` (with `--agent` or agent setting). | stdin | statusline |
| JSON: pull request | `pr.number`, `pr.url`, `pr.review_state` (`approved`, `pending`, `changes_requested`, `draft`), `pr.kind` (`mr` for GitLab; v2.1.234). Mirrors footer PR badge. | stdin | statusline |
| JSON: worktree | `worktree.name`, `.path`, `.branch`, `.original_cwd`, `.original_branch`; only in a worktree session. | stdin | statusline |
| Exit-code rule | Output shown only after script exits 0; non-zero or empty output blanks the status line; slow scripts delay updates. | n/a | statusline |
| Workspace trust | Status line stays blank until trust dialog accepted; debug log `Status line command skipped: workspace trust not accepted`. | `claude --debug` | statusline |
| Hook-related switches | `disableAllHooks: true` (non-managed) leaves only a managed `statusLine`; `allowManagedHooksOnly` silently removes custom status line. | `disableAllHooks`; `allowManagedHooksOnly` | statusline |
| Debugging | Debug mode logs script stderr every invocation and exit code on first invocation. | `claude --debug` | statusline |
| Notifications row | Outside fullscreen rendering notifications share the status-line row (right side); too-wide ones move to a row below; fullscreen gives them their own row. Verbose mode adds a token counter there. | n/a | statusline |
| Windows | Runs via Git Bash if installed, else PowerShell; use forward slashes in `command`; PowerShell script via `powershell -NoProfile -File …`. | `statusLine.command` | statusline |
| Mock test | Pipe sample JSON into the script to test outside Claude Code. | `echo '{…}' \| ./statusline.sh` | statusline |
| `/context` mismatch | `/context` adds an estimate for newer messages, so can read higher than status-line percentage. | `/context` | statusline |

## 11. Memory - Verified 2026-12-01 against memory

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / file path) | Doc slug |
|---|---|---|---|
| CLAUDE.md (concept) | Markdown instructions read at session start; delivered as a user message after the system prompt; context, not enforced. Target under 200 lines; file over 4 MiB skipped. | `CLAUDE.md` | memory |
| Managed policy CLAUDE.md | Organisation-wide file, loaded first; cannot be excluded by `claudeMdExcludes`. | macOS `/Library/Application Support/ClaudeCode/CLAUDE.md`; Linux/WSL `/etc/claude-code/CLAUDE.md`; Windows `C:\Program Files\ClaudeCode\CLAUDE.md` | memory |
| `claudeMd` managed key | Managed CLAUDE.md content inline in managed settings; ignored in user/project/local settings. | `claudeMd` in `managed-settings.json` | memory |
| User instructions | Personal preferences for all projects. | `~/.claude/CLAUDE.md` | memory |
| Project instructions | Team-shared file in either of two locations. | `./CLAUDE.md` or `./.claude/CLAUDE.md` | memory |
| Local instructions | Personal per-project file; add to `.gitignore`; appended after `CLAUDE.md` in the same directory. | `./CLAUDE.local.md` | memory |
| Load order | Managed, user, project, local; all concatenated. Directory tree ordered filesystem root down to working directory; closer files read last. | n/a | memory |
| Ancestor loading | `CLAUDE.md` and `CLAUDE.local.md` from working directory and every directory above load at launch. | n/a | memory |
| Subdirectory lazy loading | Files below working directory load when Claude reads/writes/edits a file there (incl. `cat`/`head` on one file); a `Loaded` line with path appears in terminal. | n/a | memory |
| On-demand size limit | On-demand files over 40,000 chars (200K window) or 200,000/150,000 chars (1M) are cut with a note to Read the rest. Since v2.1.309. | n/a | memory |
| HTML comments stripped | Block-level `<!-- … -->` comments removed before injection; kept inside code blocks and when read with Read tool. | `<!-- note -->` | memory |
| `@path` imports | Imports expand alongside the importing file; relative to that file; max depth four hops; skipped inside code spans/blocks; spaces need backslash; quoted paths not imported. | `@path/to/file`, `@~/.claude/x.md` | memory |
| External import approval dialog | First time a project memory file imports paths outside working directory, an approval dialog lists the files; declining disables them permanently. User-scope files exempt. | dialog at session start | memory |
| Additional-directory memory | `--add-dir` directories' memory files not loaded unless env var set; then loads `CLAUDE.md`, `.claude/CLAUDE.md`, `CLAUDE.local.md`, unscoped `.claude/rules/*.md`. | `CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD=1` | memory |
| `.claude/rules/` | Markdown rule files, discovered recursively; without `paths` load at launch with same priority as `.claude/CLAUDE.md`. Skipped if `project` excluded from `--setting-sources`. | `.claude/rules/*.md` | memory |
| Path-specific rules | Frontmatter `paths` (YAML list or comma string) scopes rule; loads when Read/Write/Edit (or read-like Bash) touches a matching file. `paths` is the only field read. | `---\npaths:\n  - "src/api/**/*.ts"\n---` | memory |
| Rule glob syntax | `**/*.ts`, `src/**/*`, `*.md` (anywhere), `/*.md` (base dir only), brace expansion; budget 1,000 expanded patterns and 4 MiB per rule. | `paths` | memory |
| Rule base directory | Project rules: directory containing the `.claude` folder. User rules: session's primary working directory. | n/a | memory |
| User-level rules | Apply to every project; loaded before project rules. | `~/.claude/rules/*.md` | memory |
| Symlinked rules | Symlinks supported; target outside working directory treated as external import needing approval; network paths not followed. | `ln -s … .claude/rules/shared` | memory |
| `claudeMdExcludes` | Skips specific CLAUDE.md/rules files by absolute-path glob; arrays merge across settings layers. | `claudeMdExcludes` in any settings file | memory |
| AGENTS.md default behaviour | Read only when no `CLAUDE.md`, `.claude/CLAUDE.md` or `CLAUDE.local.md` exists in working directory or above. Requires v2.1.277. | `AGENTS.md`, `.claude/AGENTS.md` | memory |
| AGENTS.md load notice | Interactive session shows a line such as `no CLAUDE.md found; AGENTS.md loaded: <path>` in the conversation. | n/a | memory |
| AGENTS.md not read | `AGENTS.local.md`, `AGENTS.override.md`, anything under `.agents/`. | n/a | memory |
| **Project instructions** setting | Values `claude-md-or-agents-md` (default), `claude-md-and-agents-md`, `claude-md`, `managed-only`. Applies from next message. | `/config` then **Project instructions**; `pluginConfigs["cc-plugin-agents-md@builtin"].options.instructionFiles` (user/`--settings`/managed only) | memory |
| AGENTS.md support unavailable | Setting missing from `/config` before v2.1.277, when the built-in plugin is disabled via `/plugin`, or sometimes first session after upgrade. | n/a | memory |
| AGENTS.md vs CLAUDE.md differences | For directly read `AGENTS.md`: `InstructionsLoaded` hooks do not fire; `--add-dir` copies not loaded; external imports load only if already approved. | n/a | memory |
| Share with other tools | `CLAUDE.md` containing `@AGENTS.md` import, or symlink (Edit/Write refuse writing through symlink). | `@AGENTS.md`; `ln -s AGENTS.md CLAUDE.md` | memory |
| `/init` | Generates starting CLAUDE.md from codebase analysis; suggests improvements if one exists; incorporates `.cursor/rules/`, `.cursorrules`, `.github/copilot-instructions.md`. | `/init` | memory |
| New init flow | Interactive multi-phase `/init`: asks which artifacts (CLAUDE.md, skills, hooks), explores with a subagent, follow-up questions, reviewable proposal. | `CLAUDE_CODE_NEW_INIT=1` | memory |
| `/import` | Brings another coding agent's configuration in: appends instruction files to matching `CLAUDE.md`, carries MCP servers, commands, subagents, skills. | `/import` | memory |
| `/memory` dialog | Lists CLAUDE.md, CLAUDE.local.md and other memory locations (incl. not-yet-existing user/project entries); auto memory toggle; option to open auto memory folder; selecting opens file in editor. | `/memory` | memory |
| `/context all` | Lists launch-loaded instruction files under **Memory files**; in fullscreen mode plain `/context` collapses that list. | `/context all` | memory |
| `/doctor prompt-audit` | Audits instruction files, rules, skills, commands, subagents, output styles for outdated/conflicting content; proposes edits. Requires v2.1.283. | `/doctor prompt-audit [path]` | memory |
| Auto memory (concept) | Claude-written notes of type `user`, `feedback`, `project`, `reference`; on by default in local sessions; machine-local, shared across worktrees of a repo. | `autoMemoryEnabled` | memory |
| Auto memory storage | `MEMORY.md` index plus one topic file per memory; excluded from `cleanupPeriodDays` sweep. | `~/.claude/projects/<project>/memory/`; `autoMemoryDirectory` (absolute or `~/`); `CLAUDE_CODE_PROJECT_DIR_NAME` (v2.1.234) | memory |
| `MEMORY.md` load limit | First 200 lines or 25KB load at session start; topic files read on demand; over-limit write returns an error asking for rewrite. | n/a | memory |
| Auto memory UI messages | Interface shows messages like "Saved 2 memories" or "Recalled 2 memories". | n/a | memory |
| Auto memory toggle | `/memory` toggle saves `autoMemoryEnabled` to user settings; in background/nested sessions reads `off · can't be turned on here; use a session started outside Claude Code`. | `/memory`; `autoMemoryEnabled: false`; `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` | memory |
| "Remember" requests | Asking Claude to remember something saves to auto memory; ask explicitly to add to CLAUDE.md. | natural language | memory |
| Size warnings | Over-length instruction file or combined total triggers a warning at startup and in `/status`; `Instruction file not loaded` notice possible. | `/status` | memory |
| Compaction | Project-root CLAUDE.md re-read from disk after `/compact`; nested files and path-scoped rules reload on demand. | `/compact` | memory |
| Related settings | Built-in commit/PR instructions and attribution text can be turned off/changed. | `includeGitInstructions`; `attribution` | memory |

## 12. Built-in tools - Verified 2026-12-01 against tools-reference

"Permission:" values below are the doc table's `Permission required` column (Manual mode, paths inside the working directory).

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / file path) | Doc slug |
|---|---|---|---|
| `Agent` | Spawns a subagent with own context window; with agent teams a call with `name` can launch a teammate; can launch a fork where fork mode is on. Permission: No. | tool name `Agent`; rule `Agent(Explore)` | tools-reference |
| `Artifact` | Publishes an HTML or Markdown file to claude.ai as a private interactive page. Needs Pro/Max/Ultra/Team/Enterprise plan and `/login`. Permission: Yes. | tool name `Artifact` | tools-reference |
| `AskUserQuestion` | Asks multiple-choice questions; answer by option, `Other` row or notes field; stays open until answered by default. Permission: No. | `askUserQuestionTimeout` (`60s`, `5m`, `10m`); `/config` row **Question auto-continue timeout** | tools-reference |
| `Bash` | Executes shell commands, each in a separate process. Permission: Yes (built-in read-only commands run without prompt). | rule `Bash(npm run *)` | tools-reference |
| `CronCreate` | Schedules a recurring or one-shot prompt within the current session. Permission: No. | tool name | tools-reference |
| `CronDelete` | Cancels a session-scoped scheduled task by ID. Permission: No. | tool name | tools-reference |
| `CronList` | Lists all session-scoped scheduled tasks. Permission: No. | tool name | tools-reference |
| `Edit` | Exact string replacement in a file (`old_string`, `new_string`, `replace_all`). Permission: Yes. | rule `Edit(/src/**)` | tools-reference |
| `EndConversation` | Ends the session after sustained abuse or confirmed user request; session then locks. Never prompts, cannot be denied while other tools remain. Permission: No. | n/a | tools-reference |
| `EnterPlanMode` | Switches to plan mode. Permission: No. | tool name | tools-reference |
| `EnterWorktree` | Creates an isolated git worktree and switches into it, or enters an existing one via `path`. Permission: Some worktrees (paths outside `.claude/worktrees/` prompt). | tool name | tools-reference |
| `ExitPlanMode` | Presents a plan for approval and exits plan mode. Permission: Yes. | tool name | tools-reference |
| `ExitWorktree` | Exits a worktree session back to original directory. Permission: Yes on v2.1.327+ when removing a worktree with work at risk or uncheckable. | tool name | tools-reference |
| `Glob` | Finds files by name pattern; sorted by mtime, capped at 100; ignores `.gitignore` by default. Absent by default on macOS, Linux, WSL. Permission: No. | `--tools`, `--allowedTools`; `CLAUDE_CODE_GLOB_NO_IGNORE=false` | tools-reference |
| `Grep` | Searches file contents (ripgrep regex); modes `files_with_matches`, `content`, `count`; respects `.gitignore`. Absent by default on macOS, Linux, WSL. Permission: No. | `--tools`, `--allowedTools` | tools-reference |
| `ListAgents` | Lists agents reachable with `SendMessage` (subagents, teammates, other sessions). Requires v2.1.224 and cross-session messaging. Permission: No. | `/list-agents` | tools-reference |
| `ListMcpResourcesTool` | Lists resources exposed by connected MCP servers (not MCP Apps UI resources). Permission: No. | tool name | tools-reference |
| `ListPlugins` | Lists plugins enabled for the claude.ai account. Cloud session or desktop app only. Permission: No. | tool name | tools-reference |
| `ListSkills` | Lists skills enabled for the claude.ai account. Same sessions as `ListPlugins`. Permission: No. | tool name | tools-reference |
| `LSP` | Language-server code intelligence; reports type errors after edits; inactive until a code intelligence plugin is installed. Permission: No. | plugin install | tools-reference |
| `Monitor` | Runs a background command and feeds each output line to Claude, or opens a WebSocket. Deadline 5 min default, 30 max. Permission: Yes. | Bash rules apply; `ws` input | tools-reference |
| `NotebookEdit` | Modifies Jupyter cells by `cell_id`; modes `replace`, `insert`, `delete`. Permission: Yes. | rule `Edit(notebooks/**)` | tools-reference |
| `PowerShell` | Executes PowerShell commands natively (preview). Auto on Windows without Git Bash; opt-in on Linux, macOS, WSL. Permission: Yes. | `CLAUDE_CODE_USE_POWERSHELL_TOOL=1` | tools-reference |
| `propose_skills` | Shows a card of proposed skills to review and save to claude.ai account. Some cloud sessions. Permission: No. | tool name | tools-reference |
| `PushNotification` | Sends a desktop notification; phone push with Remote Control or cloud session. Permission: No. | tool name | tools-reference |
| `Read` | Reads files with line numbers; images, PDFs, notebooks supported; not directories. Permission: No. | rule `Read(~/secrets/**)` | tools-reference |
| `ReadMcpResourceTool` | Reads a specific MCP resource by URI. Permission: No. | tool name | tools-reference |
| `RemoteTrigger` | Creates, updates, runs, lists cloud scheduled tasks on claude.ai. Permission: Some actions (create/change/run on v2.1.317+). | `/schedule` | tools-reference |
| `REPL` | Runs JavaScript Claude writes in Code Mode. Only when Code Mode is on. Permission: No. | Code Mode | tools-reference |
| `ReportFindings` | Reports code-review findings as a structured list rendered by Claude Code; optional `category` slug. Permission: No. | tool name | tools-reference |
| `ScheduleWakeup` | Reschedules next iteration of a self-paced `/loop` (1 minute to 1 hour) or stops it. Permission: No. | `/loop` | tools-reference |
| `SearchPlugins` | Searches the claude.ai plugin catalog. Same sessions as `ListPlugins`. Permission: No. | tool name | tools-reference |
| `SearchSkills` | Searches claude.ai skills. Same sessions as `ListPlugins`. Permission: No. | tool name | tools-reference |
| `SendFeedback` | Drafts a feedback report and queues it locally for review; nothing sent until user sends. Requires v2.1.238. Permission: No. | `/feedback`; `~/.claude/feedback/drafts/` | tools-reference |
| `SendMessage` | Sends a message to a teammate, a resumed subagent, or another session; optional `summary` preview (cut at 200 chars). Permission: No. | tool name | tools-reference |
| `SendUserFile` | Sends files to the user's device with optional caption; `display` `render` or `attach`. Remote Control or cloud session. Permission: No. | tool name | tools-reference |
| `ShareOnboardingGuide` | Uploads `ONBOARDING.md` and returns a share link. Team/Enterprise subscribers. Permission: No. | `/team-onboarding` | tools-reference |
| `Skill` | Executes a skill within the main conversation. Permission: Some skills (those setting `allowed-tools`, `disallowed-tools`, `hooks`, or MCP skills). | rule `Skill(deploy *)` | tools-reference |
| `SubagentHandback` | Delivers a subagent's final report; only in auto mode, non-fork local subagents; classifier reviews report. Requires v2.1.271. Permission: No. | n/a | tools-reference |
| `SuggestPluginInstall` | Shows a card of suggested plugins. Same sessions as `ListPlugins`. Permission: No. | tool name | tools-reference |
| `SuggestSkills` | Shows a card of claude.ai skills to add. Same sessions as `ListPlugins`. Permission: No. | tool name | tools-reference |
| `TaskCreate` | Creates a task in the task list. Default only on listed older models. Permission: No. | `CLAUDE_CODE_ENABLE_TODO_TOOLS=1`; `--allowedTools TaskCreate` | tools-reference |
| `TaskGet` | Retrieves full details for a task. Same availability as `TaskCreate`. Permission: No. | tool name | tools-reference |
| `TaskList` | Lists all tasks with status. Same availability. Permission: No. | tool name | tools-reference |
| `TaskOutput` | Removed in v2.1.277; background output now read with `Read`. Permission: No. | n/a | tools-reference |
| `TaskStop` | Stops a running background task, teammate or named background agent by ID/name. Transcript label is `Stop Task`. Permission: No. | tool name | tools-reference, permissions |
| `TaskUpdate` | Updates task status, dependencies, details, or deletes tasks. Same availability. Permission: No. | tool name | tools-reference |
| `TodoWrite` | Session task checklist; disabled by default in favour of Task tools. Permission: No. | `CLAUDE_CODE_ENABLE_TASKS=0` | tools-reference |
| `ToolSearch` | Searches for and loads deferred tools when tool search is enabled. Permission: No. | tool name | tools-reference |
| `WaitForMcpServers` | Waits for MCP servers still connecting; appears only when tool search is disabled. Permission: No. | tool name | tools-reference |
| `WebFetch` | Fetches a URL; a separate model call answers Claude's question about the page. Permission: Yes. | rule `WebFetch(domain:example.com)` | tools-reference |
| `WebSearch` | Runs queries on Anthropic's web search backend; returns titles and URLs. Permission: Yes. | rule `WebSearch` (no specifier) | tools-reference |
| `Workflow` | Runs a dynamic workflow script orchestrating many subagents in background. Permission: Yes. | tool name | tools-reference |
| `Write` | Creates or overwrites a file with full content. Permission: Yes. | rule `Edit(...)` path format | tools-reference |
| Advisor tool | Server tool run by the API; no name usable in rules or matchers. | n/a | tools-reference |
| Where tool names are used | `permissions.allow`/`deny`, `/permissions`, `--allowedTools`, `--disallowedTools`, SDK options, skill `allowed-tools`; hook `matcher` uses bare names. | settings / flags | tools-reference |
| Shared rule formats | `Bash(...)` covers Bash and Monitor; `Read(...)` covers Read, Grep, Glob, LSP; `Edit(...)` covers Edit, Write, NotebookEdit and grants read on same path. | rules | tools-reference |
| Subagent tool resolution | `tools` only: listed tools; `disallowedTools` only: all but listed; both: disallowed wins; neither: inherit all tools available to subagents. | subagent frontmatter | tools-reference |
| Subagent permission prompts | Foreground: same prompts as main conversation. Background: prompt surfaces in main session naming the subagent; Esc denies that one call without stopping it. | Esc | tools-reference |
| AskUserQuestion timeout | After timeout dialog closes, submits selected options; countdown shown for last 20 seconds; any key restarts timer; no countdown while terminal reports focus. | `askUserQuestionTimeout` | tools-reference |
| Bash cwd persistence | `cd` persists only from a foreground command exiting 0 that ends inside project/additional directories; otherwise `Shell cwd was reset to <dir>`. Subagents never carry over. | `CLAUDE_BASH_MAINTAIN_PROJECT_WORKING_DIR=1` | tools-reference |
| Bash environment | Env vars do not persist between commands; shell sources `~/.zshrc` or `~/.bashrc` for aliases/functions. | `CLAUDE_ENV_FILE`; SessionStart hook | tools-reference |
| Bash timeouts | Default 2 minutes, ceiling 10 minutes; Claude passes `timeout` per call. | `BASH_DEFAULT_TIMEOUT_MS`; `BASH_MAX_TIMEOUT_MS` | tools-reference |
| Bash output limits | Valid result inline to about 30,000 chars, else file path plus 2,000-char preview; failure inline to about 10,000 chars with head-and-tail excerpt. Output over 5 GB kills command. | `BASH_MAX_OUTPUT_LENGTH` (max 150,000); `bashOutputMaxChars` (max 128,000; v2.1.261) | tools-reference |
| Benign exit 1 | Exit 1 treated as valid for `grep`, `rg`, `egrep`, `fgrep`, `find`, `diff`, `test`, `[`, `git diff`, `git grep`. | n/a | tools-reference |
| Background commands | `run_in_background: true` starts a background task; list and stop them from the tasks view. | `/tasks` | tools-reference |
| Background time limit | Unattended sessions only (`-p`, SDK, CI, cloud): 30 minutes default (10 for text-prompt `-p`), max 2 hours. Notice `Background command "<description>" was stopped after reaching its background time limit`. Requires v2.1.285. | env vars above | tools-reference |
| Auto-backgrounding | Foreground command reaching timeout moves to background (unless it starts with `sleep`): `Command did not complete within its 120s timeout and was moved to the background`. | `CLAUDE_CODE_DISABLE_BACKGROUND_TASKS=1` or bare mode disables | tools-reference |
| Tool memory cap (Linux/WSL) | Caps memory of Bash, PowerShell, Monitor commands via a memory cgroup (v2.1.233); other kinds `mcp`, `lsp`, `hooks`, `plugin`, `helper`, `agent` configurable (v2.1.246). | `CLAUDE_CODE_TOOL_MEMORY_LIMIT=4G`; `CLAUDE_CODE_TOOL_MEMORY_CGROUP_EXCLUDE` | tools-reference |
| Edit checks | Read-before-edit (always on Opus 4.6, Haiku 4.5 and older), exact match, uniqueness. Bash views (`cat`, `head`, `grep`, etc. on one file) count as reads. | n/a | tools-reference |
| Perforce mode | Edit/Write/NotebookEdit refuse read-only files and tell Claude to run `p4 edit`. | `CLAUDE_CODE_PERFORCE_MODE=1` | tools-reference |
| Non-UTF-8 files | Edit and NotebookEdit refuse files that are not valid UTF-8 (Edit allows UTF-16 LE with BOM); Write may replace, saving UTF-8. | n/a | tools-reference |
| EndConversation lock | After end: `Claude ended this conversation. Start a new session (or /clear) to continue.`; only `/clear`, `/resume`, `/help`, `/exit`, `/feedback` run. Interactive terminal only, newer models. | n/a | tools-reference |
| Glob/Grep restoration | On macOS/Linux/WSL they return when named in `--tools`/`--allowedTools`, when Bash is removed, or for a subagent listing them without Bash. Otherwise embedded `bfs`/`ugrep` via Bash. | `--tools`; `--allowedTools`; `--restricted` | tools-reference |
| Monitor WebSocket | `ws` input (`url`, `protocols`); binary frames shown as placeholder; messages over 1 MiB end watch; private/metadata addresses denied; prompt without `Monitor` allow rule. | `Monitor`; `CLAUDE_CODE_PROXY_RESOLVES_HOSTS=1` | tools-reference |
| Monitor vs Bash rules | Whole-`Bash` deny removes Monitor: `Permission to use Monitor has been denied: it runs code as Bash does, and a rule denies Bash.` Ask rule forces approval (v2.1.319). | rules | tools-reference |
| PowerShell shell selection | Routes `!` commands, single hooks, or skill injections through PowerShell. | `"defaultShell": "powershell"`; hook `"shell": "powershell"`; skill `shell: powershell` | tools-reference |
| PowerShell details | Spawned with `-ExecutionPolicy Bypass` at process scope; Bash deny rules on Windows with Git Bash also turn PowerShell off; profiles not loaded; no sandboxing on Windows. | `CLAUDE_CODE_POWERSHELL_RESPECT_EXECUTION_POLICY=1` | tools-reference |
| Read limits | One call returns at most 25,000 tokens; whole file over 256 KB refused; `PARTIAL view` notice; `allow_large: true` (v2.1.296). Images over 128 MB refused; PDFs over 10 pages need `pages` (max 20) and `pdftoppm`. | `CLAUDE_CODE_FILE_READ_MAX_OUTPUT_TOKENS` | tools-reference |
| Read refusals | Binary extensions such as `.xlsx`, `.parquet`, `.heic`, `.zip` refused; `@`-mentioning such a file gives Claude the path only. | n/a | tools-reference |
| Feedback draft card | Card above prompt with draft title: `1` review, `2` twice send, `0` dismiss; `✓ Sent` on send; max three cards per session, then footer count. | keys `1`, `2`, `0`; `/feedback`; `w` for standard dialog | tools-reference |
| Feedback draft settings | **Claude-drafted feedback** in `/config` (`off`, `quiet`); queue holds 10 drafts, expiry 30 days; `/exit` asks about unsent drafts. | `feedbackDrafts`; `CLAUDE_CODE_SEND_FEEDBACK=0`; `DISABLE_FEEDBACK_COMMAND=1` | tools-reference |
| Task tool availability | Task tools default only on Opus 4.7, Sonnet 4.6, Haiku 4.5 and earlier; opt in elsewhere; always in background and cloud sessions. Applies from v2.1.268. | `CLAUDE_CODE_ENABLE_TODO_TOOLS=1`; `--allowedTools`; `--tools` | tools-reference |
| WebFetch prompts | Auto mode: classifier reviews, no prompt (except `ask` rules). Manual/`acceptEdits`: prompt with **Yes, and don't ask again for `<domain>`**. Preapproved documentation domains skip the prompt. | `/permissions` | tools-reference |
| **Recently blocked** tab | In `/permissions`, classifier-blocked fetches can be approved under this tab so Claude can retry. | `/permissions` | tools-reference |
| WebFetch behaviour | Refuses `localhost` and dotless hosts; cross-host redirect returns new URL only; 5-minute download limit; 15-minute cache; reads first 100,000 chars. `Ctrl+O` shows question and answer. | `CLAUDE_CODE_WEBFETCH_DEADLINE_MS`; `CLAUDE_CODE_WEBFETCH_CACHE_TTL_MS`; `CLAUDE_CODE_DISABLE_WEB_FETCH=1`; `skipWebFetchPreflight` | tools-reference |
| `web-fetch` subagent | Built-in subagent reading pages for Claude (claude.ai login, v2.1.287); terminal prompt title `Fetch · from the web-fetch agent`; runs on `haiku` alias model. | deny `Agent(web-fetch)` to turn off | tools-reference |
| WebFetch identification | `User-Agent` begins `Claude-User`; `Accept` prefers Markdown. | n/a | tools-reference |
| WebSearch limits | Up to eight backend searches per call; `allowed_domains` or `blocked_domains`; 200 calls per interactive session, refilling about 100 per hour (v2.1.290); `/clear` resets. | `CLAUDE_CODE_MAX_WEB_SEARCHES_PER_SESSION`; `CLAUDE_CODE_WEB_SEARCH_REFILLS_PER_HOUR` | tools-reference |
| `/status` WebFetch lines | `Organization configuration` listing `HIPAA` or `Organization policy` naming web fetch explain an unavailable WebFetch. | `/status` | tools-reference |
| Check available tools | Ask Claude "What tools do you have access to?"; exact MCP tool names via `/mcp`. | `/mcp` | tools-reference |

## 13. Permissions rule system - Verified 2026-12-01 against permissions

| Feature | What it does (<= 30 words, precise) | How invoked (key / slash command / CLI flag / setting key / file path) | Doc slug |
|---|---|---|---|
| Tiered approval (Manual mode) | Read-only tools: no prompt inside working/additional directories. Bash: prompt except built-in read-only commands. File modification, WebFetch (except preapproved doc domains), WebSearch: prompt. | n/a | permissions |
| Bash permission prompt | Titled `Bash command`; shows description, command, `This command requires approval`, `Do you want to proceed?`; footer keys Esc to cancel, Tab to amend. | prompt | permissions |
| Prompt options | `Yes`; `Yes, and don't ask again for: npm test *`; `Yes, and switch to auto mode` (not on every prompt); `No`. Some prompts offer only one-time approval. | prompt | permissions |
| "Don't ask again" persistence | Bash: permanent per repository and command; WebFetch: per repository and domain; WebSearch: per repository; file modification: until session end (not saved). | saved to `.claude/settings.local.json` at git repo root (main checkout for worktrees) | permissions |
| Comment on answer | On **Yes** or **No**, `Tab` opens a comment field (Bash, PowerShell, file, MCP prompts; not WebFetch/browser). `Enter` submits; `Tab` closes; `Shift+Tab` closes on file prompts (v2.1.235). | `Tab`, `Enter`, `Shift+Tab` | permissions |
| Comment delivery | **Yes**: action runs, comment sent after result. **No**: comment sent as denial reason and Claude continues; **No** without comment stops the turn (main conversation). | prompt | permissions |
| `/permissions` dialog | Lists all permission rules and the settings file each comes from; usable while Claude works; changes apply from next tool call (v2.1.234). Doc names only the **Auto mode** tab explicitly. | `/permissions` | permissions |
| **Auto mode** tab | Shows auto mode classifier rules when auto mode is available to the session. Other tab names are not stated in this doc. | `/permissions` | permissions |
| Rule types | **Allow**: no manual approval. **Ask**: prompt. **Deny**: prevent. | `permissions.allow`, `permissions.ask`, `permissions.deny` | permissions |
| Evaluation order | Deny, then ask, then allow; first match wins; specificity irrelevant; allow cannot carve exception from deny or ask. | n/a | permissions |
| Bare-tool deny | Bare name like `Bash` (or `Bash(*)`) removes tool from Claude's context; scoped rule keeps tool and blocks matching calls. `EndConversation` cannot be removed while other tools remain. | `"deny": ["Bash"]` | permissions |
| Permission modes table | `default` (labelled Manual; alias `manual`), `acceptEdits`, `plan`, `auto`, `dontAsk`, `bypassPermissions`. | `defaultMode` setting | permissions |
| Mode locks | Prevent bypass or auto mode; value `"disable"`; work from any scope. | `permissions.disableBypassPermissionsMode`; `permissions.disableAutoMode` | permissions |
| Deny instead of prompting | Denies calls that would wait on a prompt, in whatever mode; user or managed settings. | `permissions.denyInsteadOfPrompting: true` | permissions |
| Rule format | `Tool` or `Tool(specifier)`. Canonical tool names only; transcript labels (e.g. `Stop Task` for `TaskStop`) do not match; startup warning for unknown deny/ask names. | settings arrays | permissions |
| File-tool `(*)` allow | `Edit(*)`, `Write(*)`, `NotebookEdit(*)` pre-approve only in working directories (v2.1.317); bare name also covers outside. Warning `adds nothing to Read's default` for `Read(*)`. | `Edit(*)` vs `Edit` | permissions |
| Parameter rules | Deny/ask only: `Tool(param:value)` on a top-level scalar input; `*` wildcard; one parameter per rule; primary content fields not matchable. | `Agent(model:opus)`, `Agent(isolation:worktree)`, `Bash(run_in_background:true)` | permissions |
| MCP parameter rules | `mcp__` rules with parentheses are skipped in settings files (listed in invalid-settings dialog and `claude doctor`); use CLI flag. | `--disallowedTools` | permissions |
| Inspect tool parameters | Shows `tool_use` blocks with input names and values. | `claude -p "…" --output-format stream-json --verbose` | permissions |
| Bash wildcards | `*` matches any text incl. spaces, any position; trailing ` *` also matches bare command; space before `*` significant; `:*` suffix equals trailing ` *`. Startup warning for `*` before subcommand. | `Bash(npm run *)`, `Bash(ls:*)` | permissions |
| Tool-name globs | Deny/ask accept globs on tool name (`"*"`, `"mcp__*"`). Allow accepts globs only after literal `mcp__<server>__` prefix. | `"deny": ["mcp__*"]`; `mcp__github__get_*` | permissions |
| Bash compound commands | Separators `&&`, `\|\|`, `;`, `\|`, `\|&`, `&`, newlines; every subcommand must be allowed; deny/ask match any subcommand incl. subshells. Up to 5 rules saved per compound approval. | n/a | permissions |
| Bash wrappers stripped | `timeout`, `time`, `nice`, `nohup`, `stdbuf`, `command`, `builtin`, `noglob`, bare `xargs`, known-safe env assignments. Not `direnv exec`, `devbox run`, `mise exec`, `npx`, `docker exec`. | n/a | permissions |
| Exec wrappers and `find` actions | Prefix rules cannot auto-approve `watch`, `setsid`, `ionice`, `flock`, or `find` with `-exec`, `-delete`, `-fprint`, `-files0-from`; exact-match rule needed. | `Bash(find build -type f -delete)` | permissions |
| Bash rule limits | Rule matches command text only; path or `sh -c` forms escape deny/ask. Not a security boundary. | sandboxing or PreToolUse hook | permissions |
| Read-only command set | `ls`, `cat`, `echo`, `pwd`, `head`, `tail`, `grep`, `find`, `wc`, `which`, `diff`, `stat`, `du`, `cd`, read-only `git` run without prompt in every mode; not configurable. Listed exceptions still prompt. | add `ask`/`deny` rule to override | permissions |
| Redirection checks | Output redirect and `tee` targets checked against `Edit` rules (tee since v2.1.269); input redirect against `Read` rules (v2.1.257); `/dev/null`, fd forms, here-docs unchecked. | n/a | permissions |
| PowerShell rules | Same shape as Bash; aliases canonicalised (`gci`, `ls`, `dir`); case-insensitive; AST-split compound commands. | `PowerShell(Get-ChildItem *)` | permissions |
| Read/Edit rule coverage | `Edit` rules cover all file-editing tools; `Read` deny best-effort on Grep, Glob, `@file` mentions, IDE context, pasted image paths, directory listings (v2.1.290); `Read` deny also blocks Edit/Write. | `Read(./.env)`, `Read(./secrets/**)` | permissions |
| `.claudeignore` | Has no effect; move entries into `Read` deny rules. | n/a | permissions |
| Non-matching path rules | `Write(path)`, `NotebookEdit(path)`, `MultiEdit(path)`, `Glob(path)`, `Grep(path)` accepted but never matched; use `Edit(path)` / `Read(path)`. | n/a | permissions |
| Path pattern anchors | gitignore syntax: `//path` filesystem root; `~/path` home; `/path` relative to settings source; `path` or `./path` relative to current directory. | `Read(//Users/alice/secrets/**)`, `Edit(/src/**/*.ts)` | permissions |
| `/path` anchor per source | Project and local settings, CLI flags, session rules: primary working directory. User settings: `~/.claude/`. `--settings <file>`: that file's directory. | n/a | permissions |
| Pattern depth | Bare filename matches any depth. Single-segment `src/**`: allow matches only `<cwd>/src`, deny/ask match any depth. | `Edit(**/src/**)` | permissions |
| `!` negation | Deny/ask pattern starting `!` carves out of earlier relative rules in the same source only; cannot reopen inside a wholly blocked directory. | `Read(*.env)` then `Read(!sample.env)` | permissions |
| Windows paths | Normalised to POSIX form (`C:\Users\alice` becomes `/c/Users/alice`). | `//c/**/.env`, `//**/.env` | permissions |
| Symlink rules | Allow requires both requested path and target to match; deny matches either. Edit/Write refuse writing to a symlink itself. | n/a | permissions |
| Unexaminable `@` mention | Line `Referenced <path> (not read: could not be examined)` replaces the file. | `@path` | permissions |
| Network path reads | UNC or `/net` reads always prompt (v2.1.292): allow rules, hooks, auto mode do not skip; `dontAsk` denies. | map drive and `--add-dir Z:\` | permissions |
| WebFetch rules | `domain:` prefix matches hostname; case-insensitive; `*.example.com` any-depth subdomains; other wildcards stay within one label (v2.1.172). | `WebFetch(domain:example.com)` | permissions |
| Bare `WebFetch` vs `domain:*` | Bare allow/deny affects tool only; `domain:` form also feeds sandbox allowed/denied domain list. Artifact tool reads follow only `domain:` rules for `claude.ai`. | `"allow": ["WebFetch"]` | permissions |
| MCP rules | `mcp__<server>` or `mcp__<server>__*` whole server; `mcp__<server>__<tool>` one tool; special characters become `_`; plugin form `mcp__plugin_<plugin>_<server>__*`; connectors `mcp__claude_ai_<server>__<tool>`. | settings arrays | permissions |
| Organisation `ask` on connector tool | Allow rules ineffective; prompts even in `auto`/`bypassPermissions`; denied in `dontAsk` or unattended `-p`. | n/a | permissions |
| Cowork tools | Whole-tool `Bash`/`WebFetch` deny also applies to `mcp__workspace__bash`/`mcp__workspace__web_fetch`; message `Permission to use mcp__workspace__bash has been denied.` | n/a | permissions |
| Agent rules | `Agent(Explore)`, `Agent(Plan)`, `Agent(my-custom-agent)` in deny disable specific subagents. | `permissions.deny`; `--disallowedTools` | permissions |
| `Cd` rules | Control `/cd` targets (not a model tool). Bare deny disables `/cd`; any allow rule switches to allowlist; `*` one segment, `**` across. | `Cd(~/code/*)`, `Cd(~/code/**)` | permissions |
| Hooks vs rules | PreToolUse hooks run before prompt; deny/ask rules still apply after hook `"allow"`; hook exit 2 blocks before rules, beating allow rules. | PreToolUse hook | permissions |
| Mods vs rules | Mod `tool.check` answers after PreToolUse; with built-in guard (managed settings, `managed-mcp.json`, or Team/Enterprise login) deny/ask/hook outcomes hold; otherwise mod may override some. | n/a | permissions |
| Plan mode hook approvals | Hook `"allow"` has no effect on non-read-only calls except `ExitPlanMode`; `updatedInput` still applied. | n/a | permissions |
| Working directories | Launch directory is primary; extend at startup, in session, or persistently. Unfamiliar added folder triggers trust prompt (v2.1.326). | `--add-dir <path>`; `/add-dir`; `additionalDirectories` setting | permissions |
| Block outside working directories | File tools refuse reads / writes outside working directories in every mode incl. bypass (writes key v2.1.314). | `permissions.blockReadsOutsideWorkingDirectories`; `permissions.blockWritesOutsideWorkingDirectories` | permissions |
| `/cd` | Moves primary working directory, keeps conversation, loads new `CLAUDE.md`, project settings, hooks, `.mcp.json`, plugins, skills, subagents, `env` (v2.1.246); trust prompt lists what settings would activate. | `/cd <path>` | permissions |
| `--add-dir` configuration exceptions | Loads skills (live reload), commands, subagents, `enabledPlugins`/`extraKnownMarketplaces`; memory files only with env var. Settings-key directories grant file access only. | `--add-dir`; `/add-dir` | permissions |
| Config discovery roots | Output styles: cwd and parents, `~/.claude/`, managed. Hooks/settings: cwd `.claude/` only (no parent fallback). `settings.local.json`: git repo root. | n/a | permissions |
| Sandboxing interaction | With sandbox and auto-allow, sandboxed Bash runs without prompt even with bare `Bash` ask rule; content-scoped ask rules still prompt; skipped in plan mode. | `sandbox.autoAllowBashIfSandboxed` | permissions |
| Managed settings | Cannot be overridden by user/project settings (few exceptions); one key makes managed rules the only source. | `allowManagedPermissionRulesOnly` | permissions |
| Settings precedence | Rules from all levels and CLI args combine; a deny at any level cannot be allowed elsewhere. | `--allowedTools`; `--disallowedTools` | permissions |
| Workspace trust and allow rules | Project `permissions.allow` and `additionalDirectories` apply only after trust dialog, which lists them; deny/ask unaffected. Not shown in `claude -p`/SDK. | trust dialog; VS Code `Trust this folder in Claude Code?` | permissions |
| Trust storage | Keyed on git repo root (main checkout for worktrees) or start directory; home directory trust is session-only. Manual key available. | `projects["<path>"].hasTrustDialogAccepted` in `~/.claude.json` | permissions |
| Local settings needing trust | `.claude/settings.local.json` tracked in git, or symlinked `.claude`, is treated as repository-supplied until trusted. | n/a | permissions |
| Before-trust behaviour | Hooks, `env`, helpers, skill hooks/`allowed-tools` are used; allow rules, subagent frontmatter hooks, inline `mcpServers`, `headersHelper` are not; `-p` connects `.mcp.json` servers without asking. | `--setting-sources user`; `--bare`; `--settings '{"disableAllHooks": true}'`; `disabledMcpjsonServers` | permissions |
| Background session trust | `claude --bg` in untrusted directory shows trust dialog first; without a terminal exits with `Workspace not trusted`. | `claude --bg` | permissions |

## 14. Permission modes - Verified 2026-12-01 against permission-modes

Added during verification (this page was not covered by the earlier digest). Doc slugs read: `permission-modes` (sections: Available modes, Which mode a session starts in, Switch permission modes, plan mode, auto mode fallbacks, Protected paths, Critical paths).

| Feature | What it does | How invoked | Doc slug |
|---|---|---|---|
| Modes | `default` (UI label Manual; CLI also accepts alias `manual`), `acceptEdits` (reads, edits, `mkdir`/`touch`/`mv`/`cp`), `plan` (reads only), `auto` (everything with background classifier), `dontAsk` (pre-approved tools only; anything that would prompt is denied), `bypassPermissions` (everything). | `--permission-mode <mode>`; `permissions.defaultMode` | permission-modes |
| Starting mode resolution | 1 `--permission-mode` or `--dangerously-skip-permissions`; 2 `permissions.defaultMode` (`auto` or `bypassPermissions` in project/local settings files are ignored); 3 built-in default. Built-in default is `auto` in a terminal or VS Code on v2.1.283+, `default` for `claude -p`/SDK and when `disableAutoMode` is `"disable"`. If `auto` is unavailable the session starts in Manual. First `auto` start shows a one-time notice. | flag; setting | permission-modes |
| `Shift+Tab` cycle | Cycles `default` -> `acceptEdits` -> `plan`; optional modes slot after `plan`, `bypassPermissions` first and `auto` last. From `auto` the first press goes to `default`. `dontAsk` never appears in the cycle. `bypassPermissions` appears only after starting with bypass flags/setting. Status bar shows `⏸ manual mode on`, `⏵⏵ accept edits on`, `⏸ plan mode on`, `⏵⏵ auto mode on`, `⏵⏵ don't ask on`. | `Shift+Tab` | permission-modes |
| Switch from a Bash prompt | In Manual/`acceptEdits`, when auto is available, Bash prompts add **Yes, and switch to auto mode** (not on prompts forced by `ask` rules or hooks). | permission prompt | permission-modes |
| Plan mode | Claude researches and writes a plan without editing source; edits blocked until the plan is approved (exception: interactive terminal sessions with bypass available). Shell commands during planning: classifier-reviewed when auto available and `useAutoModeDuringPlan` on (default), otherwise non-read-only commands prompt. Enter via `Shift+Tab`, `/plan` prefix, `--permission-mode plan`, or `defaultMode: "plan"`. | `/plan`; `Shift+Tab` | permission-modes |
| Plan approval prompt | Options: **Yes, and use auto mode** (reads **Yes, auto-accept edits** when auto unavailable; bypass variant when bypass enabled), **Yes, manually approve edits**, **No, keep planning**; optional first option that clears planning context (`showClearContextOnPlanAccept`). `Ctrl+G` opens the plan in the editor; at the prompt press `Esc` before `Shift+Tab` (which approves). Accepting names the session from the plan. | plan prompt; `Ctrl+G` | permission-modes |
| Auto mode | Separate classifier model reviews actions before they run and blocks risky ones; nudges Claude not to stop for clarifying questions. Available on all plans; model/provider limits apply; org can disable with `permissions.disableAutoMode`. Classifier does not review recognised critical-path `rm`/`rmdir` by default. | `--permission-mode auto`; `claude auto-mode defaults\|config\|reset` | permission-modes, cli-reference |
| Auto mode fallback | Blocked action: notification plus entry under **Recently blocked** in `/permissions` (approve so Claude may retry). After 3 consecutive or 20 total blocks (not configurable) auto pauses and prompting resumes; countdown text `Claude Code will automatically block this request` gives 2 minutes (Up/Down keeps prompt waiting). `-p` without a prompt tool: action does not run, Claude keeps working. | `/permissions` | permission-modes |
| `dontAsk` mode | Denies anything that would prompt; allows pre-approved tools and in-directory reads; cloud sessions ignore `dontAsk` from settings files. | `--permission-mode dontAsk --allowedTools ...` | permission-modes |
| `bypassPermissions` mode | Skips checks; intended for containers/VMs, run as non-root; refused by `--restricted`; ignored in background sessions; `claude agents` shows the warning interactive sessions skip. | `--dangerously-skip-permissions`; `--allow-dangerously-skip-permissions` | permission-modes |
| Protected paths | Writes to protected directories (`.git`, `.config/git`, `.vscode`, `.idea`, `.husky`, `.cargo`, `.devcontainer`, `.yarn`, `.mvn`, `.claude` with exceptions) and protected files (`.gitconfig`, shell rc files, `.npmrc`, `.mcp.json`, `.claude.json`, files passed to `--settings`/`--mcp-config`/`--agents`, ...): prompted in `default`/`acceptEdits`, classifier in `auto`, denied in `dontAsk`, allowed in `bypassPermissions`. `permissions.allow` rules in settings do not pre-approve them; the prompt offers a session-only allow for the project's `.claude` folder or `~/.claude`. | automatic | permission-modes |
| Critical paths | `rm`/`rmdir` targeting filesystem root, home, or working directory are checked before running; no allow rule or `PreToolUse` `allow` hook approves a recognised one; deny rules, sandboxing and strict sandbox mode apply whether or not recognised. Prompt text `Dangerous rm operation not ruled out`. | automatic | permission-modes |

## TUI-visible behaviours worth a hands-on check - Not verified (compiled from doc rows; no live session was run)

Compiled from doc statements in this digest; none of these were exercised in a running Claude Code during this verification. Each row names a visible behaviour a parity test should compare against a real 2.1.333 session.

| Feature | What to check by hand | How invoked | Doc slug |
|---|---|---|---|
| Hook error notice | `<hook name> hook error` line with `Failed with non-blocking status code:` for exit 1; exit 2 stderr shown as the block reason. | `PreToolUse` hook exiting 1 vs 2 | hooks |
| Hook `ask` label | Permission prompt prefix `[settings]`, `[plugin:<name>]` or `[skill]`. | `PreToolUse` returning `ask` | hooks |
| `/hooks` browser | Read-only list labelled by source plus `All events` entry. | `/hooks` | hooks |
| Status line blank states | Blank until trust accepted; blank on non-zero exit or empty output; hidden during help menu and permission prompts. | `statusLine` | statusline |
| Mode status bar text | `⏸ manual mode on`, `⏵⏵ accept edits on`, `⏸ plan mode on`, `⏵⏵ auto mode on`, `⏵⏵ don't ask on`. | `Shift+Tab` | permission-modes |
| Plan approval prompt | Option wording changes with auto/bypass availability; `Esc` before `Shift+Tab`. | plan mode | permission-modes |
| Permission prompt shape | `Bash command` title, `Yes, and don't ask again for: ...`, `Tab` comment field. | any Bash prompt | permissions |
| `/mcp` panel states | Pending, retrying, needs auth, disabled, hidden duplicate, `managed`, `Show unused connectors`. | `/mcp` | mcp |
| MCP reconnect notices | `MCP server "<name>" disconnected · still retrying · open /mcp to reconnect now`. | drop a remote server | mcp |
| Subagent panel | Rows under prompt; `/tasks to see subagents` footer for 30 s; `x` clears; `Ctrl+B` backgrounds. | `Agent` tool | sub-agents |
| Agent-team panel | Idle rows collapse to `2 idle agents` after 30 s; Enter/Esc expand/collapse. | agent teams enabled | agent-teams |
| Spinner line | `(10m 27s · ↓ 5.5k tokens)` suffix; "Cooked for" duration after a turn (`showTurnDuration`). | any turn | costs, settings-reference |
| Paste collapse | `[Pasted text #1 +120 lines]` above 800 chars or 3 lines; `Ctrl+Y` restores. | paste | terminal-config |
| Goal indicator | `◎ /goal active` with elapsed time; verdicts under `Ctrl+O`. | `/goal <condition>` | goal |
| Loop messages | `Pending wakeup cancelled`; `next run 10:21 AM` row under `CronCreate`. | `/loop` | scheduled-tasks |
| Fast mode indicators | `↯` icon beside prompt, grey in cooldown; `Fast mode ON/OFF`. | `/fast` | fast-mode |
| Screen-reader mode | First line `[Screen Reader Mode: on via flag]`; numbered menus; `you:`/`claude:` labels. | `--ax-screen-reader` | accessibility |
| Voice footer | `hold space to speak`, `keep holding…`, `listening…`, `● REC · tap to send`. | `/voice` | voice-dictation |
| Fullscreen renderer | No flicker; mouse and `PgUp` scroll; `/tui fullscreen` relaunch keeps conversation. | `/tui fullscreen` | terminal-config, fullscreen |
| Remote Control indicator | `/rc active` link and failure state; QR toggle with `Space` in server mode. | `/remote-control` | remote-control |
