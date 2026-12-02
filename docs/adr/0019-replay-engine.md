# ADR 0019: Replay engine, replay sessions and the local trace store

- Status: Accepted
- Date: 2026-12-01
- Related: ADR 0004 (execution supervision), 0007 (crate boundaries), 0010 (execution,
  turn, runtime), 0011 (ports), 0012 (schema conventions); PRD 04 §6.2, §10-§13, §16.4,
  §20.5-§20.6; `docs/architecture/replay.md`, `docs/api/debugging-and-replay.md`

## Context

The protocol already defined `replay.*`, `execution.timeline`, `trace.get`, `span.get`,
`checkpoint.create` and `diagnostics.export`, and the domain had `ReplayManifest`,
replay modes and tool replay policies, but nothing executed a replay. Three constraints
shape the design:

1. `craft-server` may depend only on application, protocol, domain, config and
   observability (ADR 0007); anything the server answers must be an application service.
2. Replays that execute must run "through the normal supervisor/worker path": fenced,
   observable, cancellable, recoverable, never a side task.
3. A replay must never overwrite (or pollute) the original history, and its agent must see
   the original conversation prefix, not the original answers.

## Decision

1. **Split control plane and execution plane.** `craft-application` owns manifests, input
   capture, replay sessions, scheduling, comparison, timelines, traces, explicit
   checkpoints and export (`ReplayService`, `DebugService`). The new crate
   **`craft-replay`** owns the execution plane: `RecordedProvider`, `RecordedToolHost`,
   `ReplayConversationSource` and `ReplayTurnRunner`. Dependencies: `craft-replay` ->
   domain, application, runtime, provider, observability; only `craft-daemon` depends on
   `craft-replay`.
2. **Replay sessions.** Each replay gets its own root session (tagged `replay`). Its log
   holds the `replay.*` events and the replay execution. The source session is never
   written. `Execution::for_replay` creates the replay execution with the replayed
   execution as parent although it lives in another session; repositories allow a
   cross-session parent only for `Replay`/`Branch` executions with `replay_id` set.
3. **Normal path.** `ReplayService::start` commits the execution (pre-created with the
   turn as trigger, so the supervisor adopts it), the turn and its input item in one unit of
   work and enqueues the turn with the normal scheduler. The worker's runner is wrapped by
   `ReplayTurnRunner`, which asks the control plane for the plan (`ReplayRecords` port) and
   runs the same `AgentRunner` with recorded or live collaborators. A `ReplayRuntime` port
   reports which modes the composition can execute; without it executing modes are refused.
4. **Judge in the control plane.** Divergence detection is a pure function over durable
   records, run by the reconciler (periodic task owned by the daemon, and lazily on reads)
   once the replay turn is terminal. It appends `replay.diverged` (with the structured
   divergence in the new optional `divergence` field) and `replay.completed`.
5. **Confirmation follows `ReplayManifest::may_cause_external_side_effects`**, enforced by
   the domain at `start` (moved from creation) and by the server (`-32028`).
6. **Local trace store.** Migration `0003_spans` adds `spans` (identity `(trace_id,
   span_id)`, merge-on-write). Spans are recorded by decorators around the worker gateway
   and the tool host (`craft-runtime::spans`), not inside the agent loop. Migration 0003 is
   independent of 0002 (API tokens): it only adds a table.

## Consequences

- Positive: the source history is provably untouched; replays are ordinary sessions,
  executions and turns (inspectable with every existing method, cancellable with
  `turn.cancel`, recovered like any turn); the agent loop needed no change.
- Positive: deterministic simulation needs no network and no credentials.
- Negative: recorded responses are reconstructed from the transcript when payloads were not
  captured (no reasoning content, no provider metadata); the manifest says so.
- Negative: replay sessions appear in `session.list` (tagged `replay`); clients filter by tag.
- Negative: branch replays restart at the beginning of the checkpoint's turn (no mid-turn
  resumption), and a forked session's later turns do not see the source prefix (existing
  `session.fork` behaviour).
- Negative: the replay timeline is assembled in memory per request (bounded by the record
  limits) and pages by offset.

## Alternatives considered

| Alternative | Why rejected |
|---|---|
| Replay execution inside the source session | Pollutes the source transcript and event log; the agent would see the original answers in its context; blocks the session's single execution slot |
| Separate replay task that runs `AgentRunner` itself | Bypasses supervision, fencing, recovery and cancellation of the normal path |
| `craft-server` depends on `craft-replay` | Violates ADR 0007 (the server would link the runtime) |
| Divergence detection in the worker | The worker would need the source records and would judge its own run; the control plane already has everything durable |
| Copy the prefix items into the replay session | Duplicates content (capture policy, redaction scope); the conversation source decorator gives the same context without copies |
