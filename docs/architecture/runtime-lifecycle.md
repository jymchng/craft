# Runtime lifecycle

> Target design. All components shown are **planned**; none is implemented yet. Normative
> decisions are in ADR 0002 (durable model) and ADR 0004 (supervision). Session status
> transitions are defined in `session-lifecycle.md` (maintained elsewhere); this document covers
> the **runtime** and its interaction with sessions, workers, approvals and recovery.

## 1. Vocabulary

| Term | Meaning |
|---|---|
| Runtime | One execution instance for one session: `runtime_id`, `session_id`, `generation`, `worker_id`, `state`, `lease`, heartbeat data. Replaceable without changing the session |
| Generation | Integer that increases each time a new runtime replaces a failed or retired one for a session |
| Lease | Time-limited right for one worker to execute a runtime. Fields: `session_id`, `runtime_id`, `generation`, `lease_epoch`, `worker_id`, `expires_at` (database time) |
| Lease epoch | Increases on every lease acquisition, including re-acquisition for the same runtime |
| Fencing token | `(generation, lease_epoch)`; compared by the gateway on every worker write |
| Worker | Registered process or embedded component that hosts runtimes |
| Directive | Control-plane instruction to a worker: `cancel`, `steer`, `approval_resolved`, `shutdown`, `release` |

## 2. Runtime state machine

```mermaid
stateDiagram-v2
    [*] --> Created: supervisor inserts runtime and lease
    Created --> Starting: worker accepts assignment
    Created --> Failed: no worker accepts within timeout
    Starting --> Running: context loaded, agent loop entered
    Starting --> Failed: setup error
    Running --> Running: heartbeat renews lease
    Running --> Stalled: heartbeats missed beyond grace
    Stalled --> Running: heartbeat resumes before expiry
    Stalled --> Recovering: lease expired or worker lost
    Running --> Stopping: turn complete, cancel, or shutdown
    Stopping --> Terminated: processes handled, lease released
    Stopping --> Failed: stop deadline exceeded
    Recovering --> Terminated: superseded by new generation
    Recovering --> Failed: recovery impossible
    Terminated --> [*]
    Failed --> [*]
```

Notes:

- **Running** has activity sub-states that are *data*, not separate lifecycle states:
  `model_call`, `tool_execution`, `awaiting_approval`, `idle`. A runtime waiting for an approval
  keeps heartbeating and holding its lease; if the lease holder is lost while waiting, the
  approval stays pending (it is a row) and a new runtime picks up after the decision.
- **Recovering** is a supervisor-side state. The failed worker is *fenced*, not trusted to
  cooperate.
- A terminated runtime's history remains queryable (PRD invariant 7).
- Every transition is a transaction that also appends a `runtime.*` event. `runtime.heartbeat`
  is **not** appended on each beat: heartbeat data updates the runtime row; the event stream
  carries `runtime.stalled`/`runtime.recovering` when thresholds trip (and optionally a low-rate
  sampled heartbeat for observability).

### 2.1 Tentative lease parameters (all configurable)

| Parameter | Default (tentative) | Purpose |
|---|---|---|
| `heartbeat_interval` | 5 s | Worker cadence |
| `stall_after` | 15 s without heartbeat | Mark `Stalled`, emit `runtime.stalled` |
| `lease_ttl` | 30 s from last renewal | Expiry makes the runtime eligible for recovery |
| `assign_timeout` | 10 s | `Created` to `Starting` |
| `stop_grace` | 10 s | Cooperative stop before forced termination |
| `shutdown_deadline` | 30 s | Whole daemon graceful shutdown |

Lease expiry is evaluated with the **database clock**, never the worker's clock. A worker that
cannot renew before `lease_ttl` must assume it has lost the lease and stop (self-fencing), in
addition to being fenced by the gateway on its next write.

## 3. Background execution

Foreground and background are execution policies on the same session (PRD 6.5); neither
changes the code path. The sequence below shows a turn that outlives its client.

```mermaid
sequenceDiagram
    participant C1 as Client A
    participant S as craft-server
    participant A as Application services
    participant DB as Database
    participant SUP as Supervisor
    participant W as Worker host
    participant C2 as Client B

    C1->>S: turn.start (idempotency_key)
    S->>A: start_turn
    A->>DB: tx: insert turn, append turn.queued, bump session version
    A-->>S: turn handle (turn_id, sequence)
    S-->>C1: result (returns on enqueue)
    SUP->>DB: tx: acquire lease, create runtime, append runtime.started
    SUP->>W: assign (runtime_id, generation, lease_epoch)
    W->>A: gateway.append_events (fenced)
    A->>DB: tx: append item and turn events
    A-->>C1: live notification (event wake-up)
    Note over C1: Client A process is terminated
    W->>A: gateway.append_events (continues)
    A->>DB: tx: append events
    C2->>S: session.attach (after_sequence)
    S->>DB: read snapshot and replay events
    S-->>C2: replayed events, then live events
    W->>A: gateway.complete_turn (fenced)
    A->>DB: tx: turn.completed, session idle, runtime released
    A-->>C2: live notification
```

Guarantees demonstrated: the client's death changes nothing in the database except its
attachment row; the worker's writes are accepted because its fencing token is current; the second
client reconstructs state from the log, not from the first client.

Ownership of long-running work: the supervisor owns worker tasks through a task registry
with cancellation tokens; the worker host owns agent loops; the executor's process manager owns
child processes. No `tokio::spawn` is detached without a registry entry (CLAUDE 8.1).

## 4. Approval flow

Approvals are durable rows. The model of Codex (server-initiated request answered by the same
connection, Verified in `docs/research/codex-architecture.md`) is replaced by *event +
client mutation* so that any authorised client, not just the connection that was asked, can
decide, and so that a daemon restart does not lose the question.

```mermaid
sequenceDiagram
    participant T as Tool (worker)
    participant B as Permission broker
    participant P as Policy engine
    participant G as WorkerGateway
    participant DB as Database
    participant CA as Client A (gone)
    participant CB as Client B

    T->>B: request(permission, resource, tool_execution_id)
    B->>P: evaluate(policy, scope, risk)
    P-->>B: Ask
    B->>G: request_approval (fenced)
    G->>DB: tx: insert approval pending, append permission.requested, session WaitingForApproval, tool_execution awaiting
    G-->>CA: notification (dropped, client gone)
    G-->>CB: notification permission.requested
    Note over T,B: Worker waits on directive channel, still heartbeating
    CB->>G: permission.approve (idempotency_key, approval_id)
    G->>DB: tx: compare-and-set pending to approved, insert decision, append permission.approved, session Running
    G-->>B: directive approval_resolved
    B-->>T: Allow (optional remember scope)
    T->>T: execute tool
```

Rules:

1. The decision is a single compare-and-set on `approvals.status = pending`. A second
   decision (conflicting or duplicate) returns `approval_already_resolved` with the winning
   decision; a replay with the same idempotency key returns the original result.
2. Expiry is performed by the supervisor with the database clock, transitions `pending` to
   `expired`, emits `permission.expired`, and the broker returns **Deny**. Expiry never
   becomes approval (PRD 16.7).
3. Multi-approver rules (`any`, `owner_only`, `designated`, `n_of_m`) are evaluated inside the
   same transaction as the decision; partial approvals are recorded and the approval stays
   pending until the rule is met (PRD 16.6).
4. After restart the approval is still `pending`; the new runtime re-registers its wait. If the
   decision arrived while no runtime existed, the next runtime reads the resolved state when it
   resumes the tool execution.
5. "Remember" decisions (allow for session, project, workspace, specific command, time-limited)
   write a policy row in the same transaction; saved approvals never override an explicit deny
   (adopted from the OpenCode V2 model, Verified).
6. No tool may bypass the broker (PRD 34.5); the broker is invoked by the tool context, not
   by tool code.

## 5. Crash recovery

Recovery distinguishes the failed party and then applies a per-operation rule (ADR 0004
section 4.3). Startup recovery runs before the daemon accepts client traffic for affected
sessions; sessions with no active work are served immediately.

```mermaid
flowchart TD
    START["Daemon starts"] --> LOCK["Acquire daemon lock and validate socket ownership"]
    LOCK --> MIG["Open database, apply migrations"]
    MIG --> SCAN["Scan runtimes in non-terminal states"]
    SCAN --> Q1{"Worker re-registers within grace and presents valid fencing token?"}
    Q1 -->|yes| ADOPT["Re-adopt runtime, renew lease epoch"]
    Q1 -->|no| FENCE["Expire lease, bump generation, fence old worker"]
    FENCE --> TURN["Inspect last turn and tool executions"]
    TURN --> Q2{"Operation state"}
    Q2 -->|"model call in flight"| RETRY["Re-issue model request under retry policy"]
    Q2 -->|"tool requested or approved, not started"| RERUN["Run tool after policy re-check"]
    Q2 -->|"tool running, idempotent"| REDO["Re-execute tool"]
    Q2 -->|"tool running, side effects possible"| INTERV["Mark needs_intervention, emit event, wait for human"]
    Q2 -->|"tool completed, result unconsumed"| FEED["Reuse stored result in next model request"]
    Q2 -->|"approval pending"| KEEP["Keep pending, check expiry"]
    RETRY --> NEWRT["Create runtime with new generation and lease"]
    RERUN --> NEWRT
    REDO --> NEWRT
    FEED --> NEWRT
    KEEP --> NEWRT
    INTERV --> PARK["Session waits for input, no automatic re-run"]
    ADOPT --> SERVE["Open listeners, accept clients"]
    NEWRT --> SERVE
    PARK --> SERVE
```

Failure classes (PRD 7.4) mapped to behaviour:

| Failure | Who detects | Result |
|---|---|---|
| Server (daemon) crash | Startup scan | Embedded workers died with the daemon; runtimes marked failed; recovery per table above; pending approvals intact |
| Worker crash | Missed heartbeats, lease expiry | New generation; old worker fenced |
| Provider failure | Agent loop | Bounded retry with backoff; then typed turn failure |
| Network interruption (client) | Server connection manager | Attachment ends; no execution effect |
| Tool failure | Tool execution state | Item `failed`; model sees the error; turn continues or fails per policy |
| OS process termination | Process manager | `process.exited` or `process.failed`; if backend cannot re-adopt after restart, mark `lost` |
| Database interruption | Storage layer | Fail closed; supervisor stops granting leases; retry with backoff; readiness reports unhealthy |
| Host restart | Startup scan | OS processes are gone; recovery is re-planning, not resurrection |

Checkpoints (PRD 7.5) are written at: before executing a turn, after a model response, before a
tool, after a tool, after permission resolution, after turn completion. A checkpoint records
enough to resume the loop (pending tool calls, partial streaming markers, context
reference); it does not replace events (AGENTS 7.2).

## 6. Graceful shutdown

```mermaid
flowchart LR
    SIG["SIGTERM or system.shutdown"] --> STOP1["Stop accepting new connections and turn.start"]
    STOP1 --> STOP2["Scheduler stops assigning"]
    STOP2 --> CANCEL["Cancel token to supervisor, workers, subscriptions"]
    CANCEL --> PERSIST["Workers flush events and checkpoints through gateway"]
    PERSIST --> WAIT{"Within shutdown_deadline?"}
    WAIT -->|yes| POL["Apply process policy: terminate or detach"]
    WAIT -->|no| FORCE["Force terminate remaining tasks and mark runtimes for recovery"]
    POL --> FLUSH["Flush telemetry and logs"]
    FORCE --> FLUSH
    FLUSH --> CLOSE["Checkpoint WAL and close database"]
```

During shutdown new work is rejected with the documented `shutting_down` error so clients can
distinguish it from other failures (the same idea as Codex's `serverShuttingDown`, Verified).
A restart must never convert an active session into a completed one: runtimes interrupted by
shutdown are recorded as `Stopping` or `Failed` with reason, and sessions remain resumable.

## 7. Cancellation propagation

Client request -> server -> session service -> supervisor directive -> worker -> agent loop ->
provider stream, tool execution or process. Each hop is cooperative with a bounded wait,
followed by forced termination: provider streams are dropped, tool futures aborted, process
trees signalled (`SIGTERM`, then `SIGKILL` after `stop_grace`, or the platform equivalent).
`turn.interrupt` and `turn.cancel` are idempotent.

## 8. Test obligations (acceptance mapping)

| Behaviour | Test type | Acceptance criterion |
|---|---|---|
| Turn continues after client process is killed (real process kill) | End-to-end | AC-002, AC-006 |
| Stale worker write rejected after lease takeover | Fault injection | AC-007, AC-019 |
| Recovery rules per operation state | Table-driven integration | AC-007, AC-008 |
| Pending approval survives restart and is resolved by another client | Integration | AC-009, AC-010 |
| Shutdown deadline respected | Lifecycle test | AC-008 |
| No tool executes twice after crash unless idempotent | Property/fault injection | AC-007 |
