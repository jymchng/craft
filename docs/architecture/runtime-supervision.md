# Runtime supervision

> Implemented in `crates/craft-runtime` (`supervisor/` and `worker/`). Normative decisions:
> ADR 0002 (durable session model), ADR 0004 (execution supervision, leases, recovery).
> The lifecycle vocabulary is in `runtime-lifecycle.md`; this document describes what the code
> does today, including where it differs from the target design.

## 1. Components

| Component | Plane | Responsibility | Code |
|---|---|---|---|
| `RuntimeSupervisor` | control | Scheduling, runtime and lease records, monitoring, recovery, shutdown. Implements `TurnScheduler` and `RuntimeControl`. Owns **no** durable state | `supervisor/` |
| `StoreGateway` | control (called by workers) | The production `WorkerGateway`: fences every worker write against the durable lease and runtime | `worker/gateway.rs` |
| `WorkerHost` | execution | In-process worker: registers, heartbeats, runs one supervised task per turn, maps `TurnEnd` to durable transitions **through the gateway only** | `worker/host.rs` |
| `WorkerEndpoint`, `HostEvent` | boundary | The transport-agnostic interface between supervisor and worker. Implemented by `WorkerHost` (in-process) and `RemoteWorkerEndpoint` (a `craft-worker` process, section 15) | `worker/endpoint.rs` |
| Worker channel | boundary | Internal, versioned protocol between the daemon and `craft-worker` processes: framing, handshake, `RemoteGateway` and the other remote ports, the control-side server, `RemoteWorkerEndpoint` (ADR 0018) | `worker/remote/` |
| `WorkerDirectory` | boundary | Worker registration and idle liveness (a worker has a life outside any turn) | `worker/directory.rs` |
| `TurnRunner` | execution | The agent loop (another workstream). The supervisor drives *any* runner; tests use scripted fakes | `seam.rs` |

The runtime never depends on a client. A turn is started by `TurnService::start`, which persists
the turn and calls `TurnScheduler::enqueue`; from there nothing in the path knows whether a client
is attached (AC-002, AC-006).

### Why a detached service context

`TurnService::begin_execution` and `RecoveryService::recover` need a `ServiceContext`, whose
collaborators include the supervisor itself. The supervisor therefore builds a *detached* context
over the same ports whose out-calls are inert (`supervisor/detached.rs`). None of the services it
uses call those out-calls.

## 2. Task ownership

| Task | Owner | Stops on |
|---|---|---|
| host-event consumer | `RuntimeSupervisor` | `shutdown` (root token) |
| monitoring loop (optional) | `RuntimeSupervisor` | `shutdown` |
| delayed retries | supervisor-owned `JoinSet` | `shutdown` (aborted) |
| host actor (intake + turn `JoinSet`) | `WorkerHost` | host `shutdown` |
| host heartbeat loop (optional) | `WorkerHost` | host `shutdown` |
| one task per running turn | host actor's `JoinSet` | turn end, forced drop, `abort_all` at the deadline |

Every channel is bounded: host intake (`intake_capacity`), steer inbox per turn
(`steer_capacity`), host events to the supervisor (`host_event_capacity`), the scheduler queue
(`max_queued`). Full means *push back*, never *grow*. Both shutdown reports carry `leaked_tasks`
and the tests assert it is `0`.

## 3. One runtime per turn execution

A runtime is created when a turn is handed to a worker and finalized when the turn settles
(`Terminated`, or `Failed` for a panic or a needs-intervention end). The next turn of the session
gets a **new** runtime (generation 1). Within one execution the runtime id stays stable across
recoveries and only the **generation** grows. A runtime that waits on an approval is released
(`Terminated`) while the approval stays pending; the approval resolution creates a fresh runtime
that resumes the turn.

## 4. Turn assignment

```mermaid
sequenceDiagram
    participant T as TurnService
    participant S as RuntimeSupervisor
    participant DB as Ports (store, UnitOfWork)
    participant W as WorkerHost
    participant R as TurnRunner
    participant G as StoreGateway

    T->>S: enqueue(session, turn)
    S->>S: bounded queue, FIFO, lowest ordinal per session
    S->>DB: WorkerRepo.reserve_slot (least loaded, deterministic tie-break)
    S->>DB: RuntimeRepo.create (Starting, generation 1)
    S->>DB: LeaseRepo.issue (fencing token)
    S->>DB: commit: runtime Running + runtime.created, worker.assigned, worker.lease.acquired, runtime.started, execution.created/started
    S->>DB: TurnService.begin_execution = acquire_turn_lease + turn.started + session Running
    S->>W: assign(TurnAssignment{token, resume=false})
    W->>R: run_with_inbox(assignment, gateway, cancel, inbox)
    loop every heartbeat_interval
        W->>G: heartbeat(token)
        G->>DB: validate fence, renew lease, update runtime and worker rows (no event)
    end
    R->>G: publish_events / put_* / request_approval (fenced)
    R-->>W: TurnEnd
    W->>G: finish_turn(token, outcome) + release(token)
    W-->>S: HostEvent::TurnEnded(Settlement)
    S->>DB: finalize runtime (runtime.terminated), release slot
    S->>S: dispatch next queued work
```

Failure handling during assignment: anything before `begin_execution` is rolled back (runtime
finalized, lease released, slot returned). After the turn is taken, a rejected assignment is
treated as a lost worker and recovered (a turn cannot go back from `Running` to `Queued`).

One active turn per session is enforced twice: in memory (one `active` entry per session) and
durably (`RuntimeRepo.create` allows one non-terminal runtime per session;
`TurnRepo.acquire_turn_lease` allows one executing turn). The second supervisor on the same
store is kept out by the durable gates (tested).

## 5. The fencing gateway

`StoreGateway` validates the token **before** every write:

1. the session's lease validates (session, runtime, generation, worker, `now < expires_at`; expiry
   is exclusive);
2. the runtime record agrees (same session, same generation, same worker, status accepts worker
   writes: `Starting`, `Running`, `Stalled`, `Terminating`);
3. the record or event being written names the token's session (a token authorizes exactly one
   session).

**Error contract with the agent loop.** `PortError::Conflict` from *any* gateway method means
fenced and nothing else: the runner stops and goes quiet. Ordinary races (stale status or
revision, a refused state transition, a head mismatch) are returned as `Constraint` (re-read and
decide again); a `put_item` ordinal collision is `AlreadyExists`; transient failures are
`Unavailable`. `StoreGateway` enforces this at its boundary (`demote`). Also guaranteed:
`put_provider_invocation(None)` accepts a record already in `Sent` (a redelivered create is a
no-op), and `publish_events` accepts unknown event types (e.g. `context.compacted`, persisted
unchanged) and ephemeral stream types (`item.delta`, `tool.execution.output`, `process.output`,
`agent.progress`); only telemetry-only types are refused (as `Constraint`).

**Ephemeral stream events are never appended** (ADR 0015). `publish_events` splits a batch: durable
events go to the event store as before and are the only ones returned; ephemeral ones are offered,
in order, to the `EphemeralSink` wired with `StoreGateway::with_ephemeral_sink` (the subscription hub
in a daemon). Without a sink they are counted (`StoreGateway::ephemeral_stats().no_sink`, telemetry
counter `worker_gateway.ephemeral_dropped{reason}`) and dropped. The gateway adds what the domain
payloads lack: the per-entity `stream_seq` (the producer's `delta_index` / `chunk_index`; a counter
for `agent.progress`), the **byte offset** of the fragment (a running length per entity, seeded and
resynchronised by every `put_item` of an in-progress item) and the highest durable sequence it has
seen for the session as the ordering hint. An item delta whose offset cannot be established (a
delta lost before it, state evicted) is not delivered until the next snapshot resynchronises the
stream; the first delta after that carries `gap`.

*Fencing of the ephemeral path.* The full fence check costs two store reads; doing it per token
batch would put the store back on the streaming hot path. The gateway therefore caches, per
session, the last token that passed the full check and when. An ephemeral-only batch is accepted
on the cached verdict when it is for the **same token**, younger than
`EphemeralRouting::fence_ttl` (default 1 s on the injected clock) and every entity in it is
already known; otherwise (first update of an entity, another token, expired verdict) the full
check runs. Every durable gateway call (each `put_item` snapshot, every durable event) refreshes
the verdict, and a fenced answer to any call invalidates it at once. Trade-off, stated plainly: a
superseded worker can deliver ephemeral updates for at most `fence_ttl` after it lost its lease,
and never a durable write. Those updates are harmless to state (clients rebuild from durable
snapshots) and the stale worker's next durable call stops it. `fence_ttl = 0` checks every batch.

A refusal is the typed fenced error (`PortError::Conflict` with entity `fencing_token`;
`worker::is_fenced`). Transient store failures are **not** fenced errors, so a worker never
abandons a turn because the database hiccuped.

| Method | Atomicity |
|---|---|
| `publish_events` | `EventStore.append` with `AppendOptions.fencing`: the store re-validates inside the append |
| `finish_turn` | one `UnitOfWork` batch: turn, session, executions, events, with `fencing` on the event append. Idempotent: an ended turn is a no-op |
| `request_approval` | one batch: approval, turn `WaitingForApproval`, session `WaitingForApproval`, `permission.requested` |
| `heartbeat` | validate, `LeaseRepo.renew`, `RuntimeRepo.record_heartbeat`, `WorkerRepo.heartbeat`, a telemetry record; **no durable event** (`runtime.heartbeat` is telemetry-only) |
| `put_item`, `put_provider_invocation`, `put_tool_execution`, `put_process`, `save_checkpoint` | validate-then-write (see section 12). Monotonic: a settled item, terminal tool execution or terminal invocation is never replaced |
| `load_resume_context`, `get_approval` | validate, then read |
| `release` | `LeaseRepo.release` (validates the token itself) |

## 6. State machines as implemented

### Runtime

```mermaid
stateDiagram-v2
    [*] --> Starting: supervisor creates the runtime (worker assigned)
    Starting --> Running: launch committed (lease issued)
    Starting --> Failed: launch aborted
    Running --> Stalled: no heartbeat for more than interval x threshold
    Stalled --> Running: heartbeat resumes
    Running --> Recovering: lease expired / worker lost / shutdown / retry
    Stalled --> Recovering: lease expired / worker lost
    Recovering --> Starting: bump_generation (CAS) on a replacement worker
    Recovering --> Terminated: session parked on an approval, or no longer active
    Recovering --> Failed: needs intervention (unrecoverable)
    Running --> Terminated: turn ended, or parked on an approval
    Running --> Failed: runner panic, needs intervention, retries exhausted
    Terminated --> [*]
    Failed --> [*]
```

`Created` and `Terminating` exist in the domain but the supervisor goes `Created -> Starting`
in memory before the first write, and terminates in one step.

### Worker

```mermaid
stateDiagram-v2
    [*] --> Registering: WorkerDirectory.register
    Registering --> Ready: mark_ready
    Ready --> Unhealthy: missed heartbeats >= threshold
    Unhealthy --> Ready: heartbeat
    Unhealthy --> Offline: missed heartbeats >= 2 x threshold
    Ready --> Offline: lease lost on a runtime of this worker / shutdown / startup fence
    Ready --> Draining: drain
    Draining --> Offline
    Offline --> Registering: re-register (the host does this when its heartbeat conflicts)
```

Only `Ready` workers with a free slot receive assignments. Slots are reserved atomically
(`WorkerRepo.reserve_slot`), so N concurrent reservations on a worker with `k` free slots succeed
exactly `k` times.

## 7. Monitoring (PRD 7.3)

All comparisons use the injected domain `Clock`; the thresholds come from `[server.background]`
(`SupervisorConfig::from_config`).

| Signal | Condition | Boundary | Action |
|---|---|---|---|
| Worker silent | `floor(elapsed / interval) - 1 >= missed_heartbeat_threshold` | `Worker::evaluate_health` | `Unhealthy`; at twice the threshold `Offline` |
| Runtime silent | `Running` and `now - heartbeat_at > interval x threshold` | strictly greater | `Stalled`, `runtime.stalled` (once); a heartbeat returns it to `Running` |
| Lease expired | `now >= expires_at` | exclusive | fence and recover; the worker is marked `Offline` |
| Lease replaced or missing | token differs, or no lease while the turn still executes | | fence and recover |
| Worker offline | store row `Offline` | | fence and recover |

A missing lease on a turn that already ended or parked is *not* a failure: the worker hands the
lease back right before it reports.

## 8. Crash recovery (PRD 7.4)

```mermaid
flowchart TD
    A["Trigger: lease expired, worker offline, lease lost, persist failure, startup"] --> B["Abandon the local run (in-process worker): no writes"]
    B --> C["Append worker.lost (+ worker.lease.expired)"]
    C --> D["Release a still-live lease: old token no longer validates"]
    D --> E["RecoveryService.recover: classify_incomplete over in-flight tools, processes, provider calls"]
    E --> F{"Any operation with unknown side effects and no recorded outcome?"}
    F -->|yes| G["Turn, execution, session Interrupted (needs intervention); tool Failed recovery.requires_intervention; process Lost"]
    G --> H["Runtime Failed (unrecoverable). Nothing is re-run"]
    F -->|no| I{"Session waiting for an approval?"}
    I -->|yes| J["Runtime Terminated; approval stays pending; resumes when decided"]
    I -->|no| K["Session Recovering; runtime Recovering"]
    K --> L["Dispatch: reserve a worker with capacity"]
    L --> M["RuntimeRepo.bump_generation (CAS, exactly one winner): generation + 1, new worker"]
    M --> N["New lease; commit runtime.restarted, worker.assigned, worker.lease.acquired, runtime.started, worker.recovered; session Running"]
    N --> O["assign(TurnAssignment{resume = true}); the runner loads checkpoint + events and never re-executes started side effects"]
```

* **Fencing is two-fold.** The old token stops validating the moment the lease is released or
  expired, and again, permanently, when the generation is bumped; a worker that wakes up later is
  rejected by the generation even though its token once matched.
* **Classification** is `craft_domain::classify_incomplete`, applied by `RecoveryService`; the
  supervisor adds the same check before rescheduling a *retryable* turn failure
  (`has_unresolved_side_effects`). A side-effecting operation with no recorded outcome is never
  `SafelyRetryable`.
* **No capacity** leaves the session in `Recovering`; the next dispatch (a turn ends, a worker
  registers, the monitor ticks) retries.

### Startup pass (`recover_on_startup`, AC-008)

1. Survey sessions that may own execution state.
2. Runtimes of workers that did not register with **this** incarnation are fenced when
   `assume_foreign_workers_dead` (true for in-process workers): `worker.lost`, lease released,
   worker row `Offline`. Out-of-process workers set it to `false` and are fenced by lease expiry.
3. `RecoveryService::recover` classifies and marks. A live process of an active session is
   `cannot resume`, which makes the session `interrupted` and the process `lost`.
4. `ProcessManager::reconcile` handles what is still live afterwards (records of settled
   sessions): marked `lost`, the OS is consulted only to report possible orphans, nothing is
   killed. It runs *after* step 3 on purpose; reconciling first would erase the signal that
   makes recovery stop for a human.
5. Settle `Recovering` runtimes (intervention: failed; pending approval: terminated; resumable:
   queued for resumption); close runtimes of settled sessions.
6. Re-offer `Queued` turns; schedule `Recovering` sessions; dispatch.

The pass is idempotent: a second run finds nothing to change and starts nothing.

## 9. Approvals

`StoreGateway.request_approval` writes the pending approval, parks the turn and session in
`WaitingForApproval` and emits `permission.requested` in one batch. A runner may wait inline
(polling `get_approval`, woken by `SteerMessage::ApprovalResolved`) or return
`TurnEnd::AwaitingApproval`: the host releases the lease and the supervisor ends the runtime. The
approval is a plain durable row, so it survives restarts and any authorised client can decide it.
`ApprovalService` moves the session/turn back to `Running` and calls
`RuntimeControl::notify_approval_resolved`; the supervisor creates a new runtime and resumes the
turn with `resume = true` (also if the decision was made before the startup pass). An approval
that is decided while the worker is still winding down is caught when the report arrives.

## 10. Retries

`TurnEnd::Failed { retryable: true }` is *not* finalized by the worker. The supervisor counts
attempts in the runtime metadata (`craft.turn_attempts`, durable across generations) and, below
`max_turn_attempts`, recovers the runtime (generation + 1, `resume = true`, optional
`retry_delay`). When the budget is exhausted the supervisor itself finishes the turn as failed
under the token it issued. A retry is refused (the normal recovery path takes over) if an
operation with unresolved side effects exists.

## 11. Graceful shutdown (CLAUDE.md 8.2)

```mermaid
flowchart LR
    S1["Stop accepting: enqueue answers Unavailable"] --> S2["Stop assigning"]
    S2 --> S3["Signal workers: each cancels its turns"]
    S3 --> S4["Workers wait, then drop runners that ignore cancel"]
    S4 --> S5["Flush: apply every worker report"]
    S5 --> S6["Mark still-tracked runtimes Recovering; sessions Recovering; leases released"]
    S6 --> S7["Process policy: ProcessManager.shutdown(remaining)"]
    S7 --> S8["Cancel and join owned tasks; assert none leaked"]
```

The whole sequence is bounded by one deadline. A turn interrupted by shutdown is **not**
finalized: it stays `Running` and its session `Recovering`, so the next daemon resumes it. Runners
that ignore cancellation are dropped after `cancel_grace`, or at the deadline at the latest. A
runner stuck in a synchronous loop that never yields cannot be dropped by any Tokio mechanism;
that is a property of cooperative scheduling, not of this design.

## 12. Known port gaps

Found while building the supervisor against the application ports (not changed here):

1. **No fenced write operation for records.** `WriteBatch` has no "fence" precondition, and
   `AppendEvents` with an empty event list does not validate the token. `put_*` and
   `save_checkpoint` are validate-then-write, with a small window in which a lease can be lost
   between the check and the write. Proposal: `WriteOp::Fence(FencingToken)`.
2. **Whole-record `RuntimeRepo.update` / `WorkerRepo.update`.** Both replace the row, so a
   concurrent heartbeat can be overwritten by a stall mark (self-healing on the next beat), and a
   health update can overwrite slot counters. Proposal: revision-guarded updates or targeted
   methods (`mark_stalled`, `set_status`).
3. **No way to list non-terminal runtimes.** The startup pass walks sessions and calls
   `current_for_session`. Proposal: `RuntimeRepo.list_non_terminal`.
4. **`TurnOutcome` carries no reason.** `Interrupted` and `Cancelled` cannot say why, and there
   is no needs-intervention outcome; the worker publishes `runtime.failed` with
   `recovery.requires_intervention` before finishing the turn as interrupted.
5. **`TurnEnd::Completed` carries no usage.** The worker host finishes the turn with zero usage.
   The daemon closes the gap outside this crate: `craft_daemon::adapters::UsageAccountingGateway`
   wraps the gateway and substitutes the turn's recorded usage totals in `finish_turn`.
6. **`RecoveryService::recover` is global.** It scans every active session; the supervisor calls
   it per lost runtime. Proposal: `recover_session`.

## 13. Test map

| Behaviour | Test |
|---|---|
| Worker channel: auth, identity binding, fencing across the wire, read scope, worker loss and zombie fencing, hostile bytes (proptest) | `tests/worker_remote.rs`, `worker::remote` unit tests |
| The gateway contract and fencing suites against the remote gateway | `CRAFT_TEST_REMOTE_WORKERS=1 cargo test -p craft-runtime --test worker_gateway --test worker_contract` |
| Real `craft-worker` processes: turn end to end, `kill -9` during a side-effecting tool (AC-007), during a provider call, stopped zombie, shutdown deadline, default in-process | `crates/craft-worker/tests/e2e_worker_process.rs` |
| Turn runs with no client (AC-002/006), event set, gapless sequences | `tests/supervisor_basic.rs` |
| Gateway fencing, boundaries, cross-session, monotonic records, outage is not fenced | `tests/worker_gateway.rs` |
| Error and acceptance contract with the agent loop (Conflict = fenced, AlreadyExists, Sent create, unknown/ephemeral events) | `tests/worker_contract.rs` |
| Ephemeral routing: sink vs store, offsets across snapshots, stale token, cached fence and its bounds, no sink, session isolation | `tests/worker_gateway_stream.rs`, `worker::ephemeral` unit tests |
| One active turn under 32 concurrent enqueues, two supervisors, backpressure, interrupt/cancel, forced termination, panic isolation, lease lost, steering, 100 sessions over 4 workers | `tests/supervisor_control.rs` |
| Worker death, fencing, resume, side-effect safety, retries, intervention (AC-007, AC-013) | `tests/supervisor_recovery.rs` |
| Daemon crash and restart, durable approvals (AC-008, AC-009, AC-010) | `tests/supervisor_restart.rs` |
| Heartbeat, stall, lease and worker-health thresholds | `tests/supervisor_monitor.rs` |
| Shutdown order, deadline, leaks, resumability | `tests/supervisor_shutdown.rs` |
| Classification and fencing properties | `tests/supervisor_props.rs` |
| Fault injection: lost replies, failing store, flaky heartbeats, in-flight checkpoint | `tests/supervisor_faults.rs` |
| Worker host intake, idempotent stop, bounded inbox | `tests/worker_host.rs` |
| Dependency direction, metrics, managed processes | `tests/supervisor_infra.rs` |
| Fakes and fault injection | `tests/support_supervisor/` |

## 14. Security notes

* **Workers have no authority beyond the gateway.** The host holds only a `WorkerGateway`, a
  `WorkerDirectory` and an event sender; it cannot reach repositories, other sessions or the
  supervisor's state. A token authorizes exactly one session, one runtime generation and one
  worker; every method checks all four and the lease.
* **Stale and impersonating writers** are rejected by generation and worker identity. The
  in-process transport trusts whoever holds the token; the out-of-process transport
  authenticates the worker connection (peer uid and a per-spawn secret) and binds it to its
  `worker_id`: a token, heartbeat or report naming another worker is refused as fenced, on top
  of the gateway's own check that the token's worker is the runtime's worker (section 15).
* **Model and tool output is untrusted.** The supervisor never interprets it. A panic message is
  logged (bounded to 200 characters) but never persisted; the durable error is the fixed
  `runtime.panic` code.
* **No secrets in logs or events.** Spans and logs carry identifiers and state names only.
* **Resource exhaustion.** Queue, capacity, intake, inbox and event channels are bounded and push
  back. `load_resume_context` returns all events after the latest checkpoint; checkpoints keep
  that bounded in practice (see the checkpoint cadence of PRD 7.5).
* **Replay.** A lease token cannot be replayed after release or expiry; events are de-duplicated
  by event id, so a retried publish after a lost reply never duplicates history.

## 15. Worker processes (ADR 0018)

With `[execution.workers] mode = "process"` the daemon starts `count` `craft-worker` processes
instead of the in-process host. Nothing in the supervisor changes: each process is one
`RemoteWorkerEndpoint` registered like any worker.

```mermaid
sequenceDiagram
    participant P as WorkerPool (daemon)
    participant W as craft-worker
    participant B as WorkerBinding (daemon)
    participant S as RuntimeSupervisor
    participant G as StoreGateway

    P->>W: spawn argv-only, secret on stdin
    W->>B: Hello{slot, secret, versions}
    B-->>W: Welcome{config, executor id, heartbeat, lease}
    W->>B: register (WorkerHost::start via RemoteDirectory)
    B->>S: register_worker(RemoteWorkerEndpoint)
    S->>W: assign(TurnAssignment) over the channel
    loop the turn
        W->>B: gateway calls (token) / tool commits / reads
        B->>G: fenced write (token worker == bound worker)
    end
    W->>B: turn_ended(report)
    B->>S: HostEvent::TurnEnded
```

| Piece | Side | Code |
|---|---|---|
| frames, messages, versions, typed errors | both | `worker/remote/{frame,wire,error}.rs` |
| `RpcPeer` (bounded, concurrent requests both ways) | both | `worker/remote/peer.rs` |
| handshake, `WorkerBinding`, call authorization, `accept` | control | `worker/remote/{handshake,server}.rs` |
| `RemoteWorkerEndpoint` | control | `worker/remote/endpoint.rs` |
| `RemoteGateway` and the other remote ports, `SwitchableLink` | worker | `worker/remote/{client,link}.rs` |
| `WorkerAgent` (commands), `ReportForwarder` (reports) | worker | `worker/remote/agent.rs` |
| process supervisor, socket, spawn | daemon | `craft-daemon/src/workers/` |
| worker process main | worker | `craft-daemon/src/worker_process.rs`, `crates/craft-worker` |

**Losing a worker.** The endpoint tracks the turns it handed out. When the pool sees the process
exit it revokes the slot: the endpoint reports every tracked turn as `PersistFailed`, which the
supervisor handles like any lost runtime (fence, classify, resume or require intervention). A
worker that is alive but silent is caught by lease expiry (section 7). A stopped worker that
wakes up is fenced by the replaced lease and the bumped generation; its next heartbeat sees the
fenced answer and it goes quiet.

**Reads are scoped to assigned turns.** Conversation reads, tool record reads, approvals, usage
and workspace lookups are allowed only for sessions the endpoint currently tracks. When the
supervisor abandons a turn (`CancelMode::Abandon`) the session leaves that set before the stop
request is even sent.

**Shutdown.** `RuntimeSupervisor::shutdown` asks each endpoint to shut down; the worker stops its
host (turns settle `ShutdownInterrupted`), delivers its reports, answers, and exits when the
daemon closes the channel. The daemon's shutdown then waits for the processes
(`WorkerPool::shutdown`) and kills what is left at the deadline.
