# Configuration

craft is configured with TOML files, environment variables and command-line
overrides, merged in a fixed order. The implementation lives in the
`craft-config` crate (`ConfigLoader`, `CraftConfig`, `CraftPaths`).

Configuration never contains secret values. Credentials are referenced
(environment variable, OS keyring entry, or file) and resolved at the point of
use. See [Credential references](#credential-references).

## Precedence

Layers are merged from lowest to highest precedence; a later layer wins.

| # | Layer | Source |
|---|-------|--------|
| 1 | Built-in defaults | Compiled into the binary |
| 2 | System | `/etc/craft/config.toml` (macOS: `/Library/Application Support/craft/config.toml`, Windows: `%PROGRAMDATA%\craft\config.toml`) |
| 3 | User | `$XDG_CONFIG_HOME/craft/config.toml`, else `~/.config/craft/config.toml` (see [Directories](#directories) for macOS and Windows) |
| 4 | Project | `<project root>/.craft/config.toml` |
| 5 | Workspace | `<workspace root>/.craft/workspace.toml` |
| 6 | Profile | The selected [configuration profile](#configuration-profiles) (`[profiles.<name>]`) |
| 7 | Session | Overrides supplied when a session is created |
| 8 | Environment | `CRAFT_<SECTION>__<KEY>` variables |
| 9 | CLI | `--set section.key=value` |

Merge semantics:

* **Tables are merged key by key** (deep merge). A layer only needs to set what
  it wants to change.
* **Everything else is replaced**, including arrays. A user file with
  `execution.env_passthrough = ["A"]` fully replaces the system file's list; it
  does not append.
* A layer that replaces a table with a scalar (or the reverse) replaces it
  wholesale.

The loader takes an explicit list of sources, so embedding applications and
tests choose exactly which files are read; nothing touches the real home
directory unless the caller adds it (`ConfigLoader::standard` does).

### Trust model for project and workspace layers

Project and workspace files live inside repositories, which may be untrusted.
Unless the caller explicitly opts in (`ConfigLoader::trust_repository_layers`),
these layers may set **only** the sections `agent` and `session` (and
`config_version`). Any other section is dropped with a warning diagnostic. This
prevents a cloned repository from enabling an MCP server (which runs a command),
changing the permission policy, redirecting a provider's `base_url`, or opening a
network listener.

The same allow-list applies to every `[profiles.<name>]` table such a file
defines (plus the profile's `description`), and `default_profile` in such a
file is ignored with a warning: a repository can neither select which of the
user's profiles is active nor use a profile to reach a section it may not set.

## Configuration profiles

A **configuration profile** is a named partial configuration you switch to
with one flag, for example `work`, `local-models`, `cautious` or `fast`
(ADR 0031). It is not an *agent profile* (the definition of an agent type,
`configuration.agent_profile` on a session).

```toml
default_profile = "work"            # optional

[profiles.work]
description = "Day job: hosted models"
agent.default_provider = "anthropic"
agent.default_model = "claude-sonnet-4-5"

[profiles.cautious]
description = "Read-only planning"
permissions.default_mode = "plan"
agent.default_reasoning_effort = "high"

[profiles.fast]
agent.default_model = "claude-haiku-4-5"
agent.default_reasoning_effort = "low"
```

* Inside `[profiles.<name>]` the keys are those of the top level, except
  `config_version`, `default_profile` and `profiles` (no nesting). The one
  extra key is `description`. Names are 1 to 64 letters, digits, `_` or `-`.
* A profile can also be one file, `<config dir>/profiles/<name>.toml`, whose
  top level is the profile's content. It belongs to the user layer and is
  merged over the user file's `[profiles.<name>]`.
* Definitions merge like every table: key by key across layers, so a project
  file can refine the user's `work` profile for one repository (within the
  trust rules above).

**Selection**, highest first: the session's own choice (`profile` on
`session.create`, `session.set_profile`), `craft --profile <name>`, the
`CRAFT_PROFILE` environment variable, then `default_profile`. The daemon
accepts `craft-daemon --profile` and its own `CRAFT_PROFILE` the same way; a
session created without a profile gets the daemon's selection. An unknown name
is an error that lists the names that exist. With no profile selected and the
two keys below unset, nothing changes.

**Precedence of values.** The profile is a layer between the files and the
overrides (see [Precedence](#precedence)): it beats every file, and
`CRAFT_*` variables and `--set` still beat it. `craft config show --provenance`
names the layer `profile` and the source ``profile `fast` ``.

**Scopes.** Every key a profile sets is applied in one of three places:

| Scope | Keys | Applies |
|---|---|---|
| Session | `agent.default_provider`, `agent.default_model`, `agent.default_reasoning_effort`, `permissions.default_mode` | To each session that uses the profile. |
| Client | `tui.*` | In the client process started with the profile. |
| Daemon | Everything else | Only when the daemon itself starts with the profile (a restart). |

A session's profile applies **only its session-scoped keys**; daemon-scoped
keys are ignored with a warning (`profile.list` `ignored_keys`,
`craft config profiles`, and stderr when `craft --profile` selects such a
profile). The values are **copied into the session** when the profile is
applied (`configuration.provider`, `.model`, `.reasoning_effort`, the
permission mode, and the name as `configuration.profile`); explicit values in
the request win. Later edits of the profile do not change existing sessions;
`session.set_profile` re-applies one. Child sessions and forks inherit their
parent's profile and values unless they set their own; nothing is narrowed
against the parent.

**Validation.** Every defined profile is checked like the top level (unknown
keys, literal secrets, types) and with the profile applied (for example a
profile that sets `server.allow_remote = true` without token authentication).
Findings carry the path `profiles.<name>.<key>`. A profile that is not
selected only produces warnings; once selected, its errors are errors.
`craft config validate` and `craft-daemon --check` report them;
`craft config profiles` lists the profiles with their keys, scopes and
problems.

## Environment variables

Variables are named `CRAFT_` followed by the key path, with `__` (double
underscore) separating nesting levels. Names are lower-cased.

```text
CRAFT_SERVER__PORT=9000                                  -> server.port
CRAFT_SERVER__BACKGROUND__LEASE_TTL_SECONDS=60           -> server.background.lease_ttl_seconds
CRAFT_EXECUTION__ENV_PASSTHROUGH='["PATH","LANG"]'       -> execution.env_passthrough
```

* Values are parsed as TOML (`true`, `42`, `"text"`, `["a","b"]`); anything that
  does not parse is treated as a plain string. To force a string that looks like
  another type, quote it: `CRAFT_AGENT__DEFAULT_MODEL='"123"'`.
* Only names containing `__` are configuration keys. Variables such as
  `CRAFT_CONFIG_DIR`, `CRAFT_DATA_DIR`, `CRAFT_STATE_DIR`, `CRAFT_RUNTIME_DIR`
  (directory overrides), `CRAFT_LOG` (log filter) and `CRAFT_PROFILE` (selects a
  [configuration profile](#configuration-profiles)) are not configuration keys
  and never produce "unknown key" errors.
* Arrays of tables (`[[providers]]`, `[[mcp.servers]]`) cannot be addressed by
  individual environment variables; set them in a file.

## Command-line overrides

`--set section.key=value`, repeatable. The value syntax is the same as for
environment variables. Override provenance does not echo values that look like
secrets.

## Directories

`CraftPaths` resolves all directories without uid lookups. Explicit overrides
(`CRAFT_*_DIR` variables or `PathOverrides`) beat every platform default.

| Purpose | Linux / other Unix | macOS | Windows |
|---------|--------------------|-------|---------|
| Config | `$XDG_CONFIG_HOME/craft` or `~/.config/craft` | `~/Library/Preferences/craft` | `%APPDATA%\craft` |
| Data (database, artifacts) | `$XDG_DATA_HOME/craft` or `~/.local/share/craft` | `~/Library/Application Support/craft` | `%LOCALAPPDATA%\craft\data` |
| State and logs | `$XDG_STATE_HOME/craft` or `~/.local/state/craft` (logs in `logs/`) | `~/Library/Logs/craft` | `%LOCALAPPDATA%\craft\state` |
| Runtime (socket, pid, lock) | `$XDG_RUNTIME_DIR/craft`, else `<state>/run` | `$TMPDIR/craft`, else `<state>/run` | `%LOCALAPPDATA%\craft\run` |

On macOS an explicitly set `XDG_*` variable wins over the Library default.
Relative `XDG_*` values are ignored, as the XDG specification requires.

Derived files: `craft.db` (data dir), `craft.sock`, `craftd.pid`, `craftd.lock`
(runtime dir). The runtime directory is created owner-only (`0700` on unix);
`CraftPaths::ensure_runtime_dir` rejects symlinks and directories that are
accessible to group or others. Verifying that the directory is owned by the
current user is the responsibility of the daemon, which holds the lock file.

## Credential references

Wherever a credential is needed, configuration holds a reference:

```toml
api_key = { env = "ANTHROPIC_API_KEY" }          # environment variable
api_key = { keyring = "craft/anthropic" }         # OS credential store (service/account)
api_key = { file = "/run/secrets/anthropic" }     # file whose contents are the secret
```

`craft config validate` rejects literal secrets in configuration (provider key
prefixes, tokens, private-key blocks, URLs with embedded passwords, and
secret-named keys such as `api_key = "..."`).

## Reference

All durations are integers in the unit named by the key. All keys are optional;
defaults are shown.

### Top level

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `config_version` | integer | `1` | Schema version. Older files are migrated; newer files are rejected. |
| `default_profile` | string | unset | The [configuration profile](#configuration-profiles) used when neither `--profile` nor `CRAFT_PROFILE` selects one. Ignored in project and workspace files. |
| `profiles.<name>` | table | none | A configuration profile: top-level keys (except `config_version`, `default_profile`, `profiles`) plus `description`. |

### `[server]`

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `host` | string | `"127.0.0.1"` | TCP bind address. Must be loopback unless `allow_remote` is set. |
| `port` | integer | `8787` | TCP port (`0` = ephemeral). |
| `unix_socket` | path | *(runtime dir)/craft.sock* | Unix domain socket path. Keep under ~100 bytes. |
| `allow_remote` | bool | `false` | Explicit opt-in for non-loopback binds. Requires authentication. |
| `auth.mode` | `"none"` \| `"token"` | `"none"` | Authentication mode. Must be `"token"` when `allow_remote = true`. |
| `auth.token` | credential ref | unset | Reference to the bearer token. Required for token mode on a remote bind. |

### `[server.background]`

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `enabled` | bool | `true` | Sessions may keep running with no client attached. |
| `heartbeat_interval_seconds` | integer | `10` | Worker heartbeat period (>= 1). |
| `worker_shutdown_timeout_seconds` | integer | `30` | Time a worker gets to stop gracefully. Must be <= `shutdown.deadline_seconds`. |
| `lease_ttl_seconds` | integer | `45` | Runtime lease TTL. Must be **greater than** `heartbeat_interval_seconds`; should be >= interval x `missed_heartbeat_threshold`. |
| `missed_heartbeat_threshold` | integer | `3` | Consecutive missed heartbeats before a worker is unhealthy (>= 1). |

### `[database]`

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `backend` | `"sqlite"` \| `"postgres"` | `"sqlite"` | Storage backend. |
| `path` | path | *(data dir)/craft.db* | SQLite file (`~` is expanded). |
| `url` | string | unset | PostgreSQL URL **without a password**. Required for `postgres`. |
| `password` | credential ref | unset | PostgreSQL password reference. |

### `[session]`

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `default_execution_mode` | `"foreground"` \| `"background"` | `"foreground"` | Mode for new sessions. `background` requires `server.background.enabled`. |
| `allow_multiple_attachments` | bool | `true` | Several clients may attach to one session. |
| `max_concurrent_turns_per_session` | integer | `1` | Concurrent turns per session (>= 1). |

### `[agent]`

No provider or model is built in.

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `default_provider` | string | unset | Name of a `[[providers]]` entry. |
| `default_model` | string | unset | Model identifier understood by that provider. |
| `default_reasoning_effort` | `"minimal"` \| `"low"` \| `"medium"` \| `"high"` | unset | Reasoning effort of new sessions that do not set one (written into the session when it is created). |

### `[agent.delegation]`

Limits of child agents (Claude Code defaults). A refused spawn is a `delegation_limit_exceeded`
error telling the model not to retry. Children are equivalent sessions: nothing here narrows
their tools or budgets.

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `max_depth` | integer 1..=16 | `3` | Deepest child below the root session (root = 0); depth 4 is refused by default. |
| `max_children` | integer ≥ 1 | `20` | Live direct children of one session. |
| `max_live_descendants` | integer ≥ 1 | `20` | Live delegated agents in one session tree. |
| `default_timeout_seconds` | integer | `0` | Wall-clock limit of a delegation that names none (`0` = none). |
| `max_timeout_seconds` | integer | `0` | Cap of any requested timeout (`0` = no cap); `default_timeout_seconds` must not exceed it. |
| `sweep_interval_seconds` | integer ≥ 1 | `5` | How often overdue delegations are timed out. |

### `[agent.definitions]`

Custom agent definitions (`docs/extensions/agents.md`).

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `enabled` | bool | `true` | Load user and project definitions (built-in types always load). |
| `user_dirs` | list of paths | `[]` | User directories, highest precedence first. Empty: the `craft-daemon` binary uses `~/.agents/agents` and `~/.claude/agents`; an embedded daemon reads none. |
| `trust_projects` | bool | `false` | Trust every workspace's `.agents/agents` / `.claude/agents`. |
| `trusted_workspaces` | list of absolute paths | `[]` | Trust exactly these workspace roots. |

### `[execution]`

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `default_executor` | `"local"` \| `"container"` \| `"remote"` | `"local"` | Executor for new commands. |
| `command_timeout_seconds` | integer | `3600` | Default command timeout (>= 1). |
| `env_passthrough` | array of strings | `[]` | Environment variables passed to executed commands. Everything else is withheld. |

### `[execution.workers]`

Where turns run. See [Worker processes](../deployment/workers.md).

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `mode` | `"in-process"` \| `"process"` | `"in-process"` | One worker inside the daemon, or supervised `craft-worker` processes. |
| `count` | integer | `2` | Worker processes kept running (1..=64; `process` mode). |
| `capacity` | integer | `4` | Concurrent turns per worker process (1..=256; `process` mode). |
| `restart_backoff_ms` | integer | `1000` | Pause before a crashed worker is restarted; doubles per crash up to 30 s (10..=300000). |
| `reconnect_window_seconds` | integer | `10` | How long a worker that lost the daemon keeps trying to reconnect (1..=3600). |
| `binary` | absolute path | unset | The `craft-worker` executable. Unset: next to the daemon executable. |

### `[events]`

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `retention_days` | integer | `90` | Days of event history kept; `0` keeps events forever. |
| `snapshot_interval` | integer | `100` | Events between session snapshots (>= 1). |

### `[permissions]`

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `default_policy` | `"ask"` \| `"allow"` \| `"deny"` | `"ask"` | Policy when no rule matches. `allow` produces a warning. |
| `allow_bypass_mode` | boolean | `false` | Lets sessions select the `bypass` permission mode (`session.set_permission_mode`), which approves every action policy would ask about; `deny` rules still win. Produces a warning when enabled. Only the daemon owner can set it (system and user layers). |
| `default_mode` | `"default"` \| `"accept_edits"` \| `"plan"` \| `"bypass"` | unset (`"default"`) | Permission mode of new sessions. `bypass` is an error unless `allow_bypass_mode` is set. |

#### `[[permissions.rules]]`

Installation-wide rules, evaluated by the permission broker for every tool call. A rule matches
when every filter it sets matches; at least one filter is required. When several rules match, the
most restrictive wins (`deny`, then `ask`, then `allow`). These rules can only come from the
system and user configuration layers; project and workspace layers cannot set `[permissions]`.

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `tool` | string | unset (any tool) | Registered tool name, for example `fs_read` or `shell_run`. |
| `category` | string | unset (any category) | One of `filesystem_read`, `filesystem_write`, `shell_execution`, `network_access`, `git_mutation`, `package_installation`, `process_management`, `container_management`, `remote_execution`, `credential_access`, `agent_delegation`. |
| `effect` | `"ask"` \| `"allow"` \| `"deny"` | `"ask"` | What to do when the rule matches. |

```toml
[[permissions.rules]]
tool = "fs_read"
effect = "allow"

[[permissions.rules]]
category = "shell_execution"
effect = "ask"
```

### `[observability]`

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `log_level` | string | `"info"` | `tracing` env-filter directives, e.g. `info,craft_runtime=debug`. Overridden by `CRAFT_LOG` / `RUST_LOG`. |
| `log_format` | `"pretty"` \| `"compact"` \| `"json"` | `"compact"` | Log format. |
| `log_to_file` | bool | `false` | Also write a rotating log file. |
| `log_dir` | path | *(state dir)/logs* | Directory for log files. |
| `log_rotation` | `"daily"` \| `"hourly"` \| `"never"` | `"daily"` | File rotation. |
| `tracing_enabled` | bool | `true` | Reserved for distributed-trace export; currently no effect. |
| `metrics_enabled` | bool | `true` | Expose the in-process metrics registry. |
| `redaction.enabled` | bool | `true` | Scrub secrets from logs. Disabling produces a warning. |
| `redaction.extra_patterns` | array of regex | `[]` | Additional patterns; every match is replaced. Must not match the empty string. |

### `[[providers]]`

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `name` | string | *(required)* | Unique name. |
| `kind` | string | *(required)* | Provider kind, interpreted by `craft-provider`. |
| `base_url` | string | unset | API base URL (`https://`; plain `http://` to a non-loopback host warns). |
| `api_key` | credential ref | unset | API key reference. |
| `default_model` | string | unset | Default model for this provider. |
| `request_timeout_seconds` | integer | `120` | Request timeout (>= 1). |
| `enabled` | bool | `true` | Whether the provider may be used. |

### `[[mcp.servers]]`

See [`docs/extensions/mcp.md`](../extensions/mcp.md) for behaviour, permissions and examples.

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `name` | string | *(required)* | Unique; 1-32 of `[A-Za-z0-9_-]`, no `__` (part of tool names `mcp__<name>__<tool>`). |
| `transport` | `"stdio"` \| `"http"` | `"stdio"` | Transport. |
| `command` | string | unset | Program to spawn, argv only (`stdio`; required). |
| `args` | array of strings | `[]` | Command arguments. |
| `cwd` | path | unset | Absolute working directory (`stdio`). |
| `url` | string | unset | Endpoint (`http`; required). No credentials in the URL. |
| `env` | table of strings | `{}` | Non-secret environment. Secret-named keys with literal values are rejected. |
| `env_refs` | table of credential refs | `{}` | Secret environment variables, by reference. |
| `env_passthrough` | array of strings | `[]` | Daemon variables passed through in addition to the built-in allow-list. |
| `headers` | table of strings | `{}` | Non-secret HTTP headers (`http`). Secret-named keys with literal values are rejected. |
| `header_refs` | table of credential refs | `{}` | Secret HTTP headers, by reference (`http`). |
| `bearer_token` | credential ref | unset | Sent as `Authorization: Bearer <token>` (`http`). |
| `enabled` | bool | `true` | Whether the server is started. |
| `connect` | `"eager"` \| `"lazy"` | `"eager"` | Connect at daemon start (in the background) or on first use. |
| `startup_timeout_seconds` | integer | `30` | Connect + handshake + first tool listing (>= 1). |
| `request_timeout_seconds` | integer | `60` | Other protocol requests (>= 1). |
| `tool_timeout_seconds` | integer | `300` | Upper bound of one tool call (>= 1). |
| `max_restarts` | integer | `5` | Reconnect attempts before the server is marked failed. |
| `allow_tools` | array of globs | `[]` | Only matching tools are offered (empty: all). |
| `deny_tools` | array of globs | `[]` | Matching tools are never offered (wins). |
| `read_only_tools` | array of globs | `[]` | Tools recorded as read-only (`recordable`); permissions unchanged. |
| `trust` | bool | `false` | Honour the server's `readOnlyHint` annotations; never affects permissions. |

### `[retry]` (defaults for `RetryPolicy::from_config`)

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `max_attempts` | integer | `3` | Total attempts including the first (>= 1; `1` disables retries). |
| `initial_backoff_ms` | integer | `500` | Backoff before the second attempt. Must be <= `max_backoff_ms`. |
| `max_backoff_ms` | integer | `30000` | Cap on any single backoff. |
| `multiplier` | float | `2.0` | Exponential multiplier (>= 1.0). |
| `jitter` | `"none"` \| `"full"` \| `"equal"` | `"full"` | Full: uniform in `[0, b]`; equal: `[b/2, b]`. |
| `budget_max_tokens` | integer | `10` | Retry budget size; `0` disables the budget. |
| `budget_token_ratio` | float | `0.1` | Retry tokens earned per success (0.0 to 1.0). |

### `[circuit_breaker]`

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `failure_threshold` | integer | `5` | Consecutive failures that open the circuit. |
| `success_threshold` | integer | `2` | Consecutive half-open successes that close it. |
| `open_duration_seconds` | integer | `30` | Time open before probing. |
| `half_open_max_calls` | integer | `1` | Concurrent probe calls while half-open. |

### `[shutdown]`

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `deadline_seconds` | integer | `60` | Hard bound on daemon shutdown (>= 1). |
| `connection_drain_seconds` | integer | `10` | Time for connections and subscriptions to drain. Must be <= the deadline. |
| `process_policy` | `"terminate"` \| `"detach"` | `"terminate"` | What happens to processes still running at the deadline. |

### `[tui]`, `[[tui.keybindings]]`, `[[tui.themes]]`

Preferences of the terminal UI (`craft` without arguments). Read by the
client only; the daemon ignores the section, and project and workspace files
may not set it. Every key is optional and the TUI validates the values itself
(an invalid value is reported and replaced by its default, never fatal). Keys,
defaults and ranges: [`docs/tui/configuration.md`](../tui/configuration.md#in-the-configuration-file).

### `[checkpoints]`

File snapshots for `session.rewind` (`docs/architecture/checkpoints-and-rewind.md`, ADR 0021).

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `enabled` | boolean | `true` | Record pre-images before file-mutating tool calls. |
| `max_file_bytes` | integer | `4194304` | Larger files are recorded as not restorable (>= 1). |
| `keep_turns` | integer | `100` | Turns with snapshots kept per session; older turns are pruned (>= 1). |
| `max_session_bytes` | integer | `268435456` | Pre-image bytes kept per session; the newest turn is always kept (>= 1). |
| `skip_binary` | boolean | `false` | Record binary files as not restorable instead of storing them. |
| `ignored_dirs` | list of strings | `[".git"]` | Paths below a directory with one of these names are never snapshotted. |

### `[messaging]`

Guards of agent and session messaging (`docs/architecture/messaging.md`, ADR 0023).
Resource guards only: they apply equally to every session and never narrow what a
session may do.

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `max_body_bytes` | integer | `65536` | Largest message body (1 to 262144). Larger sends are refused with `too_large`. |
| `rate_limit` | integer | `30` | Messages one sender may send per `rate_window_secs` (`0`: no limit). |
| `rate_window_secs` | integer | `60` | Window of the rate limit (>= 1). |
| `duplicate_window_secs` | integer | `10` | The same body from one sender to one recipient within this window is refused as `duplicate` (`0`: off). |
| `max_hops` | integer | `20` | Longest agent-to-agent chain without user input; further sends are refused with `loop_detected` (>= 1). |
| `queue_cap` | integer | `50` | Most unread messages one recipient holds; further sends are refused with `queue_full` (>= 1). |
| `idle_watch_ttl_secs` | integer | `43200` | Lifetime of a `notify_when_idle` subscription (>= 1). |
| `max_idle_watches` | integer | `32` | Most pending idle subscriptions on one watched session (>= 1). |

### `[instructions]`

Instruction files (`CLAUDE.md`, `AGENTS.md`, rules; `docs/architecture/memory.md`). Operator
settings only: project and workspace configuration layers cannot set this section. The daemon
binary also reads the user's `~/.claude/CLAUDE.md`, `$XDG_CONFIG_HOME/craft/instructions.md` and
their `rules/` directories (directories must exist when the daemon starts).

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `enabled` | boolean | `true` | Load instruction files into every model request. |
| `sources` | string | `"all"` | Project file names: `all` (`AGENTS.md`, `CLAUDE.md`, `.claude/CLAUDE.md`, `.craft/instructions.md`), `claude_md_or_agents_md` (Claude Code's default: `AGENTS.md` only without any `CLAUDE.md`), `claude_md`, `managed_only`. |
| `exclude` | list of strings | `[]` | Globs over absolute paths of files never to load (managed files cannot be excluded). |
| `max_file_bytes` | integer | `4194304` | A larger file is skipped (`too_large`) (>= 1). |
| `on_demand_max_chars` | integer | `40000` | Nested instruction files and path rules are cut to this many characters (>= 1). |
| `max_total_bytes` | integer | `196608` | Budget of all instruction text of one request; what does not fit is cut, then skipped (>= 1). |
| `managed_files` | list of strings | `[]` | Absolute paths of administrator files. Empty: `/etc/craft/instructions.md` and `/etc/claude-code/CLAUDE.md` (macOS: `/Library/Application Support/ClaudeCode/CLAUDE.md`). |

## Example

```toml
config_version = 1

[server]
host = "127.0.0.1"
port = 8787

[server.background]
enabled = true
heartbeat_interval_seconds = 10
lease_ttl_seconds = 45

[database]
backend = "sqlite"

[agent]
default_provider = "primary"
default_model = "configured-model"

[[providers]]
name = "primary"
kind = "anthropic"
api_key = { env = "ANTHROPIC_API_KEY" }

[[mcp.servers]]
name = "docs"
transport = "stdio"
command = "docs-mcp"
args = ["--readonly"]
env_refs = { DOCS_TOKEN = { keyring = "craft/docs" } }

[permissions]
default_policy = "ask"

[observability]
log_level = "info,craft_runtime=debug"
log_format = "json"
log_to_file = true

[events]
retention_days = 90
snapshot_interval = 100
```

## Validation

`craft config validate` (and `ConfigLoader::load_outcome`) report every finding
as a structured diagnostic: `severity` (`error`, `warning`, `info`), a dotted
`path` (arrays are `providers[1].name`), a `message`, and an optional `hint`.
Loading fails if any diagnostic is an error.

| Check | Severity |
|-------|----------|
| Unknown key (with a did-you-mean suggestion and the layer that set it) | error |
| Value of the wrong type or an invalid enum value | error |
| Literal secret in configuration | error |
| Non-loopback bind without `allow_remote`; `allow_remote` without token auth | error |
| `lease_ttl_seconds <= heartbeat_interval_seconds`; worker timeout above the shutdown deadline | error |
| Missing required fields (`database.url` for postgres, `command` for stdio MCP, ...) | error |
| Lease shorter than interval x missed-heartbeat threshold | warning |
| `permissions.default_policy = "allow"`, redaction disabled, plain-http provider URL | warning |
| Repository layer tried to set a section it is not trusted with | warning |
| Deprecated key (accepted, with the replacement in the hint) | warning |
| Layer migrated from an older version | info |

Unknown keys are errors so that a typo never silently falls back to a default.

## Versioning and migration

`config_version` identifies the schema (currently `1`). Each layer is migrated
independently before merging, so an old user file keeps working after an upgrade.
A layer without `config_version` is assumed current; a newer version than the
binary supports is an error.

Migrations are registered in `MigrationRegistry` as single-version steps
(`Migration::apply` over the raw TOML table). `RenameKey` is a ready-made step;
the test suite shows a v1 to v2 rename (`server.background.heartbeat_secs` to
`heartbeat_interval_seconds`). `MigrationRegistry::migrate_str` rewrites TOML
text; comments are not preserved, so keep a backup when rewriting files.

## Provenance

`ResolvedConfig::provenance_report()` lists, for every leaf key, which layer and
source set it (`server.port  cli layer (--set server.port=9999)`);
`Provenance::entry(key).shadowed` lists the lower-precedence layers that also
set it.
