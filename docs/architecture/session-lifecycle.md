# Session lifecycle and state machines

This document describes every lifecycle state machine in `craft-domain`. All
Mermaid diagrams below are **generated from the transition tables in code**
(`craft_domain::state::StateMachine::mermaid`) and verified by the
`docs_in_sync` integration test: if a table changes and this file does not, the
test fails. Do not edit the diagrams by hand; run

```bash
cargo test -p craft-domain --test docs_in_sync -- --ignored --nocapture print_mermaid
```

and paste the output.

Rules common to all machines:

- Transitions are **explicit**. Anything not drawn is rejected with a
  `TransitionError` (`DomainError::Transition`).
- A state never transitions to itself implicitly. Updating content of an item
  that stays `in_progress` is an event, not a transition.
- Transition functions take timestamps as parameters; the domain never reads
  the clock.
- A failed transition leaves the entity unchanged.
- `[*] -->` marks the initial state, `--> [*]` a terminal state (no outgoing
  edges).

## 1. Three independent lifecycles

| Lifecycle | Entity | Lifetime | Owns |
|---|---|---|---|
| Session | `Session` | durable, survives restarts, clients and workers | history, config, status |
| Runtime | `Runtime` | execution machinery; replaced on failure (new `generation`) | worker binding, heartbeats, checkpoint |
| Attachment | `Attachment` | one client connection; temporary | replay cursor, access level |

Invariants (PRD §3.2): destroying an attachment never destroys a session;
disconnecting a client never terminates a runtime; restarting a runtime never
creates a new session; many attachments may observe one session; at most one
turn executes per session (`Session::begin_turn`); history remains available
after the runtime terminates.

## 2. Session status

The session status is **execution state only**.

- **Archival** is a flag (`archived_at`), not a status. Only a non-active
  session can be archived and it keeps its execution status while archived.
- **Background** is not a status. It is `ExecutionMode::Background` combined
  with attachment state. A session can be `Running` and attached, or `Running`
  and detached. `SessionStatusView::shows_background_badge` derives the badge
  from both axes.

```mermaid
stateDiagram-v2
    [*] --> Created
    Created --> Queued
    Created --> Cancelled
    Queued --> Running
    Queued --> Failed
    Queued --> Cancelled
    Running --> WaitingForApproval
    Running --> WaitingForInput
    Running --> Interrupted
    Running --> Recovering
    Running --> Completed
    Running --> Failed
    Running --> Cancelled
    WaitingForApproval --> Running
    WaitingForApproval --> Interrupted
    WaitingForApproval --> Recovering
    WaitingForApproval --> Failed
    WaitingForApproval --> Cancelled
    WaitingForInput --> Running
    WaitingForInput --> Interrupted
    WaitingForInput --> Recovering
    WaitingForInput --> Failed
    WaitingForInput --> Cancelled
    Interrupted --> Queued
    Interrupted --> Recovering
    Interrupted --> Failed
    Interrupted --> Cancelled
    Recovering --> Queued
    Recovering --> Running
    Recovering --> WaitingForApproval
    Recovering --> WaitingForInput
    Recovering --> Interrupted
    Recovering --> Failed
    Recovering --> Cancelled
    Completed --> Queued
    Failed --> Queued
    Cancelled --> [*]
```

| Status | Meaning | Active* |
|---|---|:-:|
| `created` | exists, no work submitted | no |
| `queued` | waiting for a runtime/worker | yes |
| `running` | a runtime executes a turn | yes |
| `waiting_for_approval` | blocked on an approval (persists across restarts) | yes |
| `waiting_for_input` | blocked on user input | yes |
| `interrupted` | stopped by request or lost runtime; resumable | no |
| `recovering` | replacement runtime being established | yes |
| `completed` | last turn finished; a follow-up re-queues | no |
| `failed` | execution failed; retry/follow-up re-queues | no |
| `cancelled` | cancelled; **terminal** | no |

\* "Active" sessions (`SessionStatus::is_active`) cannot be archived.

Design notes:

- `Completed` and `Failed` are *settled*, not final: sessions are multi-turn, so
  `Completed -> Queued` / `Failed -> Queued` start the next turn. Only
  `Cancelled` is terminal. `completed_at` is set on entering
  `completed`/`failed`/`cancelled` and cleared when queued again.
- **Restarts never complete a session.** `Recovering`, `Interrupted`, `Queued`
  and both waiting states have no edge to `Completed`; only `Running` does.
  After a daemon or worker loss the supervisor moves `Running` /
  `Waiting*` to `Recovering` (or `Interrupted`), then back to `Running`,
  `Queued`, a waiting state (a pending approval stays pending), or `Failed`.
- `Recovering -> Waiting*` exists so that a session whose runtime was lost
  while waiting on an approval returns to waiting, not to running.

### Operation semantics

| Operation | Effect on status | Notes |
|---|---|---|
| submit input / `resume` | `created`, `completed`, `failed`, `interrupted` -> `queued` | |
| `interrupt` | `running`/`waiting_*` -> `interrupted`; current turn `interrupted` | stops the current turn only |
| `cancel` | any non-terminal active/resting state -> `cancelled` | cancels queued or active work; not allowed from `completed`/`failed` |
| `terminate` | stops the **runtime** (`running` -> `terminating` -> `terminated`); session goes `interrupted` if it was `running` or waiting | session identity and history remain |
| `archive` / `unarchive` | none; sets/clears `archived_at` | rejected while active; repeating is a conflict (idempotent for callers) |
| `delete` | none; destructive, owner only, emits `session.deleted` | history removal is a storage concern |
| `set_execution_mode` | none | foreground/background/scheduled are policies |
| `attach` / `detach` | none | never affects execution |

Authorization of each operation is the `AccessLevel::allows` matrix in
`craft_domain::authz` (see `domain-model.md`).

## 3. Turn status

```mermaid
stateDiagram-v2
    [*] --> Pending
    Pending --> Queued
    Pending --> Failed
    Pending --> Cancelled
    Queued --> Running
    Queued --> Failed
    Queued --> Cancelled
    Running --> WaitingForApproval
    Running --> WaitingForInput
    Running --> Completed
    Running --> Interrupted
    Running --> Failed
    Running --> Cancelled
    WaitingForApproval --> Running
    WaitingForApproval --> Interrupted
    WaitingForApproval --> Failed
    WaitingForApproval --> Cancelled
    WaitingForInput --> Running
    WaitingForInput --> Interrupted
    WaitingForInput --> Failed
    WaitingForInput --> Cancelled
    Interrupted --> Queued
    Interrupted --> Failed
    Interrupted --> Cancelled
    Completed --> [*]
    Failed --> [*]
    Cancelled --> [*]
```

Only one turn per session may be in an executing state
(`TurnStatus::is_executing`: `running`, `waiting_for_approval`,
`waiting_for_input`). `completed`, `failed` and `cancelled` are terminal;
`interrupted` can be re-queued (for example after recovery). `failed`
requires an `ErrorInfo` (`Turn::fail`).

## 4. Item status

```mermaid
stateDiagram-v2
    [*] --> Created
    Created --> InProgress
    Created --> Completed
    Created --> Failed
    Created --> Cancelled
    InProgress --> Completed
    InProgress --> Failed
    InProgress --> Cancelled
    Completed --> [*]
    Failed --> [*]
    Cancelled --> [*]
```

Atomic items (user message, status update) go `created -> completed`.
Streaming items pass through `in_progress`; content updates while in progress
are `item.delta` / `item.updated` events (snapshot + delta strategy, see
`event-model.md`). Failed or cancelled streaming items keep their partial
content (not finalized).

## 5. Runtime status and recovery

A runtime is **replaced, not resurrected**: `recovering -> starting` increments
`Generation` and binds a new worker. The runtime id stays stable; the fencing
token (`session_id + runtime_id + generation + worker_id`) changes, so any
write from the old worker fails with `ConflictError::StaleGeneration`.

```mermaid
stateDiagram-v2
    [*] --> Created
    Created --> Starting
    Created --> Terminated
    Created --> Failed
    Starting --> Running
    Starting --> Terminating
    Starting --> Failed
    Running --> Stalled
    Running --> Recovering
    Running --> Terminating
    Running --> Terminated
    Running --> Failed
    Stalled --> Running
    Stalled --> Recovering
    Stalled --> Terminating
    Stalled --> Terminated
    Stalled --> Failed
    Recovering --> Starting
    Recovering --> Terminated
    Recovering --> Failed
    Terminating --> Terminated
    Terminating --> Failed
    Terminated --> [*]
    Failed --> [*]
```

`RuntimeStatus::accepts_worker_writes` is true for `starting`, `running`,
`stalled` and `terminating`. Heartbeats under a stale generation, or while
`recovering` or terminal, are rejected.

`RecoveryState` records recovery progress separately from the runtime status:

```mermaid
stateDiagram-v2
    [*] --> NotRequired
    NotRequired --> Pending
    Pending --> InProgress
    Pending --> Unrecoverable
    InProgress --> Recovered
    InProgress --> Pending
    InProgress --> Unrecoverable
    Recovered --> Pending
    Unrecoverable --> [*]
```

`unrecoverable` is final: the runtime fails and the supervisor must
explicitly interrupt or fail the session. The platform distinguishes
recoverable *logical* state (events, checkpoints, approvals) from
non-recoverable OS state; it never claims a shell process survives a restart.

### Execution leases

`ExecutionLease { token: FencingToken, issued_at, expires_at }`:

- valid while `now < expires_at` (expiry boundary is exclusive);
- `validate(presented, now)` checks, in order: session, runtime, generation
  (older -> `StaleGeneration`, newer -> mismatch), worker, expiry;
- `renew` re-validates first; an expired lease cannot be renewed;
- a lease with a higher generation `supersedes` the old one.

## 6. Process status

```mermaid
stateDiagram-v2
    [*] --> Starting
    Starting --> Running
    Starting --> Failed
    Running --> Stopping
    Running --> Exited
    Running --> Terminated
    Running --> Failed
    Running --> Lost
    Stopping --> Exited
    Stopping --> Terminated
    Stopping --> Failed
    Stopping --> Lost
    Lost --> Exited
    Lost --> Terminated
    Exited --> [*]
    Terminated --> [*]
    Failed --> [*]
```

`lost` is what the reconciler records after a restart when it cannot prove the
OS process died: it is still considered live until `exited` or `terminated` is
learned. A "restart" of a process creates a new record.

## 7. Approval status

```mermaid
stateDiagram-v2
    [*] --> Pending
    Pending --> Approved
    Pending --> Rejected
    Pending --> Expired
    Pending --> Cancelled
    Approved --> [*]
    Rejected --> [*]
    Expired --> [*]
    Cancelled --> [*]
```

Only `pending` has outgoing edges. There is **no path from `expired` (or any
resolved state) to `approved`**. `ApprovalRequest::decide` additionally
guarantees: a decision arriving at or after `expires_at` resolves the request
to `expired` and discards the vote; a resolved request rejects further
decisions; one `reject` vetoes; each approver votes once; rules `any`,
`owner_only`, `designated` and `multiple_required(n)` are enforced together with
the `AccessLevel` matrix.

## 8. Delegation status

```mermaid
stateDiagram-v2
    [*] --> Pending
    Pending --> Running
    Pending --> Failed
    Pending --> Cancelled
    Running --> Completed
    Running --> Failed
    Running --> Cancelled
    Failed --> Pending
    Completed --> [*]
    Cancelled --> [*]
```

`failed -> pending` is "retry failed delegation" (attempt counter incremented).
Delegation depth and fan-out are bounded by `DelegationLimits`
(default depth 4, 16 children); child budgets are clamped to the parent's.

## 9. Worker status

```mermaid
stateDiagram-v2
    [*] --> Registering
    Registering --> Ready
    Registering --> Offline
    Ready --> Draining
    Ready --> Unhealthy
    Ready --> Offline
    Unhealthy --> Ready
    Unhealthy --> Draining
    Unhealthy --> Offline
    Draining --> Offline
    Offline --> Registering
```

Only `ready` workers accept assignments. Load is derived from
`WorkerCapacity`, not a status. Health is evaluated against configurable
`HeartbeatThresholds` (`ready -> unhealthy -> offline`).

## 10. Tool execution status

```mermaid
stateDiagram-v2
    [*] --> Requested
    Requested --> AwaitingApproval
    Requested --> Running
    Requested --> Denied
    Requested --> Failed
    Requested --> Cancelled
    AwaitingApproval --> Running
    AwaitingApproval --> Denied
    AwaitingApproval --> Failed
    AwaitingApproval --> Cancelled
    Running --> Completed
    Running --> Failed
    Running --> Cancelled
    Completed --> [*]
    Failed --> [*]
    Denied --> [*]
    Cancelled --> [*]
```

A `denied` execution never runs. A `completed` execution is never re-run, even
if its result was not delivered. `ToolExecution::is_safe_to_rerun` is true only
for executions that never started.
