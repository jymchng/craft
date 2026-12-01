# Claude Code subagents: how they spawn and how they are displayed

- Status: **in progress** (sections are committed as they are finished)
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

### 1.11 What the documentation does not say

- No page describes the exact glyphs, colours or one-line layout of a subagent row in the panel
  or of the Agent tool block in the transcript (Part B supplies those).
- No page gives the token or elapsed counter format shown on a running subagent (the SDK
  `usage {total_tokens, tool_uses, duration_ms}` is the data source; the layout is not documented).
- No page says how the footer counts several running subagents.
- The hub peek view is documented for "the session's most recent output" only; nothing about
  subagents.
