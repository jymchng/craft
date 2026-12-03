# CLI output and exit codes (`craft`)

The `craft` executable (`crates/craft-cli`) is a protocol client. Its output
and exit codes are a stable interface for scripts: fields are only ever
added, exit codes never change meaning. The serde structs behind this page
live in `crates/craft-cli/src/output/schema.rs`.

## Streams

| Stream | Content |
|---|---|
| stdout | The result. Human text by default; with `--json` exactly one JSON document per one-shot command, or one JSON document per line (NDJSON) for streaming commands. |
| stderr | Notes, progress and errors. `--quiet` drops notes; errors are always printed. |

Colors are used only when stdout is a terminal, and never with `--json`,
`--no-color` or a non-empty `NO_COLOR` environment variable. Text that comes
from the daemon is stripped of control characters before it is put in a
table, so a session title cannot inject terminal escape sequences. Process
output (`craft process logs`) and daemon logs are printed verbatim.

Timestamps are relative in human output (`5m ago`) and RFC 3339 UTC in JSON.

## Exit codes

| Code | Name (`error.code`) | Meaning |
|---|---|---|
| 0 | `ok` | Success. |
| 1 | `error` | Any failure without a more specific code (including failed `doctor` checks and an invalid configuration). |
| 2 | `usage` | Invalid command line; also arguments the client or the server rejected as invalid (`validation`, `invalid_params`, wrong id prefix, unusable cursor). |
| 3 | `connection` | The daemon is not running or the connection failed; server kind `unavailable`. `craft daemon status` exits 3 when the daemon is not running. |
| 4 | `auth` | Authentication or authorization failed (`authentication`, `authorization`, `raw_payload_access_denied`), an unusable token file, or a socket that is not private to the current user. |
| 5 | `not_found` | The addressed resource does not exist (`not_found`, `artifact_unavailable`); also a daemon executable or log file that cannot be found. |
| 6 | `conflict` | The request conflicts with the current state (`session_conflict`, `idempotency_conflict`); a daemon that is already running; another `craft daemon` command in progress. |
| 7 | `unsupported` | The daemon, transport or platform does not support the operation (`method_not_found`, `unsupported_capability`, `unsupported_protocol_version`, no TLS in this build). |
| 8 | `timeout` | A deadline elapsed (`--timeout`, `--wait-timeout`, daemon start or stop). |
| 10 | `turn_failed` | `craft -p`: the turn ended `failed`, or was cancelled or interrupted by someone else. |
| 11 | `approval_required` | `craft -p`: the turn needed an approval the run's `--permission-mode` / `--allowedTools` do not give; the request was rejected and the turn cancelled. |
| 12 | `max_turns` | `craft -p`: `--max-turns` was reached; the turn was interrupted. |
| 130 | `interrupted` | Ctrl-C (or SIGTERM) ended a streaming command; for `craft -p` the turn was interrupted through the protocol first. |

A reader of stdout that goes away (`craft session list | head -1`) ends the
command quietly with exit code 0.

## Errors

Human form, on stderr:

```text
error: no such session
  kind: not_found
  correlation id: cor-7f3a
  hint: check the id; list commands print valid ids
```

`kind` is the server's error taxonomy kind ([errors.md](errors.md)) and
`correlation id` identifies the failed request in the daemon log. Both are
present only when the daemon produced the error.

With `--json`, one line on stderr (stdout stays empty):

```json
{"schema":"craft.cli/v1","error":{"code":"not_found","exit_code":5,"message":"no such session","kind":"not_found","correlation_id":"cor-7f3a","hint":"check the id; list commands print valid ids"}}
```

| Field | Type | Notes |
|---|---|---|
| `error.code` | string | Name from the exit code table. |
| `error.exit_code` | integer | The process exit status. |
| `error.message` | string | Human-readable. Do not match on it. |
| `error.kind` | string, optional | Server error kind. |
| `error.correlation_id` | string, optional | Correlation id of the failed request. |
| `error.hint` | string, optional | What to do about it. |

Error output never contains tokens: a token is only ever read from a file or
the environment, and only file *paths* are reported.

`craft -p` (headless print mode) has its own output formats (`text`, `json`,
`stream-json`) and schema, documented in
[getting-started/headless.md](../getting-started/headless.md); it does not use
the envelope below.

## One-shot commands: the envelope

```json
{"schema":"craft.cli/v1","command":"session.list","data":{"items":[],"next_cursor":"c2"}}
```

| Field | Notes |
|---|---|
| `schema` | Always `craft.cli/v1`. |
| `command` | Dotted command name (table below). |
| `data` | The command-specific result. |

For a command that is one protocol call, `data` is **exactly the result of
that protocol method** as documented in [requests.md](requests.md); the CLI
adds and removes nothing.

| Command | `command` | `data` |
|---|---|---|
| `craft project create\|inspect` | `project.create`, `project.inspect` | result of `project.create` / `project.get` |
| `craft project list` | `project.list` | result of `project.list` |
| `craft workspace create\|inspect\|list` | `workspace.*` | result of `workspace.create` / `workspace.get` / `workspace.list` |
| `craft session create\|resume\|fork\|archive\|unarchive\|interrupt\|cancel\|terminate` | `session.<verb>` | result of the method of the same name |
| `craft session list` | `session.list` | result of `session.list` |
| `craft session transcript` | `session.transcript` | result of `transcript.get` |
| `craft session events` | `session.events` | result of `event.list` |
| `craft session tree` | `session.tree` | result of `session.tree` |
| `craft session inspect` | `session.inspect` | [`SessionInspectOutput`](#sessioninspectoutput) |
| `craft session send`, `craft turn start` | `session.send`, `turn.start` | [`SendOutput`](#sendoutput) |
| `craft turn list\|inspect\|interrupt\|cancel\|steer` | `turn.<verb>` | result of `turn.list` / `turn.get` / `turn.interrupt` / `turn.cancel` / `turn.steer` |
| `craft agent list\|inspect` | `agent.list`, `agent.inspect` | result of `agent.list` / `agent.inspect` |
| `craft process list\|inspect` | `process.list`, `process.inspect` | result of `process.list` / `process.get` |
| `craft permission list\|approve\|reject` | `permission.<verb>` | result of the method of the same name |
| `craft provider list`, `craft model list` | `provider.list`, `model.list` | result of the method of the same name |
| `craft execution inspect` | `execution.inspect` | result of `execution.get` |
| `craft execution trace` | `execution.trace` | result of `execution.timeline`, filtered to the execution |
| `craft replay create\|inspect\|start\|cancel\|compare` | `replay.<verb>` | result of `replay.create` / `replay.get` / `replay.start` / `replay.cancel` / `replay.compare` |
| `craft diagnostics [area]` | `diagnostics.run` | result of `diagnostics.run` |
| `craft diagnostics session` | `diagnostics.session` | result of `diagnostics.session` |
| `craft diagnostics export` | `diagnostics.export` | [`ExportOutput`](#exportoutput) |
| `craft version` | `version` | [`VersionOutput`](#versionoutput) |
| `craft init` | `init` | [`InitOutput`](#initoutput) |
| `craft doctor` | `doctor` | [`DoctorOutput`](#doctoroutput) |
| `craft config show\|validate\|profiles\|migrate` | `config.<verb>` | [`ConfigShowOutput`](#config-outputs) etc. |
| `craft daemon start\|stop\|restart` | `daemon.start`, `daemon.stop` | [`DaemonActionOutput`](#daemonactionoutput) |
| `craft daemon status` | `daemon.status` | [`DaemonStatusOutput`](#daemonstatusoutput) |
| `craft daemon install\|uninstall` | `daemon.install`, `daemon.uninstall` | [`DaemonServiceOutput`](#daemonserviceoutput) |

`craft completions <shell>` and `craft daemon logs` print raw text also with
`--json` (a script to install, and log lines).

List commands accept `--limit` and `--cursor`; when `data.next_cursor` is
present, pass it back unchanged with `--cursor` for the next page.

## Streaming commands: NDJSON

Each line is `{"type": <kind>, "data": <payload>}`.

| Command | Line types, in order |
|---|---|
| `craft session attach` | `attached` (result of `session.attach`), then `event` (an `EventEnvelope`, [events.md](events.md)) in sequence order, `live` (`{head_sequence}`) when the replay is complete, and finally `detached` (`{last_sequence, interrupted}`). Connection trouble appears as `reconnecting` (`{attempt, cause}`), `reconnected` (`{resumed_after}`) and `resynced` (`{last_event_sequence}`): a consumer is always told that the stream was interrupted and where it continues. |
| `craft session send --wait`, `craft turn start --wait` | `started` (a `SendOutput`), then `event` lines until the turn's final event, then the one-shot envelope with the final `SendOutput` as the last line. |
| `craft process logs` | `chunk` (a `LogChunk`) per piece of output, then `end` (`{next_offset, status}`). |
| `craft permission list --watch` | `approval` (an `ApprovalRequest`) when a request first appears and whenever its status changes. |

`craft session attach` without `--follow` replays from `--after` (default 0:
the whole history) and exits 0 at the `live` marker. With `--follow` it
starts at the head unless `--after` is given, and runs until Ctrl-C, which
detaches (exit 130) and **never** affects the session. Every `event` has a
`sequence`; to resume exactly where a stream stopped, pass the last one with
`--after`.

## Command-specific schemas

### VersionOutput

| Field | Type | Notes |
|---|---|---|
| `client.name` | string | `craft` |
| `client.version` | string | Package version. |
| `client.protocol` | `{min, max}` | Protocol versions the client speaks. |
| `server` | object or null | Null when no daemon answered. |
| `server.version` | string | Daemon version. |
| `server.protocol` | `{min, max}` | Protocol versions the daemon speaks. |
| `server.negotiated_protocol_version` | integer | The version used on this connection. |
| `server.endpoint` | string | Where the client connected (URLs without userinfo or query). |
| `server_unreachable` | string, optional | Why `server` is null. |

`craft version` exits 0 whether or not a daemon is reachable.

### InitOutput

| Field | Type | Notes |
|---|---|---|
| `dry_run` | boolean | |
| `config_file` | string | The user configuration file. |
| `items[]` | `{role, path, status}` | `role`: `config_dir`, `data_dir`, `state_dir`, `log_dir`, `runtime_dir`, `config_file`. `status`: `created`, `exists`, `would_create`. |

### Config outputs

`ConfigShowOutput`:

| Field | Type | Notes |
|---|---|---|
| `config` | object | The resolved configuration. Credentials appear as references (`{"env": "NAME"}`); any other value under a secret-looking key is `[REDACTED]`; URLs are shown without userinfo and query. |
| `layers[]` | `{layer, source, loaded}` | Lowest precedence first. |
| `provenance[]` | `{path, layer, source, shadowed[]}` | Only with `--provenance`. |
| `diagnostics[]` | `{severity, path, message, hint?}` | Warnings found while loading. |

`ConfigValidateOutput`: `valid` (boolean), `errors`, `warnings` (counts),
`diagnostics[]` and `layers[]` as above. The command exits 1 when `valid` is
false; the envelope is still printed.

`ConfigProfilesOutput` (`craft config profiles`, ADR 0031): `profiles[]`
(`name`, `description?`, `selected`, `sources[]` as `layer: source`,
`keys[]` as `{key, scope}` with scope `session`, `client` or `daemon`,
`ignored_keys[]` (daemon-scoped, ignored for a session), `problems[]` as
diagnostics), `selected?`, `selected_by?` (`--profile`, `CRAFT_PROFILE`,
`default_profile`) and `diagnostics[]` (findings not about one profile).

`ConfigMigrateOutput`: `file`, `from_version`, `to_version`, `migrated`,
`steps[]`, `written`, `backup` (path, when written), `output` (the migrated
text, dry run only).

### DoctorOutput

| Field | Type | Notes |
|---|---|---|
| `ok` | boolean | No failure (with `--strict`: and no warning). The command exits 1 when false. |
| `counts` | `{ok, warn, fail, skip}` | |
| `checks[]` | `{id, status, summary, hint?}` | `status`: `ok`, `warn`, `fail`, `skip`. |

Check ids: `paths.config_dir`, `paths.data_dir`, `paths.state_dir`,
`paths.runtime_dir`, `config.file`, `config.valid`, `server.auth.token`,
`providers`, `providers.<name>`, `tools.git`, `tools.docker`,
`daemon.binary`, `daemon.state`, `daemon.files`, `daemon.connect`,
`remote.diagnostics`, and `remote.<area>.<code>` for each finding of the
daemon's `diagnostics.run`.

### DaemonStatusOutput

| Field | Type | Notes |
|---|---|---|
| `state` | string | `running`, `starting`, `stopped`, `stale`. |
| `managed` | boolean | The daemon's pid file identifies a live process. |
| `pid` | integer or null | From the daemon's pid file, only when that process is alive and did not start after the file was written. |
| `uptime_secs`, `health` | from `system.health` | Null when not running. |
| `server_version`, `protocol` | from `system.version` | |
| `active_sessions` | integer or null | Sessions that are queued, running, waiting or recovering. |
| `active_sessions_truncated` | boolean | The count is a lower bound. |
| `socket`, `pid_file`, `log_file` | string | |
| `notes[]` | string | Stale files and other explanations. |

### DaemonActionOutput

| Field | Type | Notes |
|---|---|---|
| `action` | string | `start`, `stop`, `restart`. |
| `result` | string | `started`, `stopped`, `not_running`, `exited` (foreground). |
| `pid` | integer or null | |
| `stop_method` | string, optional | `graceful`, `sigterm`, `sigkill`. |
| `socket`, `log_file` | string | |
| `cleaned[]` | string | Stale files that were removed, each with the reason. |

### DaemonServiceOutput

`action` (`install`, `uninstall`), `manager` (`systemd`, `launchd`,
`unsupported`), `path`, `definition` (install only), `changed`, `dry_run`,
`next_steps[]` (commands for the user; the CLI never runs them).

### SessionInspectOutput

| Field | Source |
|---|---|
| `session` | `Session` from `session.get` |
| `current_turn` | `Turn` from `turn.get`, or null |
| `runtime` | `Runtime` from `runtime.get`, or null |
| `agents[]` | `AgentNode` from `agent.list` |
| `pending_approvals[]` | `ApprovalRequest` from `permission.list` (status `pending`) |
| `recent_events[]` | `EventEnvelope` from `event.list`, newest first |
| `unavailable[]` | `part: reason` for each part the daemon could not provide |

Only a failing `session.get` fails the command; the other parts degrade to
`unavailable`.

### SendOutput

| Field | Type | Notes |
|---|---|---|
| `turn` | `Turn` | The started turn; its final state when `--wait` saw it finish. |
| `input_item` | `Item` | The user message. |
| `idempotency_key` | string | The key that was sent. Repeat the command with `--idempotency-key <key>` to retry without starting a second turn. |
| `idempotent_replay` | boolean | The server answered from its idempotency record. |
| `completed` | boolean | `--wait` saw the turn reach a final state. |

With `--wait` the command exits 0 only when the turn ended as `completed`.

### ExportOutput

`bundle` (`DiagnosticBundleInfo` from `diagnostics.export`), `written_to`
(path, with `--out`), `bytes`. Bundles are sanitized unless `--include-raw
--reason <text>` is given, and the daemon decides whether the principal may
have raw payloads. The output file is created with mode `0600` and an
existing file is never overwritten.
