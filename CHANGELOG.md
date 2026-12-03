# Changelog

All notable changes to this project are documented here, following
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Changed
- TUI composer keys follow Claude Code (spec:
  `docs/research/tui/claude-code-composer-keys.md`; keys: `docs/tui/keybindings.md`):
  - **Up / Down** move by displayed (wrapped) row at the composer width and keep the column;
    history is reached only from the first or last row. **Ctrl+P / Ctrl+N** are now the same
    commands (`composer.up`, `composer.down`) instead of jumping straight to history.
  - **Up from the first row takes back every queued input**, one per line in queue order, ahead
    of the draft (it used to take only the newest, and only on an empty composer). Enter queues
    the result again as one input. Alt+Up does the same from any row.
  - **Esc** while a turn runs interrupts and leaves the queue and the draft alone; the queued
    inputs are sent next. It used to move the queue into the composer. Interrupting a turn that
    has produced nothing puts its prompt back into an empty composer.
  - **Esc Esc with a draft clears it** (first press: `esc again to clear`); Up brings it back.
    A single Esc still never discards the draft; Esc Esc on an empty composer still opens rewind.
  - **Queued inputs are delivered as one message**: into the running turn when its tool calls
    finish (`turn.steer`), otherwise as one `turn.start` when the turn ends, joined by line
    breaks. They used to run as one turn each, after the turn.
  - **Send now** (`composer.steer`: Ctrl+X Ctrl+S, Ctrl+Enter, Alt+S, `/steer`) sends all queued
    inputs to the running turn and queues the draft behind them. It used to steer the draft, or
    only the oldest queued input.
  - **History search (Ctrl+R)**: Enter accepts the match and sends it, Tab and Esc accept it for
    editing, Ctrl+C (or Backspace on an empty query) cancels and restores the input. Enter used
    to keep the match without sending and Esc used to cancel.
  - An input enters the prompt history when it is sent or taken back, not when it is queued, so
    `/unqueue` leaves no entry behind. History stores the text as sent (collapsed pastes
    expanded).
  - **Cleared drafts** (Ctrl+C, Esc Esc) are kept in memory for this run only, the newest ten,
    and are no longer written to the prompt history store. Up still brings them back, also
    after a send.
  - **History order**: Up meets the open session's inputs first, then those of the workspace's
    other sessions (each by time). It used to walk the workspace's inputs by time alone.
  - A queued input keeps its collapsed pastes: the queue and a take back show the
    `[Pasted text #N +L lines]` placeholder; the full text is sent.
  - Vim mode: `/` in NORMAL mode opens the history search.
  - **Up after an interrupt**: the first Up on an empty composer after craft interrupted a
    turn gives that turn's prompt back, also when it was not the newest history entry. The
    turn stays in the conversation (Claude Code also rewinds; craft's rewind is a fork).
  - **Left with a queue** stays in the conversation with a notice instead of leaving to the hub,
    which used to drop the queued inputs.
  - An input that cannot be queued (full queue) or sent comes back into the composer as typed,
    collapsed pastes included.
  - Queued inputs are listed dimmed at the end of the conversation with
    `⎿  Queued · ctrl+x ctrl+s to send now`; the placeholder becomes
    `Press up to edit queued messages`.
- Child sessions are **equivalent sessions** (owner decision): a child inherits the settings it
  does not set (model, provider, tool lists, budgets, ...) and is never narrowed against its
  parent. Its budgets are no longer clamped to the parent's configured budgets
  (`Session::new_child`, `SessionConfig::overlay_on`) or to the parent's remaining budget (the
  `delegate` tool's `budget` is the child's own budget, as given). Depth, fan-out and
  live-descendant limits still apply.

### Added
- TUI: an edit made to a recalled history entry stays with that entry while Up/Down move on;
  the composer rule shows `History n/m` while an earlier input is shown; a recalled `/command`
  or `@path` opens no completion popup until it is edited.
- TUI: two-key bindings through a prefix key: `composer.prefix` (Ctrl+X) and the
  `component:composer-prefix` key scope; Ctrl+X Ctrl+S is "send now" on every terminal.
- TUI: vim normal mode `k` on the first line and `j` on the last are the composer's Up and Down
  (queued inputs first, then history).
- Custom agent definitions (`docs/extensions/agents.md`): `.claude/agents/*.md` and
  `.agents/agents/*.md` (project), `~/.claude/agents` and `~/.agents/agents` (user), parsed
  with budgeted `serde-saphyr` YAML; Claude Code tool names mapped to Craft tools; project over
  user over built-in, with untrusted projects unable to shadow or to keep non-read-only tools;
  the resolved definition is snapshotted onto the child session (`SessionConfig.agent_definition`).
  New method `agent.definitions.list`; `[agent.definitions]` configuration.
- `[agent.delegation]`: `max_depth` (3), `max_children` (20), `max_live_descendants` (20 per
  root), delegation timeouts (`timeout_secs` on `delegate`, `agent.spawn`, `agent.delegate`;
  `DelegationStatus::timed_out`, error `delegation.timed_out`, enforced by the daemon's
  `DelegationSweeper`).
- Usage roll-up: `AgentActivity.tree_total_tokens` / `tree_cost_micro_usd` / `descendants` /
  `active_descendants`, `session.usage { include_children }`, `SessionSummary.child_count` /
  `active_children`; activity `tool_call_count`, `last_tool`, `last_activity_text`, `color`,
  `deadline`.
- `agent.progress` is produced by the control plane for each child tool call, on the parent's
  live stream, with `stream_seq` = the child's durable tool-call count.
- Steering items record their author (`UserMessage.author`, wire `UserMessagePayload.author`).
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
