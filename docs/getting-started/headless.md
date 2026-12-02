# Headless runs: `craft -p` and the launch flags

`craft -p "<prompt>"` runs **one turn** of the agent without the terminal UI:
it sends the prompt, prints the answer and exits with a documented exit code.
It is Craft's equivalent of Claude Code's print mode (`claude -p`), and the
flag names follow Claude Code where the concepts match.

Like every Craft client, `craft -p` is a protocol client of the daemon. The
session and the turn are daemon-owned and durable: the session can be
continued later from the TUI, from another `craft -p` run, or from any other
client.

```bash
craft -p "explain the build system of this repository"
git diff | craft -p "write a commit message for this diff"
craft -p "list the TODOs" --output-format json | jq -r .result
craft -p -c "now fix the first one" --permission-mode acceptEdits
craft -p -r ses_01J... "what did we decide about retries?"
```

## What a run does

1. **Connects** to the daemon (same endpoint and token rules as every other
   command, see [configuration](configuration.md)). When the local daemon is
   not running, `craft -p` starts it in the background exactly like
   `craft daemon start` would, and prints `starting the craft daemon` on
   stderr. `--no-autostart` turns this off (exit 3 instead). A daemon reached
   with `--url` is never started.
2. **Chooses the session**:
   * `--resume <id>` / `-r <id>`: that session (exit 5 if it does not exist);
   * `--continue` / `-c`: the most recently active top-level session of the
     current directory's workspace (exit 5 if there is none);
   * otherwise a **new session** in the current directory's workspace, tagged
     `headless`.

   The *workspace of the current directory* is the workspace whose working
   directory is the current directory, or else the deepest workspace that
   contains it. When no workspace exists, `craft -p` registers the directory:
   a project and a `local_directory` workspace named after the directory
   (announced on stderr). `--continue` never registers anything.
   `--workspace <wks_id>` picks a workspace explicitly.
3. **Applies** `--model`, `--tools` and `--disallowedTools` to the session:
   at creation for a new session, through `session.update` for a resumed one
   (the change is durable; the session keeps the new model).
4. **Runs the turn**: subscribes to the session's events, starts the turn
   (`turn.start` with an idempotency key), follows its events, answers
   approval requests (below), and stops at the turn's final event.
5. **Prints** the result in the chosen format and exits.

## Input

| Input | Behaviour |
|---|---|
| `craft -p "prompt"` | The prompt. |
| `echo text \| craft -p` | Standard input is the prompt. |
| `cat file \| craft -p "prompt"` | Standard input, a blank line, then the prompt. |
| `--input-format stream-json` | One user message per standard-input line; each one is a turn in the same session, run in order. Needs `--output-format stream-json`; no prompt argument. |

Standard input is read whenever it is not a terminal. If your standard input
is a pipe that never closes (some CI runners), add `< /dev/null`.

Accepted `stream-json` input lines (blank lines are skipped):

```json
{"type":"user","message":{"role":"user","content":"first message"}}
{"type":"user","message":{"content":[{"type":"text","text":"second"},{"type":"text","text":"message"}]}}
{"type":"user","text":"the short form"}
```

The run stops at standard-input EOF, or at the first turn that does not
succeed (with that turn's exit code). A producer can wait for each `result`
line before writing the next message.

## Options

| Option | Meaning |
|---|---|
| `-p`, `--print` | Headless mode. |
| `--output-format text\|json\|stream-json` | Default `text`; the global `--json` flag selects `json`. |
| `--include-partial-messages` | With `stream-json`: also emit live text deltas. |
| `--input-format text\|stream-json` | See [Input](#input). |
| `-c`, `--continue` | Continue the latest session of the current directory's workspace. |
| `-r`, `--resume <id>` | Resume this session (an id is required with `-p`). |
| `--model <model>` | Model of the session (new or resumed). |
| `--permission-mode <mode>` | How approval requests are answered; see [Approvals](#approvals). |
| `--allowedTools <tools>` | Tools whose approval requests are approved. |
| `--disallowedTools <tools>` | Tools removed from the session (`tool_permissions.deny`). |
| `--tools <tools>` | Only these tools are available (`tool_permissions.allow`). |
| `--max-turns <n>` | Stop after `n` model round trips (exit 12). |
| `--append-system-prompt <text>` | Instructions for a **new** session (`initial_instructions`). The current daemon rejects them (exit 7); kept so scripts work once it supports them. |
| `--workspace <wks_id>` | Use this workspace instead of the current directory's. |
| `--no-autostart` | Never start the daemon. |

Tool lists are repeatable and comma or space separated. Craft tool ids
(`fs_read`, `shell_run`, MCP ids such as `mcp:github/create_issue`) are used
as given; Claude Code names are mapped:

| Claude Code | Craft tools |
|---|---|
| `Bash` | `shell_run`, `shell_bg_start`, `shell_bg_logs`, `shell_bg_stop` |
| `Read` | `fs_read` |
| `Write` | `fs_write` |
| `Edit`, `MultiEdit` | `fs_edit` |
| `Glob` / `Grep` / `LS` | `fs_glob` / `fs_grep` / `fs_list` |
| `WebFetch` | `http_fetch` |

Permission patterns such as `Bash(git log:*)` are refused (exit 2): Craft's
session tool lists name whole tools.

## Approvals

The daemon applies its configured permission policy first: requests the policy
allows or denies never reach a client. A request that still needs a person
reaches `craft -p`, which has none, so it is **decided immediately** through
`permission.approve` / `permission.reject`, with a comment naming the flag that
decided it (visible in the audit trail and in `craft permission list
--status approved`). A headless run never waits silently.

| `--permission-mode` | A request that needs a person |
|---|---|
| `default` | Rejected; the turn is cancelled; exit **11** (`approval_required`). |
| `acceptEdits` | Approved when it asks only for `filesystem_read` / `filesystem_write`; otherwise as `default`. |
| `bypassPermissions` | Approved (scope `once`). |
| `dontAsk` | Rejected; the model is told and the turn continues. |
| `plan` | The daemon enforces it: the run sets the session's `plan` permission mode (`session.set_permission_mode`), so every mutating action is denied by the daemon and the model is told; a read that still needs approval is approved. The previous mode is restored when the run ends. A daemon without permission modes: exit 7. |

A tool named in `--allowedTools` is approved in every mode. Each rejection is
listed in the result's `permission_denials`.

`plan` is a daemon-enforced session mode; the other modes are this
client-side mapping (the daemon's `accept_edits` and `bypass` modes need
approval rights and, for `bypass`, the operator switch
`permissions.allow_bypass_mode`, so `craft -p` does not rely on them). Approval requests of **child agents** belong to
the child sessions and are not answered by the run (see
[Remaining work](#remaining-work)).

## Ending a turn

* **Ctrl-C** (or SIGTERM) asks the daemon to interrupt the turn
  (`turn.interrupt`), waits up to 15 s for the turn to stop, prints the result
  (`subtype: interrupted`) and exits 130. A second Ctrl-C stops waiting at
  once. The session stays resumable.
* **`--max-turns n`**: when the turn is about to start model call `n + 1`, the
  turn is interrupted; exit 12.
* An approval that cannot be given cancels the turn (`turn.cancel`); exit 11.
* A lost connection that cannot be re-established ends the run with exit 3;
  the turn keeps running in the daemon (`craft turn inspect <id>`).

## Output formats

### `text`

Only the text of the turn's last assistant message, followed by a newline. On
failure nothing is printed on stdout; the error is on stderr.

### `json`

One result object (the same object as the last `stream-json` line):

```json
{"type":"result","subtype":"success","is_error":false,"schema_version":1,
 "session_id":"ses_01J...","turn_id":"trn_01J...","status":"completed",
 "result":"Hello from the model.","num_turns":1,"duration_ms":1840,
 "usage":{"input_tokens":12,"output_tokens":7},
 "total_cost_usd":0.0015,"cost":{"currency":"USD","micros":1500},
 "permission_denials":[]}
```

| Field | Meaning |
|---|---|
| `subtype` | `success`, `error_during_execution`, `error_approval_required`, `error_max_turns`, `interrupted`. |
| `is_error` | False only for `success`. |
| `schema_version` | Output schema version (1). |
| `session_id`, `turn_id` | Pass `session_id` to `--resume`. |
| `status` | Final turn status as the daemon records it (`completed`, `failed`, `cancelled`, `interrupted`, ...). |
| `result` | Text of the turn's last assistant message (may be empty). |
| `num_turns` | Model round trips of the turn (completed provider invocations). |
| `duration_ms` | Wall-clock time from starting the turn to its end. |
| `usage` | `input_tokens`, `output_tokens`, and `cached_tokens` / `reasoning_tokens` when reported. |
| `total_cost_usd` | Cost in USD when the daemon reports a USD cost, else `null`. |
| `cost` | `{currency, micros}` as reported, or `null`. |
| `permission_denials` | `[{approval_id, tool_name?, action}]` for each request this run rejected. |
| `error` | Absent on success; `{kind, message}`: the daemon's error kind for a failed turn, or the exit-code name (`approval_required`, `max_turns`, `interrupted`). |

### `stream-json`

Newline-delimited JSON: one object per line, each with a `type` (and for some,
a `subtype`). Lines derived from a durable event carry its `event_sequence`,
so a consumer can de-duplicate. Fields are only ever added; unknown `type`s
must be skipped.

| `type` / `subtype` | When | Fields |
|---|---|---|
| `system` / `init` | First line of the run | `schema_version`, `craft_version`, `session_id`, `resumed`, `workspace_id`?, `project_id`?, `cwd`?, `model`?, `provider`?, `permission_mode`, `allowed_tools` |
| `user` | The turn started | `session_id`, `turn_id`, `item_id`, `text` |
| `system` / `status` | `turn.queued`, `turn.started` | `session_id`, `turn_id`, `status`, `event_sequence` |
| `stream_event` | Live text delta (`--include-partial-messages` only; never replayed, may be lost) | `event: "text_delta"`, `session_id`, `turn_id`, `item_id`, `offset`, `text` |
| `assistant` | A final assistant message (`item.completed`) | `session_id`, `turn_id`, `item_id`, `text`, `model`?, `event_sequence` |
| `tool_use` | A tool call (`item.completed`, kind `tool_call`) | `session_id`, `turn_id`, `item_id`, `tool_call_id`, `tool_name`, `input`, `event_sequence` |
| `tool_result` | A tool result | `session_id`, `turn_id`, `item_id`, `tool_call_id`, `is_error`, `output`, `truncated`, `event_sequence` |
| `permission` / `requested`, `approved`, `rejected`, `expired` | `permission.*` events | `session_id`, `turn_id`, `approval_id`, `action`, `risk_level`, `permissions`, `tool_name`?, `decided_by`? (`craft -p` when this run decided), `reason`?, `event_sequence` |
| `system` / `connection` | The connection dropped, came back, or history was skipped | `session_id`, `state` (`reconnecting`, `reconnected`, `resynced`), `detail` |
| `result` | End of each turn | The `json` result object. |

Example (`--include-partial-messages`):

```json
{"type":"system","subtype":"init","schema_version":1,"craft_version":"0.1.0","session_id":"ses_01J...","resumed":false,"workspace_id":"wks_01J...","project_id":"prj_01J...","cwd":"/home/me/repo","model":"claude-sonnet","provider":"anthropic","permission_mode":"default","allowed_tools":[]}
{"type":"user","session_id":"ses_01J...","turn_id":"trn_01J...","item_id":"itm_01J...","text":"Say hello."}
{"type":"system","subtype":"status","session_id":"ses_01J...","turn_id":"trn_01J...","status":"running","event_sequence":41}
{"type":"stream_event","event":"text_delta","session_id":"ses_01J...","turn_id":"trn_01J...","item_id":"itm_01J...","offset":0,"text":"Hello from "}
{"type":"assistant","session_id":"ses_01J...","turn_id":"trn_01J...","item_id":"itm_01J...","text":"Hello from the model.","event_sequence":44}
{"type":"result","subtype":"success","is_error":false,"schema_version":1,"session_id":"ses_01J...","turn_id":"trn_01J...","status":"completed","result":"Hello from the model.","num_turns":1,"duration_ms":1840,"usage":{"input_tokens":12,"output_tokens":7},"total_cost_usd":0.0015,"cost":{"currency":"USD","micros":1500},"permission_denials":[]}
```

`input` and `output` are model and tool output: treat them as untrusted data.
The serde types are `crates/craft-cli/src/commands/headless/schema.rs`; the
schema is pinned by `stream_json_lines_are_stable` (unit) and
`stream_json_is_a_stable_ndjson_event_stream` (end to end).

## Exit codes

| Code | Name | Meaning |
|---|---|---|
| 0 | `ok` | The turn completed. |
| 1 | `error` | Any other failure. |
| 2 | `usage` | Invalid flags or input (checked before connecting: nothing is created). |
| 3 | `connection` | The daemon is unreachable (and was not, or could not be, started). |
| 4 | `auth` | Authentication failed. |
| 5 | `not_found` | `--resume` names an unknown session; `--continue` finds none; daemon executable not found. |
| 6 | `conflict` | The session already runs a turn. |
| 7 | `unsupported` | `--permission-mode plan` against a daemon without permission modes, `--append-system-prompt`, or another feature the daemon lacks. |
| 10 | `turn_failed` | The turn failed, or was cancelled or interrupted by someone else. |
| 11 | `approval_required` | An approval request needed a person (see [Approvals](#approvals)). |
| 12 | `max_turns` | `--max-turns` was reached. |
| 130 | `interrupted` | Ctrl-C; the turn was interrupted. |

The full table for every command is in [CLI output](../api/cli-output.md).

## Launch flags without `-p`

The same flags open the terminal UI on a session:

| Command | Opens |
|---|---|
| `craft` | The TUI (start screen). |
| `craft -c` | The latest session of the current directory's workspace (exit 5 if none). |
| `craft -r <id>` | That session (exit 5 if it does not exist). |
| `craft -r` | The TUI's session picker. |
| `craft -c --model <m>` / `craft -r <id> --model <m>` | The session, switched to model `m` first. |

`--model`, `--tools`, `--disallowedTools` and `--workspace` need `-c` or `-r`
without `-p`. A prompt argument without `-p` is refused (the TUI cannot take an
initial prompt yet). Launch flags cannot be combined with a subcommand. The TUI
never starts the daemon implicitly.

## Remaining work

* **Daemon approval modes**: `plan` uses the daemon's session mode;
  `acceptEdits` and `bypassPermissions` remain client-side mappings.
* **Child-agent approvals** are not answered by the run; a delegated agent
  that asks for approval blocks until someone decides (`craft permission
  list`).
* `--append-system-prompt`: the daemon rejects `initial_instructions`
  (`session.create`) today.
* `--session-id` (choosing the id of a new session) is not offered: the
  protocol assigns ids. `--add-dir` is not offered: a workspace has one
  working directory.
* `--max-turns` is enforced by the client (interrupt before the next model
  call); the tools of the last allowed round have already run.
* Print mode does not wait for background processes the turn started; they are
  daemon-owned and keep running (`craft process list <session>`).
* `--json-schema` (structured output) and budget caps (`--max-budget-usd`) are
  not offered.
