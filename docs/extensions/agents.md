# Custom agents

Craft runs delegated work in **child agents**: durable child sessions with their own history,
runtime, approvals and usage (`docs/architecture/orchestration.md`). The agent type of a child
(the `subagent_type` of the `delegate` tool, the `agent_id` of `agent.spawn` / `agent.delegate`)
selects its system prompt, tools and model. Besides the built-in types you can define your own
in Markdown files, in the same format as Claude Code's sub-agents, so one file works in both.

## 1. Where definitions live

| Source | Directories (first listed wins within a source) | Who controls it |
|---|---|---|
| Project | `<workspace>/.agents/agents/*.md`, `<workspace>/.claude/agents/*.md` | the repository |
| User | `~/.agents/agents/*.md`, `~/.claude/agents/*.md` (or `[agent.definitions] user_dirs`) | you |
| Built-in | `general-purpose`, `explore` (read-only), `plan` (read-only) | craft |

Precedence in a **trusted** workspace: project over user over built-in (a user `explore.md`
replaces the built-in `explore`). Names are compared without regard to ASCII case.

`.agents/agents/` is Craft's tool-neutral location (it mirrors `.agents/skills/`); Claude Code
reads only `.claude/agents/`.

Files are read when they are needed (each `delegate` call, each `agent.spawn`, each
`agent.definitions.list`), so an edit applies to the next child. A child that already runs keeps
the definition it started with: the definition is **snapshotted onto the child session**, so it
survives file edits and daemon restarts, and a remote worker never reads your files.

## 2. Trust

Project definitions are repository content. Like project skills, they are **untrusted** unless
you trust the workspace:

```toml
[agent.definitions]
trust_projects = true                 # every workspace, or:
trusted_workspaces = ["/home/me/src/my-repo"]
```

In an untrusted workspace a project definition

* is still listed (`trusted: false`) and usable under its own name;
* can **not** replace a user or built-in agent of the same name (reported as `shadow_refused`);
* keeps only read-only tools (`fs_read`, `fs_list`, `fs_glob`, `fs_grep`, `git_status`,
  `git_diff`, `git_log`, `delegation_status`), whatever its `tools` line says, and cannot
  delegate further.

Repository content can never change the trust decision.

## 3. File format

```markdown
---
name: reviewer
description: Reviews a change for bugs and missing tests. Use after editing code.
tools: Read, Grep, Glob, Bash
model: inherit
color: purple
maxTurns: 20
---
You are a code reviewer. Read the change, run the tests, and report findings
with file and line references. Do not modify files.
```

The body after the front matter is the agent's system prompt. Front matter fields:

| Field | Meaning in Craft |
|---|---|
| `name` (required) | 1 to 64 characters: letters, digits, `-`, `_`, `.`; starts with a letter or digit |
| `description` (required) | When to use the agent; shown to the delegating model and in `/agents` (cut at 1024 characters) |
| `tools` | Allow-list, a comma separated string or a YAML list. Absent: every tool the session allows. Present but nothing maps: **no** tools (never "all") |
| `disallowedTools` | Deny-list, same syntax; wins over `tools` |
| `model` | `inherit` (default) or a model id or alias, used unless the delegation names its own `model` |
| `effort` | `low`, `medium`, `high` (`xhigh` and `max` map to `high`) |
| `color` | `red`, `blue`, `green`, `yellow`, `purple`, `orange`, `pink`, `cyan`; tints the agent in clients (`activity.color`) |
| `maxTurns` | Most model calls per turn (the smaller of this and the runner's limit applies) |
| `isolation` | `worktree`: the child works in its own Git worktree by default |
| `skills` | Skills loaded for the agent |
| `permissionMode` | Recorded and listed, **not applied**: the child follows the session's approval policy |
| `hooks`, `mcpServers`, `memory`, `background`, `omitClaudeMd`, `initialPrompt`, `autoCompactWindow`, `experimental` | Accepted and ignored (`unsupported_field` note) |
| anything else | Ignored with an `unknown_field` warning |

### Tool names

Claude Code tool names map to Craft tools; Craft ids (`fs_read`) and MCP names
(`mcp__<server>__<tool>`, the same scheme in both products) pass through:

| Claude Code | Craft |
|---|---|
| `Read` | `fs_read` |
| `Write` | `fs_write` |
| `Edit`, `MultiEdit` | `fs_edit` |
| `Glob` | `fs_glob` |
| `Grep` | `fs_grep` |
| `LS` | `fs_list` |
| `Bash` | `shell_run`, `shell_bg_start`, `shell_bg_logs`, `shell_bg_stop` |
| `BashOutput` | `shell_bg_logs` |
| `KillShell`, `KillBash` | `shell_bg_stop` |
| `WebFetch` | `http_fetch` |
| `Agent`, `Task` (any parenthesised list is ignored, as in Claude Code) | `delegate`, `delegation_status`, `delegation_message` |
| `SendMessage` | `delegation_message` |

Other names (`WebSearch`, `NotebookEdit`, `TodoWrite`, ...) have no Craft equivalent and are
ignored with an `unknown_tool` warning. Scoped entries such as `Bash(git status:*)` are
**dropped** with a `scoped_tool_dropped` warning: mapping them to the whole tool would widen
what you allowed.

A tool outside the agent's list is not offered to the model, and a call to it is refused
without reaching the host (`tool is not available to this agent`).

## 4. Limits and safety of the loader

* YAML is parsed with `serde-saphyr` (pure safe Rust) under a budget: depth 16, 4,000 nodes,
  16 aliases and anchors, one document, duplicate keys refused. Alias bombs and deep nesting
  fail as `invalid_yaml`.
* A file is at most 96 KiB, its front matter 16 KiB and its body (system prompt) 64 KiB; at
  most 256 entries are read per directory.
* In project directories symbolic links are not followed and the directory must resolve inside
  the workspace.
* Texts shown to clients have terminal escape sequences and control characters removed;
  diagnostics never quote the file body.

## 5. Seeing what is loaded

`agent.definitions.list { session_id? }` returns the effective definitions of the session's
workspace (`agents`), the hidden or refused ones (`shadowed`), loader problems (`diagnostics`,
with `code` and `path`) and whether the workspace is trusted. The system prompt is not sent,
only its size (`prompt_bytes`). Without `session_id` it lists built-in and user definitions.
The TUI's `/agents` view and the agent hub's Tab popup are the intended consumers.

## 6. Delegation limits

`[agent.delegation]` bounds the tree (Claude Code defaults):

```toml
[agent.delegation]
max_depth = 3                 # three layers of children below the root session
max_children = 20             # live direct children of one session
max_live_descendants = 20     # live delegated agents in one session tree
default_timeout_seconds = 0   # wall-clock limit of a delegation that names none (0 = none)
max_timeout_seconds = 0       # cap of any requested timeout (0 = no cap)
sweep_interval_seconds = 5    # how often overdue delegations are timed out
```

A refused spawn is a tool error whose text tells the model not to retry
(`Concurrent subagent limit reached ...`, `Delegation depth limit reached ...`).

A child agent is an **equivalent session**: it inherits the settings it does not set (model,
tool lists, budgets) and is never narrowed against its parent. Its agent type's `tools` list is
that type's own tool set.
