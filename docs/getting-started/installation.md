# Installation

craft is built from source here. Tagged releases also ship prebuilt Linux and macOS archives
and an installer: see [installing a release](../deployment/install.md).

## Requirements

* Rust stable, 1.94 or newer (`rust-version` in `Cargo.toml`; `rust-toolchain.toml` selects
  `stable`).
* Linux or macOS for the daemon management commands. On Windows the `craft`
  executable builds and the file-based commands work, but
  `craft daemon start|stop|status|logs` report `unsupported`.
* `git` on `PATH` for workspace features; `docker` only for the container
  executor. `craft doctor` checks both.

## Build and install the CLI

From the repository root:

```bash
cargo build --release -p craft-cli      # produces target/release/craft
install -m 755 target/release/craft ~/.local/bin/craft
```

or, to let cargo install it into `~/.cargo/bin`:

```bash
cargo install --path crates/craft-cli --locked
```

Optional feature: `--features tls` enables `wss://` and `https://` daemon
URLs (rustls). Unix sockets and `ws://` need no feature.

Check it:

```bash
craft --version
craft version        # also shows the daemon's version when one is reachable
```

## The daemon executable

`craft` is a client. The daemon it talks to is a separate executable,
`craft-daemon` (package `craft-daemon`), which comes from the server
integration wave; check whether your checkout already contains it
(`cargo build --release -p craft-daemon`). `craft daemon start` looks for
it, in order, at `--daemon-bin <path>`, `$CRAFT_DAEMON_BIN`, next to the
`craft` executable, and on `PATH`, so installing both executables into the
same directory is enough. See [../deployment/daemon.md](../deployment/daemon.md).

Until the daemon exists, everything that needs no daemon works:
`craft init`, `craft config show|validate|migrate`, `craft doctor --local`,
`craft completions`, `craft daemon install --dry-run`.

## First-time setup

```bash
craft init
```

creates, without ever overwriting anything that exists:

| What | Default location (Linux) | Mode |
|---|---|---|
| configuration directory and `config.toml` | `~/.config/craft/` | `0700`, file `0600` |
| data directory (database, artifacts) | `~/.local/share/craft/` | `0700` |
| state directory and `logs/` | `~/.local/state/craft/` | `0700` |
| runtime directory (socket, pid file) | `$XDG_RUNTIME_DIR/craft/` | `0700` |

`CRAFT_CONFIG_DIR`, `CRAFT_DATA_DIR`, `CRAFT_STATE_DIR` and
`CRAFT_RUNTIME_DIR` override the locations; macOS and Windows defaults are
listed in [configuration.md](configuration.md#directories). `craft init
--dry-run` shows what would be created.

The generated `config.toml` is valid as written and contains commented
examples. Secrets never go into it: credentials are references to an
environment variable, a file or a keyring entry.

## Shell completions

```bash
craft completions bash > ~/.local/share/bash-completion/completions/craft
craft completions zsh  > ~/.zfunc/_craft
craft completions fish > ~/.config/fish/completions/craft.fish
```

`powershell` and `elvish` are also supported.

## Verify

```bash
craft doctor
```

checks directories and permissions, the configuration, that credential
references can be resolved (without printing the secrets), `git` and
`docker`, the daemon executable and the daemon's state. Each warning or
failure comes with the command that fixes it. The exit code is non-zero when
a check fails (`--strict`: also on warnings).

## Upgrading

Rebuild and replace the executable. `craft version` shows the protocol range
of the client and of the running daemon; they must overlap. After an upgrade
that changes the configuration schema:

```bash
craft config migrate            # dry run: shows the migrated file
craft config migrate --write    # rewrites it, keeping a backup next to it
```

## Uninstalling

```bash
craft daemon stop
craft daemon uninstall          # removes the service definition, if installed
rm ~/.local/bin/craft
```

The configuration, data and state directories are yours; nothing removes
them automatically.
