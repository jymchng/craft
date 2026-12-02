# Installing a release

Prebuilt archives are attached to each GitHub release of `jymchng/craft` from the first tagged
version on. Until then, build from source ([installation](../getting-started/installation.md)).

| Platform | Archive target | Support |
|---|---|---|
| Linux x86_64, glibc 2.35+ | `x86_64-unknown-linux-gnu` | tier 1 |
| Linux aarch64, glibc 2.35+ | `aarch64-unknown-linux-gnu` | tier 1 |
| macOS on Apple silicon | `aarch64-apple-darwin` | tier 2: built when it succeeds, tested best effort |

Intel macOS, musl-based distributions (Alpine) and Windows have no prebuilt archives: build
from source.

## With the installer

```bash
curl -fsSL https://github.com/jymchng/craft/releases/latest/download/install.sh | sh
```

or, to pin a version and choose the directory:

```bash
curl -fsSLO https://github.com/jymchng/craft/releases/download/v0.1.0/install.sh
sh install.sh --version 0.1.0 --dir ~/.local/bin
```

`install.sh` detects the target from `uname`, downloads
`craft-<version>-<target>.tar.gz` and its `.sha256`, refuses a checksum mismatch, and copies
`craft`, `craft-daemon` (and `craft-worker` when the release has it) into the directory
(default `~/.local/bin`, or `CRAFT_INSTALL_DIR`). Each binary is replaced by a rename, so
upgrading over a running daemon is safe; the running process keeps the old binary until it
restarts. The installer never uses `sudo`, never edits your shell profile, and never starts or
enables a service. It needs `curl` or `wget`, `tar`, and `sha256sum` or `shasum`.

The checksum comes from the same release as the archive. It catches a corrupted download, not a
tampered release; releases are not signed yet.

## By hand

```bash
version=0.1.0
target=x86_64-unknown-linux-gnu
base=https://github.com/jymchng/craft/releases/download/v$version
curl -fsSLO "$base/craft-$version-$target.tar.gz"
curl -fsSLO "$base/craft-$version-$target.tar.gz.sha256"
sha256sum -c "craft-$version-$target.tar.gz.sha256"     # macOS: shasum -a 256 -c
tar -xzf "craft-$version-$target.tar.gz"
install -m 0755 "craft-$version-$target"/bin/* ~/.local/bin/
```

`SHA256SUMS` on the release lists every archive and `install.sh`.

## Archive contents

```text
craft-<version>-<target>/
├── bin/
│   ├── craft
│   ├── craft-daemon
│   └── craft-worker            (once the worker executable ships)
├── README.md
├── CHANGELOG.md
└── packaging/
    ├── install.sh
    ├── systemd/craft-daemon.service
    └── launchd/dev.craft.craft-daemon.plist
```

Keep the executables in one directory: `craft daemon start` looks for `craft-daemon` next to
`craft` before it searches `PATH` ([daemon.md](daemon.md#which-executable)).

## After installing

```bash
craft --version
craft init
craft daemon start          # or run it as a service: systemd.md
craft doctor
```

To run the daemon under systemd or launchd, see [systemd.md](systemd.md).

## Upgrading

1. Install the new version over the old one (installer or by hand).
2. Restart the daemon: `systemctl --user restart craft-daemon`, or `craft daemon restart`.
   Shutdown is graceful; sessions are durable and resume or are reported interrupted after the
   restart. The daemon applies pending database migrations at startup, after copying the
   database (by default) to `<db>.pre-migration-v<N>.bak` ([backups](../operations/backups.md)).
3. Read the release notes (the `CHANGELOG.md` section of the version) for configuration
   changes; `craft-daemon --check` validates the configuration without starting anything.

Downgrading across a database migration is not supported: an older daemon does not know the
newer migrations and refuses to open the database. To go back, restore the pre-migration backup
with the older version installed.

## Uninstalling

```bash
systemctl --user disable --now craft-daemon.service 2>/dev/null   # if installed as a service
rm ~/.local/bin/craft ~/.local/bin/craft-daemon ~/.local/bin/craft-worker
```

Your data (`~/.local/share/craft`, `~/.local/state/craft`) and configuration (`~/.config/craft`)
are left in place; remove them yourself if you no longer need them.
