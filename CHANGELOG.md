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

### Fixed
- `craft-server` now sends the **documented wire payload** for every durable event type on every
  path (live `event.notify`, replay, `event.list`, `event.replay`, SSE, recent events of
  `agent.inspect` / `runtime.inspect`). It used to send the stored payload verbatim, which most
  documented payload types could not decode (`docs/api/compatibility.md`,
  inventory in `docs/api/events.md`).
- Wire items (`item.get`, `item.list`, item events) carry the documented `raw` text fallback.

### Changed
- `message.updated` is the durable snapshot notice of a streaming message
  (`MessageEventPayload.snapshot`, additive); it carries no text.
- `item.delta`, `tool.execution.output`, `process.output` and `agent.progress` are no longer
  appended to the event log by the worker gateway and no longer consume session sequence numbers.
  They are delivered live only, to clients that negotiated `streaming`
  (`docs/api/compatibility.md`).
- `craft-application::services`: project, workspace, session, turn, attachment, event / subscription,
  approval, orchestration, recovery and diagnostics services with an outbox relay and approval sweeper
  (see `docs/architecture/application-services.md`).
