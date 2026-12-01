# Changelog

All notable changes to this project are documented here, following
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added
- Workspace scaffolding.
- Ephemeral stream delivery (ADR 0015): `stream.notify` notification (`StreamUpdate`,
  `StreamNotifyParams`, `StreamSequencer`), `EphemeralSink` port implemented by the subscription
  hub, `StoreGateway::with_ephemeral_sink`, SSE `event: stream`, SDK `SessionEvent::Stream` and a
  snapshot-aware `ItemTextTracker`.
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
