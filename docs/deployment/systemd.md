# Running the daemon as a service

Two ways to keep `craft-daemon` running for your user:

| | `craft daemon install` | Packaged unit (this page) |
|---|---|---|
| File | `~/.config/systemd/user/craft.service` | `~/.config/systemd/user/craft-daemon.service` |
| Runs | `craft daemon start --foreground` (the CLI supervises the daemon) | `craft-daemon` directly |
| Sandbox | none | read-only system, private `/tmp`, no privilege gain |
| Written by | the CLI, with your paths filled in ([daemon.md](daemon.md#service-definitions)) | you, from `packaging/systemd/` in the release archive |

Use **one** of them. Both take the same daemon lock, so a second one fails to start (the
packaged unit declares `Conflicts=craft.service`, so starting it stops the other).

## Linux: systemd user unit

The unit is `packaging/systemd/craft-daemon.service` (in the repository and in every release
archive). It expects the binaries in `~/.local/bin`, where [install.sh](install.md) puts them.

```bash
install -Dm0644 packaging/systemd/craft-daemon.service \
  ~/.config/systemd/user/craft-daemon.service
systemctl --user daemon-reload
systemctl --user enable --now craft-daemon.service
loginctl enable-linger "$USER"            # optional: keep it running after logout
```

Check and operate it:

```bash
systemctl --user status craft-daemon      # state, pid
journalctl --user -u craft-daemon -f      # logs (the daemon logs to stderr)
craft daemon status                       # the protocol view: version, sessions
systemctl --user restart craft-daemon
systemctl --user stop craft-daemon        # graceful: SIGTERM, ordered shutdown
```

`craft daemon stop` also works: it stops the daemon gracefully through the protocol, and systemd
does not restart a daemon that exits cleanly. `craft daemon start` is refused while the service
runs (the lock is held).

### What the unit does

| Setting | Why |
|---|---|
| `ExecStart=craft-daemon` | Foreground daemon with the default listeners: the unix socket and TCP `127.0.0.1:8787` (`[server]` in the configuration; `--no-tcp` or `--listen` in a drop-in). |
| `RuntimeDirectory=craft`, `RuntimeDirectoryMode=0700`, `CRAFT_RUNTIME_DIR=%t/craft` | The runtime directory (`/run/user/<uid>/craft`: socket, pid file, lock) is created private, as the daemon requires, and removed on stop. This is the directory the CLI looks in by default. |
| `KillMode=mixed`, `TimeoutStopSec=80` | `systemctl stop` sends SIGTERM to the daemon only; the daemon stops its workers and tool processes within `[shutdown] deadline_seconds` (default 60) plus up to 15 s to close storage. Whatever remains after 80 s is killed. |
| `Restart=on-failure`, `RestartPreventExitStatus=1 2 3` | Restarts after a crash, not after a configuration error (1), a usage error (2) or "another daemon is running" (3): the daemon validates its configuration at startup, prints the diagnostics to the journal and exits 1, and the unit stays failed instead of looping. There is deliberately no `ExecStartPre=craft-daemon --check`, because `RestartPreventExitStatus=` does not apply to `ExecStartPre=` and a bad configuration would restart forever. Sessions are durable: after a restart they are recovered or reported as interrupted. |
| `UMask=0077` | Files the daemon and its tools create are private by default. |

Data and configuration stay where they always are: the database and artifacts in
`~/.local/share/craft`, logs and state in `~/.local/state/craft`, configuration in
`~/.config/craft` (see [configuration](../getting-started/configuration.md)).

### Sandbox

| Setting | Effect |
|---|---|
| `NoNewPrivileges=yes`, `RestrictSUIDSGID=yes` | Nothing the daemon runs can gain privileges: `sudo` and setuid programs fail inside agent commands. |
| `ProtectSystem=strict` | The whole file system is read-only for the daemon and everything it runs, except the API file systems and the paths below. |
| `ReadWritePaths=%h` | Your home directory stays writable: agent tools edit files, run builds and use git in your workspaces. |
| `ReadOnlyPaths=-%h/.config/craft` | The daemon reads its configuration and credentials but never writes them. |
| `PrivateTmp=yes` | A private `/tmp` and `/var/tmp`, discarded on stop. |
| `ProtectKernelTunables`, `ProtectKernelModules`, `ProtectControlGroups`, `RestrictRealtime`, `LockPersonality` | Standard hardening; none of it is needed by craft or ordinary build tools. |

The home directory is writable on purpose: the daemon's job is to change files in your
workspaces, and the in-process worker does that from the daemon process. The sandbox protects the
rest of the system, not your home directory; the permission system (approvals, path policy,
sensitive-file rules) protects that.

**Workspaces outside your home directory** are read-only until you allow them:

```bash
systemctl --user edit craft-daemon.service
```

```ini
[Service]
ReadWritePaths=/srv/code /mnt/work
```

**Binaries elsewhere** (for example `/usr/local/bin`): override the command in a drop-in. The
empty assignment clears the packaged one first.

```ini
[Service]
ExecStart=
ExecStart=/usr/local/bin/craft-daemon
```

**Unprivileged user namespaces.** In a *user* unit, `ProtectSystem=`, `PrivateTmp=` and the
`Protect*=` options make systemd run the service in a user namespace (`PrivateUsers=yes` is
implied). If your system disables unprivileged user namespaces (some hardened kernels and
container hosts), the service fails to start with a namespace or `status=218/CAPABILITIES`
error. Either enable them, or remove the sandbox in a drop-in and rely on `NoNewPrivileges=`:

```ini
[Service]
ProtectSystem=no
ReadWritePaths=
ReadOnlyPaths=
PrivateTmp=no
ProtectKernelTunables=no
ProtectKernelModules=no
ProtectControlGroups=no
```

Inside the namespace, files owned by other users show as owned by `nobody`. Access checks still
use the real ids, so group-based access (for example the `docker` group for the container
executor's socket) keeps working.

### Not supported

- A **system** unit (`/etc/systemd/system`, `User=`) is not provided. The daemon is per user:
  its runtime directory, socket authentication (peer uid) and data are all tied to one user.
- Socket activation: the daemon creates and validates its socket itself.

## macOS: launchd agent

`packaging/launchd/dev.craft.craft-daemon.plist` is a template: launchd expands neither `~` nor
`$HOME`, so fill in the binary and log directories:

```bash
mkdir -p ~/Library/Logs/craft ~/Library/LaunchAgents
sed -e "s|@BINDIR@|$HOME/.local/bin|g" -e "s|@LOGDIR@|$HOME/Library/Logs/craft|g" \
  packaging/launchd/dev.craft.craft-daemon.plist \
  > ~/Library/LaunchAgents/dev.craft.craft-daemon.plist
launchctl bootstrap "gui/$(id -u)" ~/Library/LaunchAgents/dev.craft.craft-daemon.plist
launchctl print "gui/$(id -u)/dev.craft.craft-daemon"      # state
launchctl bootout "gui/$(id -u)/dev.craft.craft-daemon"    # stop and unload
```

The agent starts at login, restarts the daemon after a crash (not after a clean exit), gives it
80 s to shut down, and logs to `~/Library/Logs/craft/daemon.log`. There is no sandbox. `craft
daemon install` writes an equivalent agent (`dev.craft.daemon`) with the paths already filled
in; again, use one or the other. macOS is a tier-2 platform
([ADR 0020](../adr/0020-release-packaging.md)): this agent is not exercised in CI.
