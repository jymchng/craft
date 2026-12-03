# Claude Code subagents: how they spawn and how they are displayed

- Status: **complete** for Part A (68 documented rows), Part B (23 observed rows, live view of one
  session with about 16 background agents) and the Craft mapping; foreground and nested subagent
  rendering, failure rows and teammates remain Documented/Unverified (section 2.4)
- Date: 2026-12-01
- Subject: Claude Code 2.1.333 (the installed build). Official pages were fetched on the same day
  and describe features up to about v2.1.32x; where a row names a version, that is the version the
  page cites.
- Related: `docs/tui/agent-hub-research.md` (§2 "Tab" correction, §10 Craft hub),
  `docs/tui/ux-research.md` §9.4 (subagents in the conversation TUI, captures `33`, `34`, `35`,
  `36`), `docs/tui/animation-research.md` (row 17, agent row), `docs/architecture/orchestration.md`
  (Craft child sessions), `docs/api/requests.md` (`agent.spawn`, `session.tree`).

Evidence labels follow `docs/research/README.md`: **Documented** (official page, URL cited),
**Observed** (seen hands-on), **Unverified**, **Recommendation**. This study extends the earlier
two-subagent observation in `ux-research.md` §9.4; it does not repeat it.

---

## 1. Part A: documented behaviour

Every row below is **Documented**. Base URL `https://code.claude.com/docs/en/`; the page and anchor
are given in the last column. The pages were read through their `.md` mirrors (same text as the
HTML pages). Raw copies are not stored in the repository; each row paraphrases or quotes the
sentence it relies on.

### 1.1 The tool and its names

| # | Topic | Finding | Source |
|---|---|---|---|
| A1 | Tool name | The tool is `Agent`. In v2.1.63 "the Task tool was renamed to Agent"; `Task(...)` in settings and agent files still works as an alias. The SDK `system:init` tool list still prints `Task`; `tool_use` blocks say `Agent` (match both) | `sub-agents#restrict-which-subagents-can-be-spawned`, `agent-sdk/subagents#detect-subagent-invocation` |
| A2 | What it does | "Spawns a subagent with its own context window to handle a task... returns its result to the parent conversation. The parent doesn't see the subagent's intermediate tool calls or outputs, only that final result." The same tool launches a **teammate** (agent teams on and the call carries a `name`) or a **fork** (fork mode on) | `tools-reference#agent-tool-behavior` |
| A3 | Permission to launch | "Launching the subagent doesn't itself prompt for permission." Its own tool calls are checked against the permission rules as it runs | `tools-reference#agent-tool-behavior` |
| A4 | Call parameters named in the docs | `subagent_type` (omitting it fails with `subagent_type is required` when no `general-purpose` exists), `model` (alias only: not a full ID, not `inherit`), `isolation: "worktree"`, `name` (makes the agent addressable; with agent teams on it launches a teammate), `run_in_background` (named for teammates). The prompt text is the "delegation message" | `sub-agents#built-in-subagents`, `#choose-a-model`, `#subagent-names`, `agent-teams#limitations` |
| A5 | Disable | `permissions.deny` with `Agent(Explore)` blocks one type, `Agent(fork)` blocks forks, denying `Agent` blocks all delegation. `CLAUDE_CODE_DISABLE_EXPLORE_PLAN_AGENTS=1` removes only Explore and Plan (v2.1.198). SDK and non-interactive: `CLAUDE_AGENT_SDK_DISABLE_BUILTIN_AGENTS=1` | `sub-agents#built-in-subagents`, `#disable-specific-subagents` |
| A6 | Restrict spawnable types | `tools: Agent(worker, researcher), Read` is an allowlist, honoured only for an agent running as the main thread (`claude --agent`). In a subagent definition the parenthesised list is ignored; plain `Agent` lets it nest while depth allows | `sub-agents#restrict-which-subagents-can-be-spawned` |

### 1.2 Built-in and custom agent types

| # | Topic | Finding | Source |
|---|---|---|---|
| A7 | Built-in types | **Explore** (read-only; Write and Edit denied; thoroughness `quick`/`medium`/`very thorough`; skips CLAUDE.md and git status; model is the parent's, but Opus when the parent is Fable and the connection is a subscription, Console account or gateway). **Plan** (read-only; used in plan mode; inherits the parent model). **general-purpose** (all tools; the fallback for a missing `subagent_type`). Helpers: `claude` (catch-all, default for dispatched background sessions), `statusline-setup` (Sonnet), `claude-code-guide` (Haiku), `web-fetch` (Haiku or the conversation's model) | `sub-agents#built-in-subagents` |
| A8 | Scope and priority | 1 managed settings, 2 `--agents` JSON (session only), 3 `.claude/agents/`, 4 `~/.claude/agents/`, 5 plugin `agents/`. Higher wins on a name clash. A user or project agent named `Explore` overrides the built-in | `sub-agents#choose-the-subagent-scope` |
| A9 | File format | Markdown with YAML frontmatter; the body is the system prompt. Only `name` (at most 256 characters, no `:`) and `description` are required. Unknown fields are ignored silently; `claude --debug` logs `does not recognize or apply` (v2.1.296) | `sub-agents#frontmatter-reference` |
| A10 | Frontmatter fields | `name`, `description`, `tools`, `disallowedTools`, `model` (`sonnet`/`opus`/`haiku`/`fable`/full ID/`inherit`), `permissionMode` (`default`, `acceptEdits`, `auto`, `dontAsk`, `bypassPermissions`, `plan`, `manual`; ignored for plugin agents), `maxTurns`, `autoCompactWindow` (100000 or more), `skills` (full content injected), `mcpServers`, `hooks`, `memory` (`user`/`project`/`local`), `background`, `omitClaudeMd`, `effort` (`low` to `max`), `isolation` (`worktree`), `color` (`red`, `blue`, `green`, `yellow`, `purple`, `orange`, `pink`, `cyan`: "display color... in the task list and transcript"), `initialPrompt`, `experimental.cacheTtl` | `sub-agents#frontmatter-reference` |
| A11 | Invocation forms | Natural language ("Use the code-reviewer subagent..."), `@"code-reviewer (agent)"` mention, `claude --agent <name>` or the `agent` setting (whole session as that agent), `claude --agents '<json>'`. Claude decides on its own from `description`; combined descriptions over 15,000 tokens give a startup warning | `sub-agents#invoke-subagents-explicitly`, `#understand-automatic-delegation` |
| A12 | `/agents` | In 2.1.333 it "prints a reminder to ask Claude to create or manage subagents, or to edit `.claude/agents/` directly"; on v2.1.197 and earlier it opened an interactive manager. (Matches capture `35`) | `commands` (`/agents`) |
| A13 | Hook context | `SubagentStart` hooks cannot block creation but may return `additionalContext`, injected before the first prompt and re-injected after auto-compaction drops it | `hooks#subagentstart` |

### 1.3 Foreground, background, waiting

| # | Topic | Finding | Source |
|---|---|---|---|
| A14 | Default | "With nothing configured, a subagent other than `web-fetch` that Claude spawns from your main conversation starts in the background." Interactive terminal, VS Code and desktop: to let Claude wait, set `CLAUDE_CODE_FORK_SUBAGENT=0`. `claude -p` and the SDK: Claude may wait on its own judgment. Fork mode is on by default (v2.1.302; interactive terminal since v2.1.232) | `sub-agents#run-subagents-in-foreground-or-background` |
| A15 | Foreground | Blocks the main conversation; permission prompts are passed through "as they come up". With `CLAUDE_CODE_DISABLE_BACKGROUND_TASKS=1` Claude waits for every subagent and `Ctrl+B` does nothing | same |
| A16 | Moving to background | `Ctrl+B` backgrounds running Bash commands **and agents** (tmux users press it twice). VS Code has a "Run in background" button | `interactive-mode#general-controls`, `sub-agents#let-claude-wait-for-a-subagent` |
| A17 | Background tool set | Background subagents get a smaller built-in tool set (keeps `Read`, `Grep`, `Glob`, `LSP`, `Bash`, `Edit`, `Write`, `WebFetch`, `WebSearch`, `TodoWrite`, `Skill`, `Monitor`, `TaskStop`, `SendMessage`, MCP tools and others). Removed from every subagent: `AskUserQuestion`, `EnterPlanMode`, `ExitPlanMode` (unless plan mode), `Workflow`, `ScheduleWakeup`, `EndConversation`, and `Agent` at the depth limit | `sub-agents#available-tools` |
| A18 | Background permission prompts | Surface "in your main session" and name the asking subagent. Approve, or `Esc` to deny that one call without stopping the subagent. A durable grant (for the session) applies to the whole session | `sub-agents#run-subagents-in-foreground-or-background`, `tools-reference#agent-tool-behavior` |
| A19 | How the result returns | A background subagent's result "reaches Claude as a completion notification in a later turn"; the report arrives "inside a completion notification, which is marked as an automated event rather than a message from you". Claude waits for the notification before reporting; asked early, it says the subagent is still running. SDK: the Agent tool result has `status: "async_launched"` and a later `task_notification` | `sub-agents#tools-permissions-and-results-of-background-subagents`, `agent-sdk/subagents#choose-whether-claude-waits-for-subagents` |
| A20 | Report scanning | The final report is scanned before Claude reads it: a backslash is inserted into text imitating `<system-reminder>` or `Human:`/`Assistant:`; a line starting `[harness: subagent output matched instruction-shaped pattern(s):` is prepended. A report also arrives under a header saying instructions inside are the subagent's words with no authority from the user | `sub-agents#subagent-output-scanning` |
| A21 | Errors | Foreground cut by an API error with partial text: the tool returns the partial output plus a note; no output: `Agent terminated early due to an API error`. Background: marked failed, the message names the API error and carries the last output. A fallback-model switch prefixes the report with `This agent switched to <model> because its earlier model could not be used.` (with a warning sign) | `sub-agents#api-errors-in-subagents` |
| A22 | Background Bash from a subagent | A background subagent can leave a background command running past its turn; it is notified when the command ends. A background command started by a **foreground** subagent ends when that subagent's run ends | `sub-agents#tools-permissions-and-results-of-background-subagents`, `interactive-mode#background-bash-commands` |

### 1.4 The subagent panel, `/tasks`, keys

| # | Topic | Finding | Source |
|---|---|---|---|
| A23 | Panel | "Running forks appear in a panel below the prompt input, with one row for the main session and one for each fork." Subagents "appear in the same agent panel as teammates" | `sub-agents#observe-and-steer-running-forks`, `agent-teams#start-your-first-agent-team` |
| A24 | Panel keys | `Up`/`Down` move between rows, `Enter` opens the selected agent's transcript and sends it follow-ups, `x` stops a running agent or dismisses a finished row (on the `main` row, or the row whose transcript is open, `x` types into the prompt), `Esc` returns focus to the prompt (inside a teammate transcript `Esc` interrupts that teammate's turn). `Ctrl+Enter` or `Ctrl+X Ctrl+S` delivers a message before the work the agent waits on finishes (v2.1.286) | same |
| A25 | Finished rows | Success: row removed at once (since v2.1.232) and the footer shows `/tasks to see subagents` for 30 s. Failed or stopped: row kept 30 s (`x` clears sooner). In `/tasks` a completed subagent stays "marked done and sorted below running work, for 30 seconds, or longer if you messaged it"; failed or stopped ones leave. Older ones: `/tasks`, then `go back`, then **Earlier in this session** (v2.1.319) | `sub-agents#finished-subagents-in-the-panel-and-task-list` |
| A26 | Nested tree | "Claude Code shows nested subagents as a tree in the subagent panel below the prompt input and marks each row that still has descendants in the panel with a `(+N)` count of them. Open a row to see that subagent's siblings and direct children with a path back to `main`." | `sub-agents#let-subagents-spawn-their-own-subagents` |
| A27 | Idle collapse (teammates) | More than three idle teammates collapse into one row such as `2 idle agents` (Enter expands, Esc collapses); idle rows hide 30 s after the whole panel goes idle and return on the next turn; working, failed and viewed rows always keep their own rows | `agent-teams#start-your-first-agent-team` |
| A28 | `/tasks` | "View and manage background work in the current session, including subagents that have finished." Alias `/bashes`. Runs immediately even while Claude is responding. `Ctrl+T` is the to-do checklist, not the background view | `commands`, `interactive-mode#task-list` |
| A29 | Stop all | `Ctrl+X Ctrl+K` stops all running background subagents in the session (press twice within 3 s) and turns off artifact auto-replies for the rest of it | `interactive-mode#general-controls` |
| A30 | `/btw` on a transcript | With a subagent transcript open, `/btw` answers from that transcript (v2.1.314). Other built-ins go to the main conversation; `/compact`, `/clear`, `/rewind` ask for confirmation; `/model` and `/fast` do not run from this view | `sub-agents#observe-and-steer-running-forks`, `interactive-mode` |
| A31 | `/focus` | The focus view's tool-call summary "counts the subagents launched in the turn and collapses completed background-task notifications into a single count" | `commands` (`/focus`) |
| A32 | Per-agent colour | `color` frontmatter tints the agent in the task list and transcript | `sub-agents#frontmatter-reference` |

### 1.5 Limits, nesting, models, cost

| # | Topic | Finding | Source |
|---|---|---|---|
| A33 | Depth | Subagents may spawn subagents "up to three layers below the main conversation"; `CLAUDE_CODE_MAX_SUBAGENT_SPAWN_DEPTH` changes it (`1` disables nesting). At the limit `Agent` is withheld (forks keep it but it errors). A parent that launches background children waits for their results before finishing, so only the top-level summary reaches the user in an interactive session | `sub-agents#let-subagents-spawn-their-own-subagents` |
| A34 | Concurrency | 20 running subagents by default; the 21st fails with `Concurrent subagent limit reached` and Claude is told not to retry. `CLAUDE_CODE_MAX_CONCURRENT_SUBAGENTS` changes it. `/subtask` forks always take a slot but are never refused; resuming a finished subagent takes a slot without checking. No cap on the total spawned. Workflow agents and teammates have their own limits | `sub-agents#concurrent-subagent-limit` |
| A35 | Model order | 1 the call's `model` alias, 2 the definition's `model`, 3 `CLAUDE_CODE_SUBAGENT_MODEL`, 4 the parent's model (the spawning subagent's model when nested). `CLAUDE_CODE_SUBAGENT_MODEL_FORCE=1` makes the variable win over 1 and 2. An alias passed at spawn is kept on resume. An `agent.spawn` mod hook can replace the model | `sub-agents#choose-a-model` |
| A36 | Context isolation | A non-fork subagent starts with: its own system prompt (not the Claude Code prompt), the delegation message, CLAUDE.md files (not for Explore, Plan or `omitClaudeMd`), a git status snapshot (not Explore or Plan), preloaded `skills`, and a **sibling roster** system reminder (names valid as `SendMessage` targets). It does not get history, invoked skills, output style or auto memory; its context window is sized by its own model | `sub-agents#what-loads-at-startup` |
| A37 | Forks | A fork "inherits the entire conversation so far"; same system prompt, tools, model and prompt cache as the parent (cheaper than a fresh agent); only its final result returns; cannot fork again; may take `isolation: "worktree"`. Started by Claude (fork mode) or by the user with `/subtask <task>`; in agent view `/fork` instead copies the whole session into a new background session | `sub-agents#fork-the-current-conversation` |
| A38 | Transcripts | `~/.claude/projects/{project}/{sessionId}/subagents/agent-{agentId}.jsonl` plus `agent-{agentId}.meta.json`; they survive main-conversation compaction and session restarts; removed after `cleanupPeriodDays` (30) | `sub-agents#resume-subagents` |
| A39 | Cost | Subagent requests "count toward the same usage limits". `/usage` has an attribution breakdown by skill, subagent, plugin and MCP server. The status footer cache line "covers the main conversation only, not subagents". SDK: `total_cost_usd` includes subagents; `maxBudgetUsd` refuses new spawns (`Budget limit reached`) and stops running background subagents | `costs`, `agent-sdk/subagents#cap-subagent-depth-concurrency-and-spend` |
| A40 | Cache TTL | A subagent's requests use a 5 minute cache by default even on a subscription; `subagentPromptCacheTtl: "1h"` or `experimental.cacheTtl` changes it | `agent-teams#token-usage`, `sub-agents#frontmatter-reference` |
| A41 | Compaction | Subagents auto-compact on their own window; `autoCompactWindow` (frontmatter, 100000 or more, plain integers) can lower it; `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE` applies | `sub-agents#auto-compaction` |

### 1.6 Resume, SendMessage, naming

| # | Topic | Finding | Source |
|---|---|---|---|
| A42 | Resume | "Each subagent invocation creates a new instance rather than continuing an earlier one." To continue, Claude calls `SendMessage` with the agent ID or name in `to`; the resumed agent keeps its full history and the tool set of its first run, and runs **in the background** (SDK: a resumed subagent always reports `is_backgrounded: true`). Claude receives the agent ID when a subagent completes; Explore and Plan may finish without an ID. A `TaskStop`ped agent can be resumed once its run exited | `sub-agents#resume-subagents` |
| A43 | You stopped it | A subagent you stopped yourself (`x` in `/tasks`) does not auto-resume; a message from Claude is refused ("the agent was cancelled"). While its row is still in the panel you can type into its transcript to resume it yourself | same |
| A44 | `SendMessage` safety | A message from another agent is not the user's approval; a subagent treats messages from its launcher as normal direction (including mid-task corrections); sends are name-checked: if a newer agent took the name the send is refused and the error says who now holds it (reset on `/clear`) | same, `agent-teams#messages-between-agents` |
| A45 | Names | Only when agent teams are enabled can Claude pass `name` on the Agent tool; names survive a restart only if given since the last compaction (v2.1.299) | `sub-agents#subagent-names`, `#message-a-subagent-by-name-after-a-restart` |
| A46 | `/list-agents` | Lists subagents, teammates and other sessions Claude can message, with the name to use for each (cross-session messaging) | `commands` (`/list-agents`) |

### 1.7 Worktrees

| # | Topic | Finding | Source |
|---|---|---|---|
| A47 | `isolation: worktree` | Frontmatter field or the `isolation: "worktree"` call parameter. The copy branches from the repository **default branch** unless `worktree.baseRef` is `"head"`. On finish: changed or untracked files or new commits keep the worktree; a clean one can be removed right away. A sweep removes Claude-created subagent and background-session worktrees older than `cleanupPeriodDays` unless they hold work. A `WorktreeCreate` hook may create it | `worktrees#isolate-subagents-with-worktrees` |
| A48 | Subagent in a background session | A subagent "inherits the session's working directory. Once the session is in a worktree, the subagent's file edits land in that worktree". A subagent in its own worktree loads instruction files from the main conversation, not from its worktree | `agent-view#how-file-edits-are-isolated`, `worktrees` |

### 1.8 Agent view and backgrounding

| # | Topic | Finding | Source |
|---|---|---|---|
| A49 | Not rows | "Subagents and teammates a session spawns aren't listed as separate rows." | `agent-view` (list of sessions) |
| A50 | Counts as working | "A running subagent, workflow, or monitor counts as working, and so does a pending session-scoped scheduled task." The supervisor keeps such a session's process alive | `agent-view` (how sessions keep running) |
| A51 | `Tab` in the hub | The keys table says "On an empty input, browse all subagents" (the dispatch popup lists agent **definitions**, as observed in `agent-hub-research.md` §3). Dispatch grammar: `<agent-name> <prompt>` or `@agent-name` runs a custom agent as the **main** agent of a new session; from a shell `claude --agent X --bg "<prompt>"` | `agent-view` (keys, dispatch) |
| A52 | `Left` while subagents run | Foreground subagents running: `Still backgrounding after the current tool`; a second `Left` backgrounds at once and **restarts** them from the beginning. Background subagents (and background shells) carry over to the background session; a subagent that owns a Monitor stops with it. Exiting with such work running shows a `Background work is running` dialog (`Move to background and exit`). A dynamic workflow with running subagents shows a `Background this session?` dialog with a count (`Stay` lets them finish) | `agent-view` (from inside a session, what carries over) |
| A53 | After process loss | Background subagents "carry over to [the session's] next process"; the conversation then notes a background agent "was carried into this session and not resumed" and Claude answers on its own | `agent-view` (troubleshooting) |
| A54 | Notifications | Agent view notifies (`preferredNotifChannel`) on session-level events only; `Notification` hook types `agent_needs_input` and `agent_completed`. No per-subagent notification in the hub | `agent-view` (notifications) |

### 1.9 Hooks and the SDK event stream

| # | Topic | Finding | Source |
|---|---|---|---|
| A55 | `SubagentStart` | Fires when Claude spawns a subagent, **when it resumes one**, and each time an in-process teammate handles a new message. Input adds `agent_id`, `agent_type`; the matcher is the agent type (`Explore`, `Plan`, `general-purpose`, the frontmatter `name`, or plugin-scoped `plugin:name`) | `hooks#subagentstart` |
| A56 | `SubagentStop` | Fires when a subagent finishes (also for Claude Code's own internal agents such as prompt suggestions and `/btw`). Input adds `stop_hook_active`, `agent_id`, `agent_type`, `agent_transcript_path`, `last_assistant_message`, `background_tasks`, `session_crons`. `decision: "block"` with a `reason` keeps it running. A subagent in auto mode may deliver its report through a `SubagentHandback` tool (v2.1.271) | `hooks#subagentstop` |
| A57 | Task lifecycle messages | `task_started` (`task_id`, `run_id`, `description`, `task_type` `local_agent`/`local_bash`/`mcp_task`/`remote_agent`, `is_backgrounded`, `spawn_depth` 1 for top level, `parent_task_id`, `ambient`), `task_progress` (`usage {total_tokens, tool_uses, duration_ms}`, `last_tool_name`, `subagent_type`, optional model-written `summary` when `agentProgressSummaries` is on), `task_updated` (patch: `status` pending/running/completed/failed/killed, `end_time`, `is_backgrounded`, `error`), `task_notification` (`status` completed/failed/stopped, `summary`, `output_file`, `usage`), `background_tasks_changed` (the full live set: "replace any cached set... instead of pairing" events) | `agent-sdk/typescript#sdktaskstartedmessage` and following |
| A58 | Per-run identity | A resumed subagent keeps its `task_id` and gets a new `run_id`; consumers key rows on `task_id` and ignore messages whose `run_id` sorts before the run shown | same |
| A59 | Retry display | `tool_progress` for the Agent tool carries `subagent_type` and, while backing off after an API error, `subagent_retry {agent_id, attempt, max_retries, retry_delay_ms, error_category}`; track per `parent_tool_use_id` because parallel subagents share a `tool_use_id`. No heartbeats are emitted inside subagents (main-conversation tools get one every 30 s) | `agent-sdk/typescript#sdktoolprogressmessage` |
| A60 | Parent link in messages | Messages produced inside a subagent carry `parent_tool_use_id` (and, in TypeScript, `agent_id`) so a client can nest them under the Agent tool block | `agent-sdk/subagents#detect-subagent-invocation` |

### 1.10 Agent teams (teammates)

| # | Topic | Finding | Source |
|---|---|---|---|
| A61 | What | Experimental (`CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS=1`). A lead session plus teammates that are "separate Claude Code instances"; they message each other directly and share a task list (pending, in progress, completed, blocked by dependencies; file-locked claiming). Subagents only report to the caller | `agent-teams` |
| A62 | Display modes | In-process (all in one terminal, same panel as subagents) or split panes (`teammateMode` `auto`/`tmux`/`iterm2`, flag `--teammate-mode`). In-process: select a row, `Enter` to view and message, `x` to stop, `Ctrl+T` toggles the task list | `agent-teams#choose-a-display-mode`, `#talk-to-teammates-directly` |
| A63 | Messaging and storage | Mailbox JSON per agent under `~/.claude/teams/{team}/inboxes/`; a message counts as sent only when the mailbox write succeeds; idle teammates automatically notify the lead with their final answer; shutdown is a request the teammate may reject | `agent-teams#architecture`, `#shut-down-teammates` |
| A64 | Limits | One team per session; no nested teams; teammates cannot background their own subagents; no `/resume` of in-process teammates; teammate permission prompts appear in the lead; a new teammate inherits the lead's permission mode | `agent-teams#limitations`, `#permissions` |
| A65 | Cost | "Significantly more tokens"; 3 to 5 teammates suggested as a start; 5 to 6 tasks per teammate | `agent-teams#best-practices` |

### 1.11 The Agent tool result as a client sees it

| # | Topic | Finding | Source |
|---|---|---|---|
| A66 | Background launch result | `status: "async_launched"` with `agentId`, `description`, `prompt`, `outputFile`, optional `resolvedModel` and `modelsUsed` (models used before backgrounding, present only after a mid-run swap) | `agent-sdk/typescript` (Agent output) |
| A67 | Completed result | `status: "completed"` with `usage` and `totalTokens` taken from the subagent's **final** request only (not the whole run), `toolStats {readCount, searchCount, bashCount, editFileCount, linesAdded, linesRemoved, otherToolCount}`, `resolvedModel`, and `worktreePath` plus `worktreeBranch` when a worktree was kept | same |
| A68 | Cloud dispatch | `status: "remote_launched"` with `taskId` and `sessionUrl` for a task dispatched to a cloud session | same |

### 1.12 What the documentation does not say

- No page describes the exact glyphs, colours or one-line layout of a subagent row in the panel
  or of the Agent tool block in the transcript (Part B supplies those).
- No page gives the token or elapsed counter format shown on a running subagent (the SDK
  `usage {total_tokens, tool_uses, duration_ms}` is the data source; the layout is not documented).
- No page says how the footer counts several running subagents.
- The hub peek view is documented for "the session's most recent output" only; nothing about
  subagents.

---

## 2. Part B: observed in the owner's live session `craft`

### 2.1 Method, scope, footprint

The owner authorised viewing their session named `craft` (the Claude Code session orchestrating this
project, running about 16 background agents, many with git worktrees) from the Agent Hub as the worked
example. Everything below was seen there; nothing was spawned by this study.

- Launch: dedicated tmux server `tmux -L craft-sub` (160x50), shell started with `env -i` so the
  harness variables did not leak, then the exact gateway environment from the brief and
  `claude agents --cwd <project>`, user's normal configuration (not the isolated one). The permission
  system allowed the launch.
- Recording: `tmux pipe-pane` into the timestamping reader used by `animation-research.md`; screens
  by `tmux capture-pane`. Raw recordings stay in `/root/.cache/craft-sub-research/` (not repository
  content); trimmed, scrubbed captures are in `docs/tui/research-captures/subagents/` (cited as
  `sub/NN`). Scrubbing replaces conversation text, task names and activity lines by placeholders and
  keeps harness-generated strings verbatim.
- Other rows: `--cwd` scoped the hub to this project and the hub listed exactly one row (`craft`).
  0 other rows appeared, so none had to be skipped; `claude agents --json --cwd` confirmed one entry.
- Keys sent to the `craft` session while attached (all navigation, verified non-mutating before
  sending; no text typed, no `Enter` in the composer, no `Esc`, no `Ctrl+C`, no slash command, no `x`,
  no `f`):
  - Hub: `Down`, `Space` (peek), `Space` (close), `Enter` (attach); later `Enter` again to re-attach.
  - Attach 1: `Down`, `Enter` (open the background-tasks dialog), `Down` x20, `Enter` (agent detail),
    `Left` (back), `Down` x15, `Enter` (expand the Earlier group), `Enter` (open a finished agent's
    transcript), `Left` (detach).
  - Attach 2: `Down`, `Down`, `Enter` (view `main`), `PageUp` x19, `Ctrl+End`, `Down`, `Enter` (open
    an agent transcript), `Left` (no effect: focus was on the panel), `Up` x3 (back to the prompt),
    `Left` (detach).
  - One `Ctrl+Z` (documented detach) was **denied by the permission classifier** ("Destructive or
    Unwanted Actions") and was never sent; detaching was done with `Left` instead. The denial is
    recorded, not worked around.
  - Hub exit: `Ctrl+C` presses in the hub only (the pane then closed), then `kill-server`.
- Footprint on the owner's session: each attach made Claude post a recap line (`※ recap: ...`) into
  the session transcript (two recaps). The first attached frame was laid out at 65 columns (the
  size the session's pty was created with) and was repainted at 160 columns about a second later, so
  attaching resizes the pty to the attaching client (whether the
  size is restored on detach was not checked).
  While attached the prompt of `main` showed text that was **not typed by this study** (it changed
  between screens; it came from another surface of the owner). No keys other than the list above
  reached the session.
- `~/.claude/settings.json` sha256 before and after: `3634f3e22bbe8a00c83bedebb5ad16ca7355aa1b8bbcd4a046212c45c57e1f41`
  (identical). `~/.claude.json` top-level keys added or removed: none. Nothing was toggled.
- Host load average was 48 to 66 during Part B (many agents running). The attached session itself
  was slow to repaint (a key often took 5 to 25 seconds to show); all waits below were extended
  accordingly. Timing numbers from the attached session are therefore upper bounds.

### 2.2 Findings

Each row is **Observed** unless marked.

| # | Finding | Capture |
|---|---|---|
| B1 | **The hub shows the session as one row.** About 16 running background agents produced no child rows, no badge, no counter and no glyph. The row is the usual `<glyph> <name> <activity> <age>`. The `claude agents --json` entry has no field for subagents or children (`pid`, `id`, `cwd`, `kind`, `startedAt`, `sessionId`, `name`, `status`, `state`). Matches A49 | `sub/01`, `sub/12` |
| B2 | **The only hint of subagents in the hub is free text.** The activity cell is the model-written row summary, which sometimes mentions agents in prose (`<N> agents running: <three task names>`, `waiting on <name> subagent; will merge its work`). It is not structured and changed from sentence to sentence | `sub/12` |
| B3 | **State and animation.** The session counted as `1 working` in the header and sat under `Working` for the whole time the agents ran, even while the main turn was idle waiting (A50 confirmed). The row glyph animated continuously (`· ✢ * ✶ ✻ ✽ ✻ ✶ * ✢ ·`, loop 1.4 s) in every recording (three, about 2 minutes in total) because the row kept producing output; the earlier study's rule (only rows with recent output animate) is not contradicted | `sub/01`, `sub/13` |
| B4 | **Peek shows nothing about subagents.** `Space` opens a bordered panel with the same one-sentence summary and a `reply` input; it stayed identical for 30+ seconds. Footer `enter to open · space to close · ctrl+x to remove`. Selected-row footer `enter to open · space to reply · ctrl+x to remove · ? for shortcuts` | `sub/02` |
| B5 | **Attach (`Enter`) is non-destructive here.** The hub's only link to the pty was the daemon (no `claude attach` client existed); the session opened as a full-screen view, posted a `※ recap:` line, and `Left` on an empty prompt returned to the hub (it works from the main view and from an agent transcript view; it does nothing while the agent panel has focus). Re-attaching reopened the **last viewed agent transcript**, not `main` | `sub/09` |
| B6 | **The agent panel is the main surface.** Under the prompt: a footer line, a blank line, then one row per agent. Row 1 is `● main` (the viewed or selected row is `●` or `❯ ●`, others `◯`). Agent rows: `◯ <type> [(+N)] <activity text> ... <elapsed> · ↓ <tokens> tokens`. At most 5 rows are visible and the rest collapse to `↓ N more` (and `↑ N more` beside `main` when scrolled). The type column is the subagent type (`general-purpose`); the width is padded to the longest type plus the `(+N)` marker. `(+N)` = N descendants (A26 confirmed) | `sub/03`, `sub/09` |
| B7 | **Row content.** The activity text is a short model-written progress line in the present participle (`Reading <file>`, `Waiting for <thing>`, `Running <command>`); it changes every few seconds. A subagent blocked on a shell shows a different, structured form: `waiting on 1 shell · <task description> · since 4:23 PM` and `waiting on 2 shells · ... · since 10:26 PM` with **no elapsed or token cells**. Elapsed uses `Xh Ym Zs` (`3h 31m 17s`), tokens `↓ 496.6k tokens` (one decimal, `k`). The viewed finished row shows only `0s` at the right. Descriptions and model names are **not** in the panel row (the tasks dialog and detail have them) | `sub/03`, `sub/09`, `sub/11` |
| B8 | **Row styling.** Rows are dim grey (colour 246); the `main` row and the viewed agent are bold, the viewed agent's `●` is green (114). With the panel focused, the selected row has a `❯` marker in light blue (153) and the footer hint becomes `↑/↓ to select · enter to view` (on an agent row `enter to view · x to stop · ctrl+x ctrl+k to stop all agents`). No per-agent `color` frontmatter tint was visible (all rows used the same agent type) | `sub/04`, ANSI seen live |
| B9 | **Footer segment.** `⏵⏵ auto mode on · ← 2 agents · 32 background tasks · ↓ to manage`. `N background tasks` counts **shells plus agents** (32 to 42 while about 16 agents ran). `← 2 agents` is the hub hint (sessions needing attention), unrelated to subagents. `Down` from the empty prompt first selects the `N background tasks` pill (reverse video, hint `enter to view tasks`); a running main turn adds `esc to interrupt` (or `esc to stop` in an agent transcript). `Up` from the top panel row goes to the pill, one more `Up` to the prompt | `sub/03`, `sub/04` |
| B10 | **Tasks dialog.** Opened from the pill. Title `Background`, subtitle `N background tasks`, two groups: `Shells` and `Background agents`, then a collapsed `Earlier in this session (78)`. Rows `● <description>` cut with `…` at 50 columns, then `running · <model>` for agents (`Opus 5.5`, `Sonnet 5.5`) and `running · general-purpose subagent` or `running · fork subagent` for shells (the shell names its **owner**: a fork shows as `fork subagent`). Order inside a group is spawn order, not activity. The list is taller than the screen: `↑/↓ N more` rows at the edges | `sub/05`, `sub/06` |
| B11 | **Dialog keys.** `↑/↓` move, `Enter` view, `x` stop, `Esc` close; on an agent row also `f to foreground` and `ctrl+x ctrl+k to stop all agents`; on a finished row only `↑/↓`, `Enter`, `Esc`. `f to foreground` is **not in the documentation read for A24** (moves a background agent to the foreground; not exercised). Expanding `Earlier in this session` lists finished agents as `<description>  general-purpose · started 15h ago` (no state word, no result) | `sub/06`, `sub/08` |
| B12 | **Agent detail view.** Title (description); stats line `general-purpose · 58m 25s · 128.3k tokens · 30 tools · Sonnet 5.5` (type, elapsed, tokens, tool-use count, model: **all five at once**); `Progress` = the last five tool calls as `Bash(<command>…`, `›` on the newest (cut at the width); `Prompt` = the delegation prompt, cut after two lines; footer `← to go back · x to stop · f to foreground · Enter/Space to close · ctrl+x ctrl+k to stop all agents · Esc to close`. It overlays the bottom of the main view; the main transcript stays visible above. The elapsed text moved about every 8 s under load (about 1 s expected) | `sub/07` |
| B13 | **Agent transcript view** (`Enter` on a panel row). The main area becomes that agent's transcript; the prompt rule is titled with the agent description; the composer reads `Message @general-purpose…`; the panel stays and the viewed row is the bold green `●`. A completed agent can still be opened and messaged. Typing would go to that agent (documented A24); not tried | `sub/09` |
| B14 | **Spawn block in the transcript.** `● Agent(<description>) Sonnet 5.5` then `  ⎿  Backgrounded agent (↓ to manage · ctrl+o to expand)`. The **model is shown at the end of the tool line** (every block seen set a model, `Sonnet 5.5`; how a call without a model renders is Unverified). No `isolation`, `name` or `run_in_background` marker appears in the line. The call returned immediately (background by default, A14) | `sub/10` |
| B15 | **SendMessage result.** A message to a running agent returns inside the Agent line group: `⎿  Message queued for delivery to <agent-id> at its next tool round. Sending this moved nothing it is running to the background just now, so the message waits for that round unless something moves sooner. If it finishes first, it is resumed with the message and notifies again, so wait for that notification before resending.` To a finished agent the line is `⎿  Resuming agent <short-id>` | `sub/10` |
| B16 | **Completion and wait notices.** `● Agent "<description>" finished · 3h 31m 2s` (elapsed total, no token or tool counts, no result text); `● Agent "<description>" is waiting on its own background work · 3h 38m 28s` (an agent that ended its turn but owns a running shell or nested agent; it repeats with a new elapsed value later); `● Background command "<description>" completed (exit code 0)`; `› Message from @general-purpose (ctrl+o to expand)` (a subagent-to-parent message, collapsed by default). The parent's own reply follows as a normal `● <text>` paragraph. Hook failures inside the turn appear as `⎿  UserPromptSubmit hook [<name>] timed out after 5s` under the notice | `sub/10` |
| B17 | **Main-turn status while agents run.** `✻ Waiting for 16 background agents to finish` is a static line (no animation) that counts down as agents finish (16 to 13 observed). While a turn runs the normal spinner shows (`✽ Scampering… (8m 23s · ↓ 2.2k tokens)`; with a hook running `· Sprouting… (<hook status>… 0/2 · 1m 42s · ↓ 502 tokens)`); its tip line sits under it. Groups of tools collapse to `Ran 2 shell commands`, `Pushed to main, ran 1 shell command`, `Read 1 file`; `· summary` marks a model-written collapsed summary | `sub/10` |
| B18 | **Scroll state.** `PageUp` in the attached view scrolls the transcript; a right-aligned `Jump to bottom (ctrl+End) ↓` appears on the last transcript row; `Ctrl+End` returns. The panel and prompt stay fixed | `sub/11` |
| B19 | **What the parent sees of children.** Only: spawn block, completion or wait notices, collapsed `Message from @agent`, and the parent's own prose. Child tool calls never enter the main transcript (A2 confirmed). The agent's own output is reachable only through the panel, dialog or transcript view | `sub/03`, `sub/10` |
| B20 | **Many agents scale by collapsing, not paging.** 16 agents + about 24 shells: panel shows 5, the dialog shows everything in one scroll list, the footer carries only a total. There is no per-state sub-count (running, waiting, done) anywhere except the `Waiting for N background agents` line | `sub/03`, `sub/05` |
| B21 | **Ordering.** The panel is ordered by start time, oldest first (elapsed values fall down the list; rows of agents blocked on a shell keep their place, with `since <clock time>` instead of an elapsed cell). It did not reorder by activity; rows left only when an agent finished. The hub, in contrast, reorders by recent activity (`agent-hub-research.md` §8) | `sub/03`, `sub/05` |
| B22 | **Worktree-isolated agents.** Several of the listed agents used git worktrees (their activity text and prompts name a worktree path). Neither the panel row, the dialog row, the detail header nor the spawn block carries a worktree marker or branch name. **Documented** only: `worktreePath` and `worktreeBranch` on the completed result (A67) | `sub/05`, `sub/07` |
| B23 | **Agents the session itself resumed.** `⎿  Resuming agent <short-id>` is printed by the SendMessage call (B15). The resumed agent reappears as running in the dialog (A42 consistent) | `sub/10` |

### 2.3 Animation and update cadence (summary)

Full numbers and caveats in `sub/13`. Host load 48 to 66.

| Element | Measurement |
|---|---|
| Hub row glyph, one working row | 5.6 to 5.8 writes/s, 305 B/s, median write 45 to 46 B, one changed cell per write; loop 1.41 to 1.42 s (n=38 cycles); identical to the conversation indicator and to the earlier hub measurement, so it did not change with load |
| Hub row text | Replaced when the summary changes (every tens of seconds); age `15h` / `16h` |
| Panel rows (attached) | `◯` is static. Elapsed and token cells change in place, digits only; 0.3 to 0.7 writes/s, 42 to 54 B/s under load |
| Agent detail header | 21 B/s; elapsed and token cells repainted every 2.5 to 8 s here (under load; the expected target is 1 Hz) |
| Main status line while only waiting for agents | Static `✻`, no writes of its own; count text changes only when an agent finishes |
| Main spinner during a turn | Glyph and `(<elapsed> · ↓ <tokens>)` update in a 147 B write alongside panel digits; a transcript growth step costs 2.6 to 3.4 KB |
| Selection, dialog open, view switches | One frame each; the dialog took up to 5 s to appear under load, so latency is not characterised |

### 2.4 Items Part B could not show

Not observed, labelled **Documented/Unverified**: foreground subagent rendering (every agent in `craft`
ran in the background), nested subagent tree opened from a `(+N)` row (the nested child had finished
before it could be selected), failed or stopped agent rows and their 30-second retention, the
`/tasks to see subagents` footer hint after a success, `f to foreground`, `x` to stop,
`ctrl+x ctrl+k`, typing into an agent transcript, the agent colour tint, a per-agent permission
prompt, team/teammate rows, the hub notification when an agent finishes, `isolation: "worktree"` on
the call, and token or cost totals per agent beyond the `↓ N.Nk tokens` counter. Section 2.5
records the items since settled in an isolated session with a model behind it.

### 2.5 Items settled by the isolated hands-on run (Claude Code 2.1.335, 2026-12-03)

Full detail, ASCII reproductions and colours: `claude-code-subagent-panel.md`; captures
`captures/subagents/panel-NN-*` (cited as `panel/NN`). All **Observed** on three background
general-purpose agents in a private sandbox (120x40, and 80x24 for the stop cases).

| # | Open item | Observed | Capture |
|---|---|---|---|
| C1 | `/tasks to see subagents` after a success | Shown in the footer line after the task count (`manual mode on · 1 monitor · /tasks to see subagents · ↓ to manage`) for about 30 s per finish; replaced by `? for shortcuts` when nothing runs. The finished row leaves the panel within seconds with no `done` word, except the viewed agent, whose row stays with frozen counters | panel/19, 20-1 to 20-6, 21 |
| C2 | `x` to stop | On a running agent row it stops at once, with no confirmation; the row stays as `<description>   stopped · <elapsed> · <tokens>` (glyph colour 211) with hint `enter to view · x to clear`; a second `x` clears it. On `main` or the viewed row `x` types the letter into the composer (A24 confirmed) | panel/24, 33 to 36 |
| C3 | `ctrl+x ctrl+k` | First press shows `Press ctrl+x ctrl+k again to stop background agents` above the composer rule; the second press stops every agent (`stopped` rows; main says `Two background agents were stopped.`) | panel/37, 38, 42 |
| C4 | Failed or stopped retention (30 s) | A non-viewed stopped row was gone 20 s later; the viewed one stayed while viewed. The exact 30 s is not confirmed; failed rows still not seen | panel/39 to 41 |
| C5 | Typing into an agent transcript | Goes to that agent as a normal turn: `❯ <text>`, the agent answers, its row switches to counters, the main transcript is unchanged | panel/17 to 19 |
| C6 | Panel stays while attached; way back to `main` | The panel stays at the bottom with `main` as a grey `◯` row; the viewed row is `●` bold; Enter leaves the focus on the panel, so Up then Enter on `main` returns, and Down then Enter moves to another agent. `Esc` returns focus to the composer without changing the view; `Left` on an empty composer does nothing in an agent view | panel/11 to 16, 25, 43 |
| C7 | Agent view header | The two composer rules turn teal (`38;5;37`); the upper one carries a right-aligned chip, black on teal, with the description; composer placeholder `Message @general-purpose…`; transcript begins `› From main` | panel/11 |
| C8 | Row text while an agent owns shells | `waiting on 1 shell[, 1 monitor] · <description> · since <time>`, no counters (B7 confirmed, plus monitors) | panel/04, 11 |
| C9 | Down order and wrap | Pill, `main`, agent rows in spawn order, no wrap at the last row; with no running task the pill is absent and the first Down selects `main` | panel/04 to 09, 22, 23 |
| C10 | Stopped agent footer hint | `? for shortcuts · ↓ to resume subagent` while a stopped agent row remains and `main` is viewed | panel/43 |
| C11 | Viewed marker colour | Bold default foreground, not the green of B8; selection `❯` and selected row text are 153 | panel/05, 06, 11, 16 |

Still not observed: the `(+N)` tree view, a failed row, `f`, the agent colour tint, teammate rows.

---

## 3. Craft mapping

Everything here is a **Recommendation** unless it quotes the existing Craft documents
(`docs/architecture/orchestration.md`, `docs/api/requests.md`, `docs/tui/design.md`,
`docs/tui/agent-hub-research.md` §10) or the code in `crates/craft-protocol/src/methods/agent.rs`
and `dto/agent.rs`.

### 3.1 The structural difference to keep

Claude Code subagents are **in-process, per-session, not hub rows, not durable across a session
restart except by transcript** (A38, A49; a restarted background session only notes that an agent
"was carried into this session and not resumed", A53). Craft children are **real durable sessions**
with their own event log, lease, permissions and budget (`orchestration.md` §1). That gives Craft
three things Claude Code lacks, and the TUI should expose them rather than hide them:

1. a child can be a hub row or a tree under its parent (`session.tree`), attachable by any client;
2. a child's approvals are the child's own and appear in the root session's approval surface
   (`orchestration.md` §4), so no "subagent permission prompt in the parent view" workaround;
3. after a daemon restart the child is still there with its state.

What Craft must **match** is the in-conversation experience: a compact spawn block, an always-visible
panel of running children with live activity, elapsed and token cells, a way into a child's view and
back, completion notices that the parent consumes, steering, and the count in the footer.

### 3.2 Concept map

| Claude Code (Part A/B) | Craft today | Gap or decision |
|---|---|---|
| `Agent` tool call: `subagent_type`, `description`, prompt, `model`, `isolation`, `name`, background by default (A4, A14) | `agent.spawn { parent_session_id, agent_id?, task_description, input_context?, output_contract?, configuration, workspace_id?, new_worktree, branch }` creates a child session; `agent.delegate` assigns to an existing child | No short `description` (title) separate from `task_description`; no per-call `model` alias outside `configuration`; no `name` for addressing (use the child session id or a unique title). `new_worktree` is documented as returning `unsupported` (agent-hub-research §10.12 item 5): required for A47 parity |
| Foreground vs background (A14-A16, `Ctrl+B`, `f to foreground`) | `await` (parent parks in `WaitingForChildren`) and `detached` (handles returned) (`orchestration.md` §2.1) | Map `await` = foreground, `detached` = background. Craft default should follow Claude (background); the TUI needs a "move to background" action on an open `await` and "foreground" on a detached child (no protocol method yet: a client-side view change for foreground, a parent-turn re-park for background) |
| Completion notification to the parent (A19) | `agent.completed` / `agent.failed` events (`AgentEventPayload { delegation, message }`), parent woken with the result as tool result or system item (`orchestration.md` §2) | Render the notice (3.4); the **parent's runtime** must receive an automated, labelled "task notification" (A19, A20) and apply output scanning (A20) to the child's report |
| `task_started/progress/updated/notification` with `usage {total_tokens, tool_uses, duration_ms}`, `last_tool_name`, `summary`, `spawn_depth`, `parent_task_id`, `run_id` (A57, A58) | `agent.progress { message }` (a stream notification, never sequenced), `SessionSummary` has no usage, model, last tool or activity; `AgentDelegation` has no depth or run id | Add to `AgentNode`/`agent.list`: `description`, `model`, `usage {total_tokens, tool_calls}`, `last_tool`, `activity` (a short model-written line or the last tool label), `depth`, `run` counter for resumes, `worktree {path, branch}`. See 3.6 |
| `background_tasks_changed` = full live set, replace not diff (A57) | `agent.list { recursive }` and `session.tree` (read) plus `agent.*` events | Provide the same idempotent "replace the set" read for clients (already the shape of `agent.list`); events only trigger a re-read or patch by `delegation_id` |
| `SendMessage {to, message}`: queue for a running agent, resume a finished one, name-checked (A42-A44) | `turn.steer` on the child session (running); `turn.start` on the child session or `agent.delegate` (finished/resume); `queue_if_busy` | One user/agent-facing action "message child" that picks the method by child state, returns the same two outcomes as B15 (`queued for its next tool round` vs `resumed`), and refuses when the child was cancelled by a user (A43). Child id is the stable address, so Claude's name-reuse refusal (A44) is not needed |
| Stop an agent (`x`), stop all (`Ctrl+X Ctrl+K`) (A24, A29) | `agent.cancel { delegation_id }`; `session.cancel` on the child; cascade on parent cancel (`orchestration.md` §7) | A "stop all children" action = cancel each non-terminal child of the focused session; needs a confirm (Claude: press twice within 3 s) |
| Depth 3, concurrency 20 (A33, A34) | depth 2, 8 direct children, 16 live descendants, `delegation_limit_exceeded` (`orchestration.md` §5) | Keep Craft's tighter defaults; surface the error text as a tool result line the way Claude does (`Concurrent subagent limit reached`, do not retry) |
| Context isolation, sibling roster (A36) | Fresh context = `input_context` only; no roster | Add a roster only if children may message each other; otherwise leave parent-mediated (steering through the parent keeps the approval model simple) |
| Worktree isolation (A47, B22) | `new_worktree`, `branch`; "Read-only children may share the workspace" | Show the branch on the child row/detail (Claude does not: improvement), keep the worktree when the child changed files, remove when clean |
| Model per agent (A35, B14) | `configuration.model` | Show the model on the spawn block and the dialog row, as Claude does |
| Transcripts of children (A38) | The child's session event log, `transcript.get`, `session.subscribe` on the child | Strictly better: no 30-day sweep; view = subscribe to the child; Earlier-in-session list = `agent.list` with terminal statuses |
| Hub: subagents are not rows (A49, B1) | `session.tree`, `session.list { parent_session_id }`, `Session.child_count` proposed (agent-hub-research §10) | Keep children out of the default hub list (Claude parity, avoids 16 extra rows) but show a `↳ N` count on the parent row and `Tab` to expand a tree; counting children as "working" (A50) is already implied by their parent being `Running` |
| Teammates / teams (A61-A65) | `agent.delegate` to an existing child; no mailbox | Out of scope now. If added, a teammate is a child with `parent_session_id` plus a peer message method; the panel renders it the same way as other children |

### 3.3 Display rules to copy from the observation

1. **Spawn is one line, and returns at once.** `● Agent(<description>) <model>` then
   `⎿ Backgrounded agent (↓ to manage · ctrl+o to expand)` (B14). No child tool calls enter the
   parent transcript (B19).
2. **A panel under the prompt, always visible while any child runs.** One `main` row plus one row per
   child, 5 visible, `↓ N more` (B6). Row = marker, type, activity, right-aligned `elapsed · ↓ tokens`
   (B7). A child blocked on a shell or approval shows a structured state text instead of counters
   (B7). Order by start time (B21).
3. **A footer total, a drill-in, no sub-counts.** `N background tasks` pill, `Down` focuses it,
   `Enter` opens the dialog (B9, B10). Claude shows no running/waiting/done split; Craft can do better
   (3.4 item 4).
4. **The parent gets one wait line, not a spinner.** `✻ Waiting for N background agents to finish`,
   static (B17). The count falls as children finish.
5. **Completion is a notice, not a result dump.** `● Agent "<description>" finished · <elapsed>` (B16);
   the result reaches the model, and the parent's prose summarises it for the user.
6. **Wait/idle notice.** `is waiting on its own background work` appears when a child ended its turn
   but still owns running work (B16): Craft maps it to a child in `WaitingForInput` (children) or with
   non-terminal grandchildren.
7. **Child view = same view, different session.** The prompt rule shows the child title, composer says
   `Message @<type>…`, the panel stays (B13). In Craft this is `session.attach` to the child
   (`design.md` §3.2: `Tab`, `/back`).

### 3.4 Recommended TUI spec for child agents

**Inline block (transcript).**

```text
● Agent(Research: <task>)  sonnet-5.5 · worktree feat/x
  ⎿  Backgrounded child · ↓ to manage · ctrl+o to expand
```

- First line from the `AgentDelegation` item (`design.md` §3.1 row for `AgentDelegation`): glyph,
  `Agent(<title>)`, model, and `worktree <branch>` when `new_worktree` (not shown by Claude; cheap).
- Second line `⎿` states `Backgrounded child` or, for `await`, a live line `Running · <activity>`
  (foreground, one item that updates in place, like a running tool).
- A steering result prints the two B15 sentences adapted: `Queued for <child> at its next tool round`
  or `Resumed <child>`.
- Completion: `● Agent "<title>" finished · 3m 12s · 48.2k tokens · 31 tools` (Claude omits the last
  two; both are in `AgentNode` once added). Failure: `✘ Agent "<title>" failed · 1m 04s · <error kind>`
  and the failed row stays in the panel for 30 s (A25). A cancelled-by-user child shows `⊘ stopped`.
- Waiting notice: `● Agent "<title>" is waiting on its own background work · <elapsed>`, at most once
  per state change, not repeated every poll (Claude repeated it with new elapsed values; do not).
- Collapse: consecutive completion notices in one turn fold to `3 agents finished` when focus view or
  narrow terminals are on (A31).

**Panel (task panel under the prompt).** Visible while any child of the focused session is non-terminal
or failed within 30 s. Layout (width W):

```text
  ⏵⏵ <mode> · ← 2 agents · 18 background tasks · ↓ to manage
  ● main
  ◯ Research  <activity text>                         3h 31m 17s · ↓ 496.6k tokens
  ◯ Impl (+1) <activity text>                         3h 29m 25s · ↓ 306.2k tokens
  ▲ Impl      approval: <tool> · waiting 40s
  ↓ 11 more
```

- Marker `●` (viewed or main) / `◯` (others); glyph column may also show state: `▲` needs approval
  (`WaitingForApproval`), `✘` failed (kept 30 s), `⊘` cancelled, `✔` done (kept 5 s instead of
  removing at once, so the finish is visible; Claude removes it immediately and only flashes
  `/tasks to see subagents`, A25).
- Type column = agent definition name; `(+N)` = live descendants; activity = the child's last tool
  label or its `activity` line; right cells = elapsed from the delegation `created_at` (server
  timestamp, never a local timer; `Xh Ym Zs`) and received tokens (one decimal, `k`).
- A child waiting on approval or input shows a structured text and no counters (as B7).
- Max 5 rows (min(5, height/6)); `↓ N more`; `↑ N more` when scrolled. Keys (panel focused):
  `↑/↓` select, `Enter` open the child session, `x` stop (confirm if it owns a worktree with changes),
  `Esc` return focus to the prompt, `Down` from the prompt focuses the footer pill first
  (B9), `Ctrl+X Ctrl+K` stop all (press twice within 3 s).
- Keybinding scope: `component:agent_panel` with actions `agents.select_next`, `agents.open`,
  `agents.stop`, `agents.stop_all`, `agents.foreground`, `agents.dialog`. Do not bind bare `x` or `f`
  while the prompt has focus (A24: `x` types into the prompt there).

**Tasks dialog (`/tasks`, `Ctrl+T` per `design.md`).** Two groups: `Processes` (`process.list`, each
with its owner child) and `Agents` (`agent.list { recursive }`), then a collapsed
`Earlier in this session (N)` from terminal delegations (B10, B11). Row: `● <title> <model> <state>`;
cut at 50 columns. Selecting an agent row and `Enter` opens the **detail view**:

```text
  <title>
  <agent> · <elapsed> · <tokens> tokens · <tool count> tools · <model> · <branch>

  Progress
    <tool label>   (last 5, newest marked ›)
  Prompt
    <task_description, 2 lines>

  ← back · x stop · f foreground · Enter/Space close · Esc close
```

Source of `Progress`: the last five `ToolCall` items of the child (`agent.inspect.recent_items`, already
returned). Refresh by re-reading `agent.inspect` once a second while the view is open and a
`session.subscribe` event arrives; do not poll when closed.

**Hub.** Do not list children as rows by default (A49, B1). Add a `↳ N` marker next to the parent's
age and a `Tab`-expanded tree (agent-hub-research §10.6 `agents.toggle_children`); the peek view of a
parent shows a child summary block (the one thing Claude's peek lacks, B4):

```text
╭──────────────────────────────────────────────────────────╮
│ <last status sentence>                                    │
│ 3 running · 1 needs input · 12 done                       │
│  ◯ Impl: <task>      4m · 31k tokens                      │
│  ▲ Impl: <task>      approval: <tool> · waiting 40s       │
│ ❯ reply                                                   │
╰──────────────────────────────────────────────────────────╯
```

A child needing approval makes the **parent** row show `Needs input` with `approve <tool> in <child>`
(the root's approvers are the surface, `orchestration.md` §4). Counting running children as
"parent is working" (A50) is automatic because the parent stays `Running` or `WaitingForChildren`.

**Notifications.** Per-child events do not notify in the hub in Claude (A54). Craft: no hub toast per
child; the parent's footer shows `← N agents` as before; an in-session notice line is printed once per
child terminal event (3.4 inline). Bell/desktop notification only for the root session's own
`needs_input`/`completed`, plus one for "child needs approval" (the one case where a human is required).

**Animation budget (children).** Measured costs in 2.3. Rules:

| Element | Rule | Budget |
|---|---|---|
| Panel row marker | Static (`◯`/`●`); no per-row spinner (Claude has none) | 0 writes |
| Elapsed and token cells | Repaint only changed cells, at most 1 Hz per visible row; coalesce all rows into one frame; stop when the panel is hidden or the terminal is blurred | at most 1 write/s, 15 to 20 B per changed cell |
| Parent wait line | Static `✻`; count updates on child terminal events only | event-driven |
| Running inline block (foreground child) | Reuse the tool-running glyph blink (`◆`/`◇`, `design.md` §3.1) at the existing rate; none when reduced motion is on | existing tool budget |
| Hub parent row | Same six-glyph loop as any working row (about 120 ms/step, 1.4 s loop, one cell per write ~45 B) | 5 to 6 writes/s per hub only while a row has output |
| Reduced motion | Digits only, 2 s cadence, solid dot; no glyph cycling | 0.5 writes/s |
| Idle (all children waiting) | 0 bytes between events | 0 |

Elapsed values must come from server timestamps (`created_at`), so a reattach or a slow repaint never
shows a wrong time (the observed attached view lagged by seconds under load, B12).

### 3.5 Behavioural requirements that fall out of the study

1. Children start in the background by default; the parent turn must not block on them unless the call
   was `await` (A14). Waiting is a parked state with no lease (`orchestration.md` §2.1), shown as the
   static wait line.
2. The parent receives each child result **as an automated, labelled notification**, not as user
   input; instructions in a child report carry no authority and imitation of harness tags is escaped
   (A19, A20). Craft: wrap in a typed system item with `origin = child_report`, scan before the model
   sees it.
3. A child's final report is bounded and returned once; its intermediate calls stay in its own
   session (A2, B19). Parent-visible usage = child totals, rolled up per root (A39,
   `orchestration.md` §5).
4. Messaging a running child queues for its next tool round; a finished child resumes in the
   background with its full history and the tool set of its first run (A42). A user-stopped child is
   not auto-resumed by agent messages (A43).
5. Depth, fan-out and concurrency errors are tool results with text that tells the model not to retry
   (A34).
6. Cleanup: kept-when-dirty, removed-when-clean child worktrees (A47). Sweep older ones only through an
   explicit, logged maintenance task, never silently.
7. Failed/stopped children stay visible 30 s; successful ones leave with a notice (A25).
8. A restart must keep running children visible. Claude's "was carried into this session and not
   resumed" (A53) is the failure Craft must avoid: after a daemon restart a child is `Running` only if
   a worker holds its lease again, otherwise it is shown as `Interrupted` with a resume action, never
   silently completed.

### 3.6 Protocol and daemon gaps (map to agent-hub-research §10.12)

| # | Gap | Evidence | Proposed addition |
|---|---|---|---|
| G1 | `AgentNode` lacks `description` (short title), `model`, `usage`, `last_tool`, `activity`, `depth`, `run`, `worktree` | A57, B6, B7, B12 | Fields on `AgentNode` and in `agent.list` rows; `AgentEventPayload` gains `usage` and `activity` |
| G2 | `DelegationStatus` has no `needs_input` or `timed_out`, though `orchestration.md` §3 defines both; hub and panel need `needs_input` | B7 (structured waiting text), `orchestration.md` §3 | Add the two values; additive on the wire (`wire_enum!` unknown-value handling must be checked first) |
| G3 | `agent.progress` is an unsequenced stream notification | `events.md` | Keep for live text; add a sequenced `agent.updated` at state changes (spawned, needs_input, usage checkpoint every N tool calls) so a reconnecting client can rebuild the panel from durable history |
| G4 | No "message child" operation that picks queue vs resume | A42, B15 | Client-side routing over `turn.steer`/`turn.start`/`agent.delegate`, or a documented `agent.message` method returning `{ outcome: queued \| resumed, ... }` |
| G5 | No stop-all, no foreground/background switch | A24, A29, B11 | Client loops over `agent.cancel`; background switch is a parent-turn operation (`await` to `detached` conversion) that needs a defined state transition |
| G6 | `agent.spawn { new_worktree }` returns `unsupported` | agent-hub-research §10.12 item 5 | Implement; the panel and detail show the branch |
| G7 | No summary of children on `SessionSummary` | B1, B4 | `child_count`, `running_child_count`, `waiting_child_count` for the hub row and peek |
| G8 | Child report scanning and system-item origin | A19, A20 | Runtime change in `craft-runtime`, tested with an imitation-tag fixture |
| G9 | Tool-block data for the inline spawn line (model, branch, depth) | B14 | From the `AgentDelegation` item; add `model` and `worktree` to the item payload |

### 3.7 Risks and non-goals

- Do not copy Claude's repeated "waiting on its own background work" notice (B16): it repeats with a new
  elapsed value; one notice per transition is enough.
- Do not give children `(+N)` rows in the hub: Claude does not list them (A49) and 16 extra rows would
  bury the real sessions.
- Do not poll `agent.inspect` for every visible row; use `agent.list` plus events (agent-hub-research
  §10.5). The detail view alone may poll.
- Panel keys `x` and `f` are destructive or view-changing when focus is in the panel and must not
  leak into the prompt (A24).
- The attached-view repaint lag seen here (B12) is a host-load artefact; do not design to it, but do
  derive elapsed text from timestamps so lag cannot show wrong values.

---

## 4. Evidence summary

- **Documented** rows: 68 (A1 to A68), every row with a page and anchor.
- **Observed** rows: 23 (B1 to B23) plus measurements in 2.3 and `sub/13`.
- Not verifiable here (labelled Documented/Unverified in 2.4): foreground subagent rendering, nested tree
  drill-in, failed/stopped retention, `f`, `x`, typing into a child, colour tint, per-agent permission
  prompt, teammates, hub notification on completion.
- Corrections to earlier notes: none; `agent-hub-research.md` §3 already corrected the `Tab`
  popup (it lists agent definitions); the documentation keys table still says "browse all
  subagents" (A51).

## 5. Sources

Documented (read 2026-12-01 through the `.md` mirrors of the pages):
`https://code.claude.com/docs/en/sub-agents`, `.../agent-teams`, `.../agent-view`, `.../tools-reference`
(Agent tool behavior), `.../interactive-mode`, `.../commands`, `.../hooks` (`SubagentStart`,
`SubagentStop`, `TaskCreated`), `.../worktrees`, `.../costs`, `.../agent-sdk/subagents`,
`.../agent-sdk/typescript` (task messages, Agent output).
Observed: `docs/tui/research-captures/subagents/live-craft-session/01` to `13` (owner-authorised view of session `craft`).
Craft: `docs/architecture/orchestration.md`, `docs/api/requests.md`, `docs/api/events.md`,
`docs/tui/design.md`, `docs/tui/agent-hub-research.md`, `crates/craft-protocol/src/methods/agent.rs`,
`crates/craft-protocol/src/dto/agent.rs`.
