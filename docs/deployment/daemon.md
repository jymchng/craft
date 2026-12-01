# Running the daemon

`craft daemon` manages the daemon **process**: it launches it, finds it,
stops it and writes service definitions. It is the only part of the CLI that
does more than speak the protocol ("direct mode"), and it never executes
agent work or opens the database. Everything about sessions, including the
graceful stop (`system.shutdown`) and the readiness check (`system.health`),
still goes through the public protocol.

> **Status.** The management layer is implemented and tested against a fake
> daemon. The daemon executable itself (`craft-daemon`) is delivered by the
> server integration wave; until then `craft daemon start` reports that the
> executable was not found unless you point it at one.

Unix only. On Windows the commands compile and report `unsupported` (exit 7);
see [Platform limits](#platform-limits).

## Commands

| Command | What it does |
|---|---|
| `craft daemon start` | Starts the daemon in the background and returns once it answers `system.health`. |
| `craft daemon start --foreground` | Runs the daemon as a child, streams its output, and stops it on Ctrl-C / SIGTERM. |
| `craft daemon stop [--force]` | Stops it: graceful request, then SIGTERM, then (only with `--force`) SIGKILL. |
| `craft daemon restart` | `stop`, then `start`. |
| `craft daemon status` | State, pid, uptime, version, socket and active sessions. Exit 3 when not running. |
| `craft daemon logs [-n N] [-f]` | Prints (and follows) the background log file. |
| `craft daemon install [--dry-run]` | Writes a per-user service definition. Never enables or starts it. |
| `craft daemon uninstall` | Removes the definition. Never stops a daemon. |

## Which executable

In order: `--daemon-bin <path>`, the `CRAFT_DAEMON_BIN` environment variable,
`craft-daemon` next to the running `craft`, `craft-daemon` on `PATH`. An
explicit choice that is not an executable file is an error (exit 5); it is
never silently replaced by another executable. Arguments after `--` are
passed to the daemon: `craft daemon start -- --some-flag`.

### Launch contract

The daemon is started with these environment variables, so that it resolves
the same files as the CLI through `craft-config`:

| Variable | Value |
|---|---|
| `CRAFT_CONFIG_DIR`, `CRAFT_DATA_DIR`, `CRAFT_STATE_DIR`, `CRAFT_RUNTIME_DIR` | The directories the CLI resolved. |
| `CRAFT_SERVER__UNIX_SOCKET` | The socket the CLI will poll. This is an ordinary environment-layer configuration key (`server.unix_socket`). |

The daemon must serve the protocol on that socket, answer `system.health`
when it is ready, honour `system.shutdown`, and exit on SIGTERM.

## Files

All in the runtime directory (`CRAFT_RUNTIME_DIR`, else `$XDG_RUNTIME_DIR/craft`,
else `<state dir>/run`), which must be a real directory owned by you with
mode `0700`:

| File | Owner | Purpose |
|---|---|---|
| `craft.sock` | daemon | The unix socket. |
| `craftd.pid` | CLI | The pid record (JSON, mode `0600`), created exclusively. |
| `craftd.ctl.lock` | CLI | Control lock held while a `start` / `stop` / `restart` runs. |
| `craftd.lock` | daemon | Reserved for the daemon's own single-instance lock. The CLI never touches it. |

The log file is `<log dir>/daemon.log` (`observability.log_dir`, else
`<state dir>/logs`), mode `0600`, appended to in background mode. A
foreground daemon logs to its terminal (or to the journal under systemd).

### The pid record and pid reuse

```json
{
  "pid": 48213,
  "start_token": "9876543",
  "exe": "/usr/local/bin/craft-daemon",
  "started_at": "2026-12-01T10:00:00Z",
  "socket": "/run/user/1000/craft/craft.sock",
  "log_file": "/home/me/.local/state/craft/logs/daemon.log",
  "foreground": false
}
```

A pid alone does not identify a process, because the kernel reuses pids.
`start_token` is the process start time as the kernel reports it
(`/proc/<pid>/stat` field 22 on Linux, `ps -o lstart=` elsewhere). The record
is "the daemon" only while the pid is alive **and** its start token is
unchanged. A process that merely has the same pid is never signalled; the
start token is checked again immediately before every signal.

### Locks

* `craftd.ctl.lock` is an exclusive advisory lock taken with the standard
  library (`File::try_lock`: `flock`). The kernel releases it when the holder
  exits or crashes, so it cannot be left behind; the file stays and is
  harmless. A second `craft daemon start` running at the same time fails
  with exit 6 instead of racing.
* The pid file is created with `O_CREAT|O_EXCL`, so two starters can never
  both record a daemon.
* The control lock is deliberately not `craftd.lock`: `craft daemon stop`
  must work while the daemon holds its own lock.

### Ownership and permission checks

Nothing is inferred from the home directory or from the uid alone. Before a
file is believed, its owner (from `lstat`) is compared with the effective
uid of the CLI and its mode is checked:

| File | Required | Otherwise |
|---|---|---|
| runtime directory | not a symlink, owned by you, mode `0700` | refused (exit 1) with `chmod 700 <dir>` |
| pid file | regular file, owned by you, mode `0600` | refused; it is neither believed nor deleted |
| socket | a unix socket owned by you, and either mode `0600` or inside a private directory | refused (exit 4) |
| token file (`--token-file`) | regular file, owned by you, mode `0600` | refused (exit 4) with `chmod 600 <file>` |

The same socket check applies to every command that connects over a unix
socket, because local-owner authentication is only as trustworthy as the
socket.

## States and stale files

`craft daemon status` combines the pid record, the process table and a
`system.health` probe:

| State | Meaning |
|---|---|
| `running` | A daemon answers on the socket. `managed` is false and `pid` is null when no matching pid record exists (for example a daemon started by hand). |
| `starting` | The recorded process is alive, or something holds the socket, but nothing answers `system.health`. |
| `stopped` | No daemon, no leftovers. |
| `stale` | No daemon, but files of a dead one remain. |

A file is stale when:

* the pid record names a process that no longer exists;
* the pid record names a pid that now belongs to another process (the start
  token differs);
* the pid file is not a valid record;
* the socket exists and the connection is refused, and no recorded daemon is
  alive.

Stale files are removed by the next `craft daemon start` or `stop`, each
with a line saying which file and why (`cleaned` in `--json`). A socket whose
connection attempt *times out* is not treated as stale: something may be
serving it.

## Start

1. Create and validate the runtime directory; create the log directory.
2. Take the control lock.
3. Inspect. `running` or `starting`: refuse (exit 6). `stale`: clean, with
   reasons.
4. Spawn the daemon: stdin closed, stdout and stderr appended to the log
   file, its own process group (a Ctrl-C in your terminal does not reach it).
5. Write the pid record.
6. Poll `system.health` every 100 ms until it answers or `--wait-timeout`
   (default 30 s) elapses.

If the daemon exits during startup, the pid record is removed and the error
quotes the last log lines. If it never becomes ready, it is sent SIGTERM and
the command exits 8.

Background mode puts the daemon in its own process group but does not create
a new session (that would need `unsafe` code in the CLI). For a daemon that
must survive logout, use the service definition below.

### Foreground

`craft daemon start --foreground` runs the daemon as a child with inherited
output, records it in the pid file (so `status` and `stop` work from another
terminal), and returns the daemon's exit status. Ctrl-C or SIGTERM is
forwarded to the daemon as SIGTERM and the command waits up to 45 s.

## Stop

1. `system.shutdown {mode: "graceful"}` over the protocol; wait
   `--stop-timeout` (default 30 s) for the process to exit.
2. If it is still there: SIGTERM to the recorded pid (after matching the
   start token again); wait `--stop-timeout`.
3. If it is still there: with `--force`, SIGKILL; without it, exit 8 and the
   daemon keeps running.

`stop_method` in the output says which step worked. A daemon without a pid
record can only be stopped gracefully; if it ignores the request, stop it
with whatever started it. Stopping a daemon that is not running is not an
error.

`SIGKILL` loses whatever the daemon had not persisted. Sessions are durable:
after the next start they are recovered or reported as interrupted, never
silently completed.

## Service definitions

`craft daemon install` writes a definition for the current user and prints
the commands that enable it. It needs no root, runs nothing, and refuses to
overwrite a definition that differs from the one it would write (exit 6).
`--dry-run` prints the definition and the target path only.

The service runs `craft daemon start --foreground`, so pid tracking, stale
file handling and the ownership checks are the same as for a manual start.

### Linux: systemd user unit

`$XDG_CONFIG_HOME/systemd/user/craft.service` (default
`~/.config/systemd/user/craft.service`):

```ini
[Unit]
Description=craft coding-agent daemon

[Service]
Type=simple
ExecStart="/usr/local/bin/craft" "daemon" "start" "--foreground"
Environment="CRAFT_CONFIG_DIR=/home/me/.config/craft"
Restart=on-failure
RestartSec=2
KillMode=mixed
TimeoutStopSec=45

[Install]
WantedBy=default.target
```

```bash
craft daemon install
systemctl --user daemon-reload
systemctl --user enable --now craft.service
loginctl enable-linger "$USER"     # optional: keep it running after logout
journalctl --user -u craft.service # logs
```

### macOS: launchd agent

`~/Library/LaunchAgents/dev.craft.daemon.plist`, enabled with
`launchctl bootstrap gui/$(id -u) <plist>`. Generated and unit-tested, but
not exercised on macOS in this repository's CI.

### Windows

No service definition is generated; `install` exits 7 with instructions.

## Troubleshooting

| Symptom | Check |
|---|---|
| `the daemon executable craft-daemon was not found` | Build or install the daemon, or set `CRAFT_DAEMON_BIN` / `--daemon-bin`. |
| `the daemon is already running` (exit 6) | `craft daemon status`; use `craft daemon restart`. |
| `another craft daemon command is in progress` (exit 6) | Another `start` / `stop` holds the control lock; wait for it. |
| `the daemon exited during startup` | The error quotes the log; `craft daemon logs`. |
| `the daemon did not answer system.health` (exit 8) | Raise `--wait-timeout`; check `craft daemon logs`. |
| `refusing to use the runtime directory` | `chmod 700 <dir>`, and make sure you own it. |
| `refusing to connect to an untrusted socket` (exit 4) | The socket is owned by another user or reachable by others; `craft doctor`. |
| `state: stale` | A daemon died; `craft daemon start` cleans up and starts a new one. |
| `state: starting` for a long time | The process is alive but not serving; `craft daemon logs`, then `craft daemon stop --force`. |
| Anything else | `craft doctor` checks directories, permissions, configuration, credentials, tools and the daemon, and prints a remediation for each finding. |

## Platform limits

* **Windows:** `craft daemon start|stop|restart|status|logs` report
  `unsupported`. There is no unix socket transport, no signal delivery and no
  ACL inspection in the CLI yet. `craft config`, `craft init` and
  `craft completions` work.
* **Non-Linux unix:** liveness uses `kill(pid, 0)` and the start token comes
  from `ps`; a zombie daemon is reported as alive until its parent reaps it.
* **Remote daemons:** `craft daemon` manages a local process only. Use
  `--url` with the other commands to talk to a remote daemon.
