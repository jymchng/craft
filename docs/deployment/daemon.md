# Running the daemon

`craft daemon` manages the daemon **process**: it launches it, finds it,
stops it and writes service definitions. It is the only part of the CLI that
does more than speak the protocol ("direct mode"), and it never executes
agent work or opens the database. Everything about sessions, including the
graceful stop (`system.shutdown`) and the readiness check (`system.health`),
still goes through the public protocol.

> **Status.** The management layer is tested against a fake daemon that
> follows the contract below (`crates/craft-cli/tests/daemon.rs`) and, end to
> end, against the real `craft-daemon` executable
> (`crates/craft-e2e/tests/cli_real_daemon.rs`: `start`, a refused second
> `start`, `status`, a graceful `stop`).

Unix only. On Windows the commands compile and report `unsupported` (exit 7);
see [Platform limits](#platform-limits).

## Commands

| Command | What it does |
|---|---|
| `craft daemon start` | Starts the daemon in the background and returns once it answers `system.health`. |
| `craft daemon start --foreground` | Runs the daemon as a child, streams its output, and stops it on Ctrl-C / SIGTERM. |
| `craft daemon stop [--force]` | Stops it: graceful request, then SIGTERM, then (only with `--force`) SIGKILL. |
| `craft daemon restart` | `stop`, then `start`. |
| `craft daemon status` | State, pid, uptime, version, runtime directory (and its source), socket and active sessions; refused runtime-directory candidates as notes. Exit 3 when not running. |
| `craft daemon logs [-n N] [-f]` | Prints (and follows) the background log file. |
| `craft daemon install [--dry-run]` | Writes a per-user service definition. Never enables or starts it. |
| `craft daemon uninstall` | Removes the definition. Never stops a daemon. |

## Which executable

In order: `--daemon-bin <path>`, the `CRAFT_DAEMON_BIN` environment variable,
`craft-daemon` next to the running `craft`, `craft-daemon` on `PATH`. An
explicit choice (flag or variable) that is not an executable file is an
error (exit 5); it is never silently replaced by another executable.

## Contract between `craft` and `craft-daemon`

The daemon always runs in the foreground of its own process. Putting it in
the background (detaching it, sending its output to the log file) is the
CLI's job.

**How it is launched**

```text
craft-daemon --socket <path> [--config <file>] [arguments after --]
```

* `--socket` is the socket `craft` will poll for readiness.
* `--config` is passed when `craft` itself was given `--config <file>`.
* Anything after `--` on the `craft daemon start` command line is passed
  through unchanged, for example
  `craft daemon start -- --log-level debug --listen 127.0.0.1:8787`.
* `CRAFT_CONFIG_DIR`, `CRAFT_DATA_DIR`, `CRAFT_STATE_DIR` and
  `CRAFT_RUNTIME_DIR` are set to the directories `craft` resolved, so both
  sides derive the same files from `craft_config::CraftPaths`.

**What the daemon does**

* takes an exclusive lock on `craftd.lock` and holds it for its whole
  lifetime (a second daemon refuses to start);
* writes `craftd.pid` once it is listening;
* is ready when `system.health` succeeds on the socket;
* shuts down gracefully on `system.shutdown`, SIGTERM or SIGINT, and then
  removes the pid file and the socket.

**What the CLI does and does not do**

* It never writes the pid file. It reads and validates it.
* It never takes the daemon lock, except momentarily to prove it free before
  removing leftovers.
* It removes a pid file or socket only after proving that the recorded
  process is dead (or is another process that reused the pid) **and** that
  the daemon lock is free.

## Files

All in the runtime directory, which must be a real directory owned by you
with mode `0700`. It is `CRAFT_RUNTIME_DIR` when set (an unusable one is an
error, never replaced), else the first acceptable of `$XDG_RUNTIME_DIR/craft`,
`$TMPDIR/craft-<uid>` (default `/tmp`) and `<state dir>/run`; each refused
candidate is printed as a warning with the reason and the fix. `craft daemon
start` chooses and creates it (`0700`, whatever the umask) and passes it to
the daemon as `CRAFT_RUNTIME_DIR`; every other command only looks it up, and
prefers a candidate in which a daemon is running. Every file below is `0600`
whatever the umask. See `docs/research/tui/claude-code-daemon-directories.md`.

| File | Written by | Purpose |
|---|---|---|
| `craft.sock` | daemon | The unix socket. |
| `craftd.pid` | daemon | The pid record (below). |
| `craftd.lock` | daemon | Exclusive lock held while the daemon lives. |
| `craftd.ctl.lock` | CLI | Control lock held while a `craft daemon start` / `stop` / `restart` runs. |

The log file is `<log dir>/daemon.log` (`observability.log_dir`, else
`<state dir>/logs`), created with mode `0600` and appended to in background
mode. A foreground daemon logs to its terminal (or to the journal under
systemd).

### The pid record and pid reuse

```json
{
  "pid": 48213,
  "started_at": "2026-12-01T10:00:00Z",
  "exe": "/usr/local/bin/craft-daemon",
  "socket": "/run/user/1000/craft/craft.sock",
  "version": "0.1.0"
}
```

`pid` and `started_at` are required; unknown members are ignored.

A pid alone does not identify a process, because the kernel reuses pids. The
record is "the daemon" only while the pid is alive **and** that process did
not start after `started_at`: a process that reused the pid necessarily
started later. On Linux the start time comes from `/proc/<pid>/stat` and the
boot time in `/proc/stat` (2 s of tolerance for clock granularity). A process
that merely has the same pid is never signalled; the comparison is repeated
immediately before every signal.

### Locks

Both are exclusive advisory locks taken with the Rust standard library
(`File::try_lock`, i.e. `flock`): no `unsafe`, no extra dependency. The
kernel releases them when the holder exits or crashes, so neither can be
left behind; the lock files stay and are harmless.

* **`craftd.lock`, the daemon lock.** "Held" means a daemon process exists,
  whatever the pid file says, so nothing may be cleaned up. It also covers
  the moment after a daemon was killed, when the pid already looks dead but
  the process is still being torn down.
* **`craftd.ctl.lock`, the control lock.** Two `craft daemon start` commands
  at the same time do not race: the second fails with exit 6. It is a
  separate file because `craft daemon stop` must work while the daemon holds
  its own lock.

### Ownership and permission checks

Nothing is inferred from the home directory or from the uid alone. Before a
file is believed, its owner (from `lstat`) is compared with the effective
uid of the CLI and its mode is checked:

| File | Required | Otherwise |
|---|---|---|
| runtime directory | not a symlink, owned by you, mode `0700` | refused (exit 1) with `chmod 700 <dir>` |
| pid file | regular file, owned by you, not writable by group or others | refused; it is neither believed nor deleted |
| socket | a unix socket owned by you, and either mode `0600` or inside a private directory | refused (exit 4) |
| token file (`--token-file`) | regular file, owned by you, mode `0600` | refused (exit 4) with `chmod 600 <file>` |

The same socket check applies to every command that connects over a unix
socket, because local-owner authentication is only as trustworthy as the
socket.

## States and stale files

`craft daemon status` combines the pid record, the process table, a
`system.health` probe and, when nothing answers, the daemon lock:

| State | Meaning |
|---|---|
| `running` | A daemon answers on the socket. `managed` is false and `pid` is null when no valid pid file identifies it. |
| `starting` | A daemon process exists (it holds the daemon lock, or the recorded process is alive, or something accepts on the socket) but nothing answers `system.health`. Also seen briefly while a daemon shuts down. |
| `stopped` | No daemon, no leftovers. |
| `stale` | No daemon, but files of a dead one remain. |

With the daemon lock free, a file is stale when:

* the pid record names a process that no longer exists;
* the pid record names a pid that now belongs to a process started after the
  record was written;
* the pid file is not a valid record;
* the socket exists and the connection is refused.

`status` only reports. Stale files are removed by the next
`craft daemon start` or `stop`, each with a line saying which file and why
(`cleaned` in `--json`). While the daemon lock is held, or the recorded
process is alive, or a connection attempt to the socket merely *times out*,
nothing is removed.

## Start

1. Choose, create and vet the runtime directory (warnings for refused
   candidates); create the log directory.
2. Take the control lock.
3. Inspect. `running` or `starting`: refuse (exit 6). `stale`: clean, with
   reasons.
4. Spawn the daemon: stdin closed, stdout and stderr appended to the log
   file, its own process group (a Ctrl-C in your terminal does not reach it).
5. Poll `system.health` every 100 ms until it answers or `--wait-timeout`
   (default 30 s) elapses.
6. Report the pid from the daemon's pid file.

If the daemon exits during startup, the error quotes the last log lines. If
it never becomes ready, it is sent SIGTERM and the command exits 8.

Background mode puts the daemon in its own process group but does not create
a new session (that would need `unsafe` code in the CLI). For a daemon that
must survive logout, use the service definition below.

### Foreground

`craft daemon start --foreground` runs the daemon as a child with inherited
output and returns the daemon's exit status. `status` and `stop` work from
another terminal, because the daemon writes its own pid file. Ctrl-C or
SIGTERM is forwarded to the daemon as SIGTERM and the command waits up to
45 s.

## Stop

1. `system.shutdown {mode: "graceful"}` over the protocol; wait
   `--stop-timeout` (default 30 s) for the process to exit.
2. If it is still there: SIGTERM to the recorded pid (after matching it
   against the record again); wait `--stop-timeout`.
3. If it is still there: with `--force`, SIGKILL; without it, exit 8 and the
   daemon keeps running.
4. A daemon that shut down gracefully removed its own files. After a kill,
   the CLI removes the pid file and socket once the process is gone and the
   kernel has released the daemon lock.

`stop_method` in the output says which step worked. A daemon without a valid
pid file can only be stopped gracefully; if it ignores the request, stop it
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

A sandboxed alternative that runs `craft-daemon` directly ships in
`packaging/` and every release archive: see [systemd.md](systemd.md). Use one
or the other.

The service runs `craft daemon start --foreground`, so stale file handling
and the ownership checks are the same as for a manual start.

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
| `the daemon exited during startup` | The error quotes the log; `craft daemon logs`. A second daemon exits this way because the first holds the daemon lock. |
| `the daemon did not answer system.health` (exit 8) | Raise `--wait-timeout`; check `craft daemon logs`. |
| `refusing to use the runtime directory` | `chmod 700 <dir>`, and make sure you own it. |
| `warning: runtime directory … refused: … is owned by another user` | craft fell back to the next candidate and says which; nothing is broken. Usually `XDG_RUNTIME_DIR` was inherited through `su`/`sudo`: unset it, or set `CRAFT_RUNTIME_DIR` to a `0700` directory of yours. |
| `the runtime directory given by CRAFT_RUNTIME_DIR cannot be used` | The directory you named is refused (reason in the message: owner, mode, symlink, length); fix it (`mkdir -m 700 <dir>` / `chmod 700 <dir>`) or unset the variable. No other location is tried for an explicit one. |
| `no usable runtime directory` | Every candidate was refused; the message lists each. Set `CRAFT_RUNTIME_DIR` to a private directory you own. |
| `refusing to connect to an untrusted socket` (exit 4) | The socket is owned by another user or reachable by others; `craft doctor`. |
| `state: stale` | A daemon died; `craft daemon start` cleans up and starts a new one. |
| `state: starting` for a long time | A process holds the daemon lock but does not serve; `craft daemon logs`, then `craft daemon stop --force`. |
| Anything else | `craft doctor` checks directories, permissions, configuration, credentials, tools and the daemon, and prints a remediation for each finding. |

## Platform limits

* **Windows:** `craft daemon start|stop|restart|status|logs` report
  `unsupported`. There is no unix socket transport, no signal delivery and no
  ACL inspection in the CLI yet. `craft config`, `craft init` and
  `craft completions` work.
* **Non-Linux unix:** the process start time is not read, so the pid-reuse
  guard reduces to "the pid is alive"; the daemon lock still prevents
  cleaning up after a live daemon. Liveness uses `kill(pid, 0)`, so a zombie
  daemon is reported as alive until its parent reaps it.
* **Remote daemons:** `craft daemon` manages a local process only. Use
  `--url` with the other commands to talk to a remote daemon.
