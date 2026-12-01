# Replay, timelines, traces and diagnostic export

How craft re-walks recorded history (PRD 04 §11), shows what happened
(§12) and exports it (§14). Decision record: [ADR 0019](../adr/0019-replay-engine.md).
Wire contract: [debugging and replay API](../api/debugging-and-replay.md).

## Where the pieces live

| Concern | Owner | Notes |
|---|---|---|
| Manifest, input capture, missing dependencies | `craft-application` `services::debug::{replay, inputs}` | control plane |
| Replay session, execution, turn; scheduling | `ReplayService::start` | through the **normal** scheduler |
| Structural comparison, divergence events | `services::debug::compare`, `ReplayService::reconcile` | control plane, pure functions |
| Execution timeline, replay timeline | `services::debug::timeline`, `ReplayService::timeline` | read model over events + records |
| Trace views | `services::debug::trace` over the `SpanStore` port | `spans` table (migration 0003) |
| Explicit checkpoints, diagnostic export | `DebugService` | sanitized through `PayloadSanitizer` |
| Recorded provider / tools, replay-aware runner | `craft-replay` | execution plane |
| Span recording hooks | `craft-runtime::spans` | additive decorators, the loop is unchanged |
| Wiring | `craft-daemon::compose` | installs the runner, the capability, the sanitizer, the artifact store, the reconciler |

`craft-server` reaches only the application services (ADR 0007); `craft-replay`
depends on the runtime and is composed by the daemon.

## The replay session

Every replay gets its own **replay session** when the manifest is created: a root
session in the source's project and workspace, tagged `replay`, with
`metadata.replay = {replay_id, mode, source_session_id, source_execution_id,
source_event_sequence}`. It holds:

* the replay's `replay.*` events (`created`, `started`, `diverged`, `completed`,
  `failed`);
* for executing modes, the replay **execution** (kind `replay`, or `branch`),
  its turn, items, provider attempts and tool invocations.

The source session is never written by a replay: its event count, revision,
transcript and records are identical before and after (tests assert this). The
replay execution's `parent_execution_id` is the replayed execution; this is the
only execution whose parent lives in another session, and repositories accept it
only when `replay_id` is set (`Execution::for_replay`).

The replay turn's input item takes the replayed turn's **original ordinal**, so
the replay session's transcript continues the source numbering: ordinals below
it belong to the source prefix.

## Modes

| Mode | Runs | Provider | Tools | Confirmation |
|---|---|---|---|---|
| `inspection` | nothing; completes at start | - | - | no |
| `deterministic_simulation` | the agent loop | `RecordedProvider` (no network, no credentials) | recorded results only | no |
| `provider_reexecution` | the agent loop | live provider; `model`/`provider` overrides, `system_instructions` | recorded results only | yes |
| `tool_reexecution` | the agent loop | `RecordedProvider` | recorded, or re-executed per replay policy | yes |
| `branch` | the agent loop from the checkpoint's turn | live | live (normal permissions and approvals) | yes |
| `comparative` | nothing; compares two executions at start | - | - | no |

Confirmation is required when the manifest
[may cause external side effects](../../crates/craft-domain/src/entities/replay.rs)
(`ReplayManifest::may_cause_external_side_effects`): provider calls (cost, data
egress) or tool execution. The domain refuses `start` without the
acknowledgement; the server answers `-32028 replay_not_allowed` first.

### Execution path

```text
replay.start ──▶ ReplayService ── one unit of work ──▶ replay session:
                    execution (kind replay, running, trigger turn)
                    turn (queued) + user input item (original text)
                    execution.created, turn.created, item.created, turn.queued, replay.started
             └─▶ TurnScheduler::enqueue (the supervisor)
supervisor ──▶ worker host ──▶ AdmittingRunner ──▶ ReplayTurnRunner
                 plan_for_execution(execution) ── None ──▶ normal AgentRunner
                                               └─ Some(plan) ──▶ AgentRunner with
                                                    RecordedProvider / live provider
                                                    RecordedToolHost / live tools
                                                    ReplayConversationSource (source prefix + replay session)
                 same fenced gateway, same cancellation token, same finish_turn
reconciler (every 500 ms, and lazily on reads) ──▶ turn terminal?
    compare(source, replay) ──▶ replay.diverged × n, replay.completed (or replay.failed / cancelled)
```

The worker asks the control plane for the plan through the `ReplayRecords` port
(as it asks for its resume context); it never reads repositories itself. If no
replay-capable runner is installed (`ReplayRuntime` reports nothing), executing
modes are refused at `start`, because the normal runner would call live
providers and tools.

### Recorded responses

Responses are rebuilt from the transcript with the comparison's step model (one
response per model turn: its text, its tool calls by the model-facing tool name,
the paired successful provider invocation's finish reason and usage). Reasoning
content and provider metadata are not in the transcript and are not replayed;
the manifest says so in `missing_dependencies`. When the recording runs out the
provider fails non-retryably (`replay: the recording has no further provider
response`): the replay turn fails and the comparison reports it.

### Tool replay policies

`RecordedToolHost` decides per call (`craft_replay::decide`):

| Situation | Result |
|---|---|
| mode is not `tool_reexecution` | recorded result |
| `replay_recorded_result`, `never_reexecute`, `custom`, or a policy invalid for the class | recorded result |
| `reexecute_read_only` on `pure_read_only` / `deterministic` | live execution (normal permission broker) |
| `reexecute_with_approval` on a class that may have external effects without `allow_side_effects` | recorded result |
| `reexecute_with_approval` otherwise | durable approval (normal approval path), the turn parks; approved: live execution; rejected/expired: denied |
| `irreversible` | never re-executed |
| a call with no recorded counterpart | rejected, never executed (`replay.no_recorded_result`) |

Policy precedence: `config.tool_policies[tool]`, then `config.default_tool_policy`,
then the recorded invocation's effective policy (unknown side effects default to
`replay_recorded_result`). Answered calls are recorded as tool invocations of the
replay execution with backend `replay.recorded` or `replay.approval_gate`.

## Divergence

Both executions are reduced to steps (maximal runs of assistant text, reasoning
summaries and tool calls between tool-result / user-input boundaries), paired
with the n-th successful provider invocation. Steps are compared by position on
finish reason, tool names in order, arguments (minus `ignore_fields`), tool
status and assistant text (`exact`, `normalized_whitespace`, a word-overlap
**similarity threshold**, or `ignore`); the whole execution on final status,
final output, error counts, total tokens (optional) and total latency (optional
tolerance). Ids and timestamps are never compared. Each divergence carries both
sides with links to the provider invocation, tool invocation and item; the first
one is the first divergence point. A diverged replay still completes.

## Timelines

`execution.timeline` reads the session's durable events in sequence order (never
by timestamp), joins the provider and tool records they name, and filters by
execution, agent, worker, event-type pattern (`provider.*`), provider, tool,
minimum severity and time range. It scans at most 25 × 200 events per call and
returns a cursor (the last scanned sequence) when more remain, so a sparse filter
yields short pages rather than unbounded work. Summaries carry names, statuses
and error codes only, never content. `replay.timeline` aligns the original and
replayed timelines by (event type, occurrence) and attaches each divergence to
the row of the record it refers to.

## Traces

Spans are recorded by additive decorators, not by the agent loop:

* `SpanRecordingGateway`: the turn span (`agent.turn`, the loop's span id, opened
  by the first traced event, closed by `finish_turn`) and one
  `provider.invocation` child per attempt;
* `SpanRecordingToolHost`: one `tool.execution` child per call and an
  `approval.wait` child while a call waits for a decision.

Record spans use a deterministic id (`span_id_for` of the record id) and the store
merges observations (`SpanRecord::merged_with`), so a span recorded again after a
restart updates the same row. Recording is best-effort and never fails a turn.
`trace.get` returns the critical path (following the child that ends last),
slowest and failed spans; `span.get` navigates to children. OpenTelemetry export is
not implemented.

## Checkpoints on demand

`checkpoint.create` builds a sealed `CheckpointPayload` (kind `explicit`) from the
**durable** state at the session's event head: execution, transcript position,
in-flight tool and provider operations as pending work, workspace reference. It
never captures a runtime's in-memory state; while a runtime is active, its own
checkpoints still go through the fenced gateway. The record is stored, then
announced with `checkpoint.created` (there is no unit-of-work operation for
checkpoints, so a crash in between leaves a valid, unannounced checkpoint).

## Diagnostic export

`diagnostics.export` writes a JSON document or NDJSON records to the artifact
store and returns its metadata. Sections: session, executions, transcript,
events, provider and tool invocations, traces, checkpoints, replays (logs are
skipped with a warning). Capture levels: `minimal` drops content (item payloads,
event payloads, tool input), `standard` keeps sanitized content and normalized
payload references, `diagnostic` + `include_raw` adds raw payload references and
needs the separate `raw_payload.read` grant and a reason. Every value passes the
`PayloadSanitizer` (the daemon's `RedactingSanitizer`: the shared redactor plus
credential-like key names); the number of redacted values is reported. Bounds:
50 000 events, 20 000 items.

## Recovery and failure

| Situation | Behaviour |
|---|---|
| daemon restarts while a replay runs | the replay turn is recovered like any turn; the reconciler finishes the manifest when the turn ends |
| replay execution missing | the manifest fails with `replay.execution_missing` |
| replay turn cancelled (`replay.cancel` or `turn.cancel`) | manifest `Failed` with `replay.cancelled` (wire status `cancelled`) |
| plan lookup fails on the worker | the turn fails retryably (`replay.plan_unavailable`) |
| concurrent reconcile / cancel | compare-and-set on the manifest status; the loser re-reads |

## What cannot be reproduced

Stated per replay in `missing_dependencies`, among others: uncaptured provider
payloads (responses are reconstructed without reasoning or metadata), failed
attempts and retries, redacted items, child-agent work (the recorded result is
used), workspace file contents (not snapshotted), model sampling for
re-execution, a different runtime version, and a missing configuration snapshot.
Arbitrary OS processes and external side effects are never "replayed".
