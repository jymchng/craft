# Changelog

All notable changes to this project are documented here, following
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added
- Workspace scaffolding.
- Line coverage with `cargo tarpaulin` (`tarpaulin.toml`, LLVM engine): per-crate report and
  floors in `docs/development/coverage.md`, `scripts/coverage-check.py` (summary, least-covered
  files, floor check against `scripts/coverage-floors.toml`) and a non-blocking
  `.github/workflows/coverage.yml` job that uploads `target/coverage/`.
- CI and release packaging (ADR 0020, `docs/development/ci.md`): GitHub Actions CI (fmt, clippy, rustdoc, MSRV 1.94, cargo-deny, grouped tests, e2e, best-effort macOS), tag-driven release archives with SHA-256 checksums and `install.sh`, a sandboxed systemd user unit and a launchd template (`docs/deployment/systemd.md`), and a `Makefile`.
- Ephemeral stream delivery (ADR 0015): `stream.notify` notification (`StreamUpdate`,
  `StreamNotifyParams`, `StreamSequencer`), `EphemeralSink` port implemented by the subscription
  hub, `StoreGateway::with_ephemeral_sink`, SSE `event: stream`, SDK `SessionEvent::Stream` and a
  snapshot-aware `ItemTextTracker`.
- MCP client (`craft-mcp`, ADR 0017, `docs/extensions/mcp.md`): stdio and Streamable HTTP
  servers from `[[mcp.servers]]`, supervised by `McpManager` (health, bounded reconnects,
  deadline shutdown); MCP tools (`mcp__<server>__<tool>`) run through `ToolRuntime` and the
  permission broker (approval by default). New `[[mcp.servers]]` keys: `cwd`,
  `env_passthrough`, `headers`, `header_refs`, `bearer_token`, `connect`,
  `request_timeout_seconds`, `tool_timeout_seconds`, `max_restarts`, `allow_tools`,
  `deny_tools`, `read_only_tools`, `trust`; server names are now validated.
- Agentic memory (WP12 T1, T3, T4; `docs/architecture/memory.md`): the `craft-memory` core and a
  revisioned store with a change feed (migration `0020_memory`), the memory service with the
  `memory.*` protocol methods and events, and the model-facing `memory` tool (`list`, `view`,
  `search`, `save`, `update`, `delete`, `link`, `unlink`, `verify`) available to every session.
  Full-text search uses SQLite FTS5 (migration `0021_memory_search`). The memory index is added to
  every model request; `[memory] auto_recall` (default off) also adds the most relevant bodies.
  Path and symbol claims in a memory are checked against the workspace on `view` and `verify`.
  New permission categories `memory_read` and `memory_write`, allowed by built-in global rules
  that a configured `deny` or `ask` rule overrides. Worker processes reach the store through the
  daemon (`WorkerRequest::Memory`). New `[memory]` keys: `enabled`, `auto_recall`,
  `recall_max_entries`, `recall_max_bytes`.

### Fixed
- `craft-server` now sends the **documented wire payload** for every durable event type on every
  path (live `event.notify`, replay, `event.list`, `event.replay`, SSE, recent events of
  `agent.inspect` / `runtime.inspect`). It used to send the stored payload verbatim, which most
  documented payload types could not decode (`docs/api/compatibility.md`,
  inventory in `docs/api/events.md`).
- Wire items (`item.get`, `item.list`, item events) carry the documented `raw` text fallback.

- Provider compatibility matrix (`docs/development/provider-compatibility.md`, PRD 03 §7/§14.4),
  checked by `compatibility_matrix::the_matrix_names_only_tests_that_exist`; gap-filling adapter
  tests at the `MockedTransport` and `MockedProviderServer` layers; connection-reuse tests
  (`server_connection_reuse.rs`) and `MockedProviderServer::accepted_connections`.
- Live OpenAI-compatible suite (`live_openai.rs`, env-gated on `CRAFT_LIVE_OPENAI_BASE_URL`) and 13
  recorded cassettes under `crates/craft-provider-testing/fixtures/recorded/openai/` (a LiteLLM
  proxy), replayed offline by `recorded_openai.rs` through every mock layer.

### Fixed
- Providers: a `404` is `ModelNotFound` only when the body identifies the model; any other `404`
  (unknown route, HTML, unrecognised error type) is a `Configuration` error pointing at `base_url`,
  without echoing the body.
- Providers: streamed responses read the HTTP body to its end (bounded: 64 KiB, 250 ms) after
  `message_stop` / `[DONE]`, so the connection is reused (5 sequential streamed calls: 2-5
  connections before, 1 after).
- `ProviderRouter`: streamed responses carry `routed_provider` / `routed_attempt` like buffered ones.
- Anthropic: the default `max_tokens` is capped at the model's output limit; thinking blocks with an
  empty signature are never replayed.
- `Retry-After` accepts the RFC 850 and asctime HTTP-date forms.
- OpenAI-compatible: prompt-cache writes reported by proxies (LiteLLM) reach
  `Usage::cache_write_tokens`.

### Changed
- `message.updated` is the durable snapshot notice of a streaming message
  (`MessageEventPayload.snapshot`, additive); it carries no text.

- Session controls (additive, protocol version 1): `session.set_model` (validated against the
  provider registry, durable, applies from the next turn), `session.compact` (manual compaction as a
  fenced compaction turn; `context.compacted` gains `trigger`, `tokens_before`, `tokens_after`;
  `context.compaction_skipped`), `session.context`, `session.usage`, `workspace.list_files`
  (`.gitignore`-aware, policy-filtered), `workspace.status`, `workspace.diff`; `provider.list` and
  `model.list` implemented. Application services `CatalogService`, `SessionControlService`,
  `WorkspaceViewService` with the `ModelCatalog` and `WorkspaceInspector` ports; daemon adapters
  `RegistryModelCatalog` and `ExecutorWorkspaceInspector`.

### Changed
- `session.update` now validates a changed provider / model / reasoning effort like
  `session.set_model` (`-32003`, `details.code`).
- `item.delta`, `tool.execution.output`, `process.output` and `agent.progress` are no longer
  appended to the event log by the worker gateway and no longer consume session sequence numbers.
  They are delivered live only, to clients that negotiated `streaming`
  (`docs/api/compatibility.md`).
- `craft-application::services`: project, workspace, session, turn, attachment, event / subscription,
  approval, orchestration, recovery and diagnostics services with an outbox relay and approval sweeper
  (see `docs/architecture/application-services.md`).
