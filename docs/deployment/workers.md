# Worker processes

By default the daemon runs turns on one **in-process** worker. It can instead run them in
separate `craft-worker` processes that it starts and supervises itself. Decision record:
[ADR 0018](../adr/0018-worker-process-protocol.md); internals:
[runtime supervision](../architecture/runtime-supervision.md) §15.

Why you might want it: a crash in the agent stack (a provider client, a tool, a runaway
allocation) takes down one worker process instead of the daemon, and the daemon recovers the
turns it was running.

## Configuration

```toml
[execution.workers]
mode = "process"                # "in-process" (default) | "process"
count = 2                       # worker processes kept running (1..=64)
capacity = 4                    # concurrent turns per worker process (1..=256)
restart_backoff_ms = 1000       # first restart pause; doubles per crash, max 30 s (10..=300000)
reconnect_window_seconds = 10   # how long a worker tries to reconnect (1..=3600)
# binary = "/opt/craft/bin/craft-worker"   # default: next to the daemon executable
```

`craft-daemon --check` validates the section. With the default (`mode = "in-process"`) nothing
changes: no socket, no extra process.

The liveness settings come from `[server.background]` and are shared by both modes:
`heartbeat_interval_seconds` (how often a worker renews its leases) and `lease_ttl_seconds`
(how long a silent worker keeps a turn before the daemon fences it and recovers the turn).

## What runs where

| | daemon | `craft-worker` |
|---|---|---|
| database, event log, approvals, sessions | yes | no (never opens storage) |
| supervisor, scheduling, recovery | yes | no |
| agent loop, provider calls, tools, shell commands | in-process mode | process mode |
| managed background processes (`process_*` tools) | yes | not offered |
| MCP server tools (`[[mcp.servers]]`) | yes | not offered (the servers run in the daemon) |
| permission modes, grants, delegation, replay, tool spans | decided and stored | used through the worker channel |
| live tool output | delivered to subscribers by the fenced gateway | sent as fenced stream frames (the tool call's token) |
| checkpoints (file pre-images for `session.rewind`) | recorded (the daemon reads the workspace on the same host) | announced before and after each file-mutating tool call; only for the running turn's session and workspace |
| Agent Skills | read from the host file system | read from the same host file system with the daemon's skills configuration (locations, trust, integrity policy) |
| session scratch directories (ADR 0030) | owns the root `<state_dir>/scratch`, reports the path, removes directories on `session.delete`, runs the sweep | receives the root in its settings (`WorkerSettings.scratch_root`), creates the session's directory before a turn and uses it; never sweeps or deletes |
| logs | daemon log | `<state_dir>/logs/worker-<n>.log` |

A worker is built from the daemon's **effective configuration**, handed over when it connects:
the same providers, permission rules, executor settings, redaction and Agent Skills settings.
Permission rules, grants and each session's permission mode stay in the daemon: the worker's
permission broker reads them through the channel on every evaluation and fails closed when it
cannot. Provider credentials are
resolved by the worker itself, so a credential read from an environment variable
(`api_key = { env = "NAME" }`) needs that variable in the daemon's environment; the daemon passes
exactly the variables the configuration references to the worker.

## Process model and security

- The daemon listens on `<runtime_dir>/workers.sock` (mode 0600, runtime directory 0700) and
  accepts only connections from its own user id.
- Each worker is started argv-only (no shell, no `PATH` lookup), in its own process group, with
  a minimal environment: `PATH`, `HOME`, `USER`, `LOGNAME`, `LANG`, `LC_ALL`, `LC_CTYPE`, `TZ`,
  `TMPDIR`, the names in `[execution] env_passthrough`, the variables provider credentials are
  read from, and (only when a keyring credential is configured) `DBUS_SESSION_BUS_ADDRESS` and
  `XDG_RUNTIME_DIR`.
- A fresh 256-bit registration secret per start is written to the worker's stdin. It is not in
  argv or the environment, so `ps` and `/proc/<pid>/environ` do not show it. A secret dies with
  its process.
- Everything a worker writes is checked by the daemon against the turn's fencing token. A
  worker that lost its lease (stopped, partitioned, superseded) cannot change any state.

These measures keep workers honest; they do not sandbox them. A worker runs as the daemon's user
and executes tools with that user's rights, like the in-process worker does.

## Failure behaviour

| What happens | What the daemon does | Turn outcome |
|---|---|---|
| a worker crashes or is killed | restarts it after the backoff; hands its turns to recovery at once | safe work resumes on a worker; a tool that may have had side effects makes the session `interrupted` (needs a human); nothing is re-run |
| a worker hangs or is stopped | its lease expires after `lease_ttl_seconds`; the monitor fences and recovers | as above; if the worker wakes up, all its writes are refused |
| the daemon restarts | workers of the old daemon cannot reconnect and exit after their reconnect window | the new daemon's startup recovery decides (as for the in-process worker) |
| `SIGTERM` / `system.shutdown` | asks every worker to stop (turns park for recovery), waits until the shutdown deadline, kills what is left | parked turns resume after the next start |

Exit codes of `craft-worker` (for log reading): `0` stopped on request, `1` could not start,
`2` usage, `3` lost the daemon for longer than the reconnect window, `4` refused by the daemon.

## Operating

- `craft-daemon --check` reports configuration errors in the section (ranges, a relative
  `binary`). Whether the executable exists is checked when the daemon starts.
- A missing `craft-worker` executable makes the daemon fail at start with a message naming the
  path it looked for. Install both binaries side by side, or set `binary`.
- `worker.lost` events in a session's history name the worker and the reason
  (`persist_failed` for a process that exited, `lease_expired` for a silent one).
- Diagnose a worker with its log file; it logs `worker is serving` with its worker id and pid.
