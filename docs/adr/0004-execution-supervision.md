# ADR 0004: Execution supervision, leases and recovery

- Status: Proposed
- Date: 2026-12-01
- Related: ADR 0001, 0002, 0003; PRD 6.6, 7, 15; AGENTS 2.5, 6.2, 10; CLAUDE 6, 8;
  `docs/architecture/runtime-lifecycle.md`, `execution-architecture.md`

## Context

Background execution must outlive clients and must survive daemon and worker failures where
technically possible, without lying about what survives. OpenCode ties interrupts to the server
process; Codex's exec-server shows a separate JSON-RPC process for subprocess control (Verified,
S6) and OpenCode's `process-daemon` shows a single-owner PTY service whose terminals die with
the owner connection (Verified). Neither documents lease/fencing semantics (not found).

## Decision

### 4.1 Roles

| Role | Plane | Responsibility |
|---|---|---|
| Supervisor | control | Creates runtimes, assigns work to workers, issues leases, tracks heartbeats, detects failure, triggers recovery, enforces limits, drives graceful shutdown |
| Scheduler | control | Chooses which queued turn runs next, worker capacity, concurrency policy |
| Worker | execution | Registers, hosts agent loops and tool execution for assigned runtimes, heartbeats, reports through the fenced gateway |
| Executor | execution | Backend (local, container, ssh) that runs commands, processes, file operations |

A worker is not an agent; a runtime is not a task; a tool call is not necessarily a process
(AGENTS 5).

### 4.2 Leases and fencing

- Registration: a worker presents credentials, receives a `worker_id` and capacity.
- Assignment: the supervisor writes a lease `(session_id, runtime_id, generation, lease_epoch,
  worker_id, expires_at)` in one transaction with the `runtime.started` event.
- Every worker call into the control plane (`append_events`, `update_tool_execution`,
  `request_approval`, `complete_turn`, `heartbeat`) carries `(runtime_id, generation,
  lease_epoch)`. The gateway rejects stale tokens with `lease_lost`. A worker that gets
  `lease_lost` must stop and kill its local processes for that runtime.
- Heartbeats renew the lease. Thresholds (interval, grace, hard timeout) are configurable.
  Heartbeats update the runtime row; they are not appended to the event log each time.
- The embedded (in-daemon) worker uses the same gateway trait with an in-process
  implementation. Behaviour must be identical to the remote worker (tested with the same
  contract suite).

### 4.3 Recovery by failure class

| Failure | Detection | Action |
|---|---|---|
| Provider request fails or times out | provider error | Bounded retry with backoff; then fail the turn with a typed error |
| Tool not started | state `requested` or `approved` | Re-evaluate and run after recovery |
| Tool `running` with idempotent declaration | state + tool metadata | Re-execute |
| Tool `running`, side effects possible | state | Mark `needs_intervention`; never re-run silently |
| Tool `completed` but result not delivered to the model | state | Do not re-run; feed the stored result to the next model request |
| Worker crash or lease expiry | missed heartbeats | Bump `generation`, create new runtime, reassign; previous worker is fenced |
| Daemon crash or restart | startup scan | Rebuild from database: expire stale leases, mark orphaned runtimes, resume eligible turns, keep pending approvals pending |
| Host restart | same as daemon | OS processes are gone; recovery is re-planning from durable state, not process resurrection |
| Database interruption | storage errors | Fail closed: stop issuing work; supervisor retries with backoff and reports `unhealthy` |

### 4.4 Processes

Long-running processes (dev servers, watchers) are tracked rows with executor id, pid and
status. A disconnecting client never kills them. Backends report whether they support
re-adoption after daemon restart (capability flag); if not, the process is marked `lost` on
recovery and an event states so.

### 4.5 Ownership and shutdown

Every long-running task is owned by a supervisor or registry with a `CancellationToken`.
Shutdown order (CLAUDE 8.2): stop accepting work, stop assigning, signal cancellation,
persist state, wait for a bounded grace period, terminate or detach processes by policy, flush
telemetry, close storage. Shutdown has a deadline.

## Consequences

- Positive: stale workers cannot corrupt state; recovery logic is centralised and testable.
- Positive: remote and embedded workers share one contract, so remote execution is not a
  rewrite.
- Negative: the supervisor and gateway are significant surface area, with clock-skew and
  timing hazards (lease expiry uses database time, not worker time).
- Negative: `needs_intervention` requires UI and protocol support for human resolution.
- Limit: no promise that arbitrary child processes survive daemon death; only backends that
  declare re-adoption are treated as surviving.

## Alternatives considered

| Alternative | Why rejected |
|---|---|
| Rely on Tokio task handles in the daemon as the only runtime | Not durable; AGENTS 2.3 |
| Always run workers out of process from day one | Slower local start; embedded worker plus identical contract is simpler first step |
| Exactly-once tool execution via two-phase commit with tools | Tools are arbitrary side effects; impossible in general. Use per-tool idempotency declarations and intervention |
| Time-based locks without fencing tokens | A paused worker can resume and write after losing its lease; fencing required (AGENTS 10.2) |
| Delegate supervision to systemd or an orchestrator | Not portable (macOS, Windows), no domain knowledge of turns |
