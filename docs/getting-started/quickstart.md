# Quickstart

This walks through the `craft` command line. It assumes `craft` is installed
([installation.md](installation.md)).

> Every command below is exercised against the real daemon executable by
> the end-to-end suite (`crates/craft-e2e`, see
> [../development/testing.md](../development/testing.md)); the terminal UI is
> driven there in a real pseudo-terminal.

## 1. Set up

```bash
craft init                 # directories and a default config.toml
craft config validate      # explains every problem in the configuration
craft doctor               # is everything in place?
```

Add a provider to `~/.config/craft/config.toml`. The key is a reference,
never the secret itself:

```toml
[[providers]]
name = "anthropic"
kind = "anthropic"
api_key = { env = "ANTHROPIC_API_KEY" }

[agent]
default_provider = "anthropic"
```

`craft config show --provenance` prints the merged configuration and which
layer set each key. Reference: [configuration.md](configuration.md).

## 2. Start the daemon *(needs the daemon executable)*

```bash
craft daemon start         # background; returns when it answers system.health
craft daemon status        # pid, uptime, version, socket, active sessions
craft daemon logs -f       # follow the log
```

The daemon keeps running after the terminal closes, and so do the sessions
in it. Details: [../deployment/daemon.md](../deployment/daemon.md).

## 3. Work with sessions *(needs a daemon)*

```bash
craft session create --title "Fix the flaky test" --mode background
craft session list
craft session send ses_01J... "The test in tests/retry.rs fails one run in ten. Find out why."
```

`send` starts a turn and returns immediately. It prints the idempotency key
it used; if the command is interrupted and you are not sure the turn was
started, repeat it with `--idempotency-key <key>` and no second turn can
start.

Look at a session without attaching to it:

```bash
craft session inspect ses_01J...     # status, active turn, runtime, child agents,
                                     # pending approvals, recent events
craft session transcript ses_01J... --latest
craft session tree ses_01J...        # child sessions of delegated agents
```

Follow it live:

```bash
craft session attach ses_01J... --follow
```

Ctrl-C detaches. It never interrupts the session: the agent keeps working in
the daemon, and `craft session attach ses_01J... --follow --after <sequence>`
resumes the stream exactly where it stopped. To wait for a turn instead:

```bash
craft session send ses_01J... "Now fix it." --wait
```

Control:

```bash
craft session interrupt ses_01J...   # stop the active turn; the session stays resumable
craft session resume ses_01J...
craft session cancel ses_01J...      # cancel active and queued turns
craft session archive ses_01J...
```

## 4. Approvals

When the agent needs permission, the request is durable and visible to every
client:

```bash
craft permission list                         # pending requests
craft permission list --watch                 # print them as they appear
craft permission approve apr_01J... --scope session --reason "tests only"
craft permission reject  apr_01J... --reason "do not touch the lockfile"
```

## 5. Processes, diagnostics, debugging

```bash
craft process list ses_01J...
craft process logs prc_01J... --follow

craft diagnostics                    # the daemon's own health report
craft diagnostics workers
craft diagnostics export ses_01J... --out bundle.json   # sanitized by default

craft execution inspect exn_01J...
craft execution trace exn_01J...
craft replay create ses_01J... --execution exn_01J...   # inspection replay
```

## 6. Scripting

Every command accepts `--json`. One-shot commands print one document:

```bash
craft session list --json | jq -r '.data.items[] | select(.status == "running") | .id'
```

Streaming commands print one JSON document per line:

```bash
craft session attach ses_01J... --follow --json \
  | jq -r 'select(.type == "event") | "\(.data.sequence) \(.data.event_type)"'
```

Exit codes are stable (0 ok, 1 error, 2 usage, 3 daemon unreachable, 4
authentication, 5 not found, 6 conflict, 7 unsupported, 8 timeout, 130
interrupted). Schemas and exit codes: [../api/cli-output.md](../api/cli-output.md).

## Connecting elsewhere

By default `craft` connects to the unix socket in the runtime directory and
authenticates as the local owner. To use another daemon:

```bash
craft --socket /path/to/craft.sock session list
CRAFT_TOKEN=... craft --url ws://127.0.0.1:8787/rpc session list
craft --url ws://host:8787/rpc --token-file ~/.config/craft/token session list
```

A token is read from `--token-file` (which must be mode `0600`) or the
`CRAFT_TOKEN` environment variable. It is never accepted as a command-line
argument, because arguments are visible in the process list and the shell
history.

## The terminal UI

`craft` with no command connects to the daemon and opens the terminal UI.
Without a daemon it prints `start the daemon with: craft daemon start`.

Ctrl+S browses sessions (Enter opens one), Enter sends a message, `a`
approves a pending request, Ctrl+Q leaves, F1 lists every key. Leaving, or
the terminal closing, or the TUI process being killed, only detaches this
client: the session keeps running in the daemon, and opening it again (from
this or any other client) replays what was missed.

Preferences (theme, status line, key overrides, motion, mouse) go in the
`[tui]` section of the configuration file:
[../tui/configuration.md](../tui/configuration.md#in-the-configuration-file).
