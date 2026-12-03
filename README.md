# craft

A durable, multi-client coding-agent platform in Rust.

The agent runtime lives in a daemon, not in a user interface. Sessions keep
running when no client is attached; any client (command line, terminal UI,
later web, mobile or IDE) can inspect, follow, steer and approve the same
session through one public protocol, and can reconnect and replay what it
missed from durable history.

> **Status: under construction.** The crates below exist with tests. The
> daemon executable that wires them together, and the terminal UI, are not
> built yet. Nothing here is production-ready.

## What exists

| Crate | Role |
|---|---|
| `craft-domain` | Pure domain model: identifiers, entities, state machines, events, authorization. |
| `craft-protocol` | The public, versioned wire contract (JSON-RPC methods, DTOs, events). No dependency on other craft crates. |
| `craft-application` | Ports (traits) implemented by the infrastructure crates, with contract tests. |
| `craft-storage` | SQLite implementation of the persistence ports: schema, migrations, event log, outbox. |
| `craft-memory` | Agentic memory core (depends on `craft-domain` only): Claude Code file-layout codec, sanitiser and secret rejection, `[[link]]` and claim extraction, the size-capped, cache-stable memory index. See [docs/architecture/memory.md](docs/architecture/memory.md). |
| `craft-config` | Layered, validated configuration and platform directories. |
| `craft-observability` | Tracing setup, secret redaction, metrics, retry and circuit-breaker primitives. |
| `craft-provider`, `craft-provider-testing` | Model provider abstraction and deterministic test doubles. |
| `craft-execution` | Execution backends and managed process supervision. |
| `craft-git` | Git integration, worktrees, workspace manager. |
| `craft-permissions` | Policy engine, approval broker, audit. |
| `craft-artifacts` | Content-addressed artifact storage. |
| `craft-tools` | Tool registry and permission-gated tool lifecycle. |
| `craft-mcp` | Model Context Protocol client: stdio/HTTP servers whose tools run through the tool lifecycle ([guide](docs/extensions/mcp.md)). |
| `craft-runtime` | Agent loop and context engine. |
| `craft-skills` | Agent Skills (`SKILL.md`, as installed by `npx skills add`): discovery, validation, lock-file integrity, progressive disclosure. See [docs/extensions/skills.md](docs/extensions/skills.md). |
| `craft-instructions` | Instruction files (`CLAUDE.md` / `AGENTS.md` family): discovery, `@path` imports, rules, caps and diagnostics, on-demand activation. A pure resolver without I/O of its own ([docs](docs/architecture/memory.md)). |
| `craft-replay` | Replay execution plane: recorded provider and tool hosts, the replay-aware turn runner ([docs](docs/architecture/replay.md)). |
| `craft-client` | The Rust SDK for the protocol: transports, typed API, replayable subscriptions. |
| `craft-cli` | The `craft` executable: a protocol client plus daemon management and local diagnostics. |
| `craft-tui` | Terminal UI client. Skeleton only: `run()` reports that it is not implemented. |
| `craft-worker` | The optional worker-process executable (`[execution.workers] mode = "process"`), see [docs/deployment/workers.md](docs/deployment/workers.md). |

See [docs/roadmap.md](docs/roadmap.md) for what is not built yet.

## The `craft` command line

```bash
cargo build --release -p craft-cli        # target/release/craft
craft init                                # directories and a default config
craft config validate                     # explain configuration problems
craft config profiles                     # named configuration profiles (`craft --profile fast ...`)
craft doctor                              # check the installation
craft daemon start                        # needs the daemon executable
craft                                     # terminal UI
craft agents                              # terminal UI on the agent hub: every session at a glance
craft -p "explain this repository"        # one headless turn (starts the daemon if needed)
craft -c                                  # reopen the latest session of this directory
craft -r ses_...                          # open a session by id (-r alone: session picker)
```

Headless mode (`-p`, output formats, exit codes, approvals):
[docs/getting-started/headless.md](docs/getting-started/headless.md).

Works today without a daemon: `craft init`, `craft config
show|validate|profiles|migrate`, `craft doctor --local`, `craft completions <shell>`,
`craft daemon install --dry-run`.

Implemented as protocol clients and tested against a protocol-level fake
daemon; they need a real daemon to be useful: `craft session ...` (create,
list, inspect, attach, send, resume, fork, archive, interrupt, cancel,
terminate, transcript, events, tree), `craft turn ...`, `craft permission
...`, `craft process ...`, `craft agent ...`, `craft project ...`, `craft
workspace ...`, `craft provider list`, `craft model list`, `craft execution
...`, `craft replay ...`, `craft diagnostics ...`, and the daemon management
commands `craft daemon start|stop|restart|status|logs`.

Every command has `--json` output with a documented schema and stable exit
codes.

## Documentation

* Getting started: [installation](docs/getting-started/installation.md),
  [quickstart](docs/getting-started/quickstart.md),
  [configuration](docs/getting-started/configuration.md),
  [headless `craft -p`](docs/getting-started/headless.md)
* Running the daemon: [docs/deployment/daemon.md](docs/deployment/daemon.md)
* Protocol: [protocol](docs/api/protocol.md), [requests](docs/api/requests.md),
  [events](docs/api/events.md), [errors](docs/api/errors.md),
  [Rust SDK](docs/api/sdk.md), [CLI output and exit codes](docs/api/cli-output.md)
* Architecture: [overview](docs/architecture/overview.md),
  [multi-client](docs/architecture/multi-client-architecture.md),
  [decisions](docs/adr/)
* Engineering standards: [AGENTS.md](AGENTS.md)

## Development

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

Rust stable 1.94 or newer, edition 2024, `unsafe` forbidden workspace-wide.

Line coverage is measured with `cargo tarpaulin` (configuration in
`tarpaulin.toml`); see [docs/development/coverage.md](docs/development/coverage.md)
for commands, current per-crate numbers and the coverage floors.

## License

MIT OR Apache-2.0.
