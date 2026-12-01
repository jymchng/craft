# Application services: approvals, orchestration, recovery, diagnostics

Section fragment of `application-services.md` (merged by the integrator). Code:
`crates/craft-application/src/services/{approval,orchestration,recovery,diagnostics}.rs`.
All four are ordinary services over ports (`Arc<dyn Port>`): no SQLite, no sockets, no hidden
tasks except the one owned approval sweeper. Every state change commits together with its events
in one `UnitOfWork` batch wherever the ports allow it; the places where they do not are listed
under "Port limitations" together with the crash-safety argument.

## 1. ApprovalService

```mermaid
sequenceDiagram
    participant C as Client (any)
    participant S as ApprovalService
    participant R as ApprovalRepo
    participant U as UnitOfWork
    participant X as RuntimeControl
    C->>S: decide(session, approval, approve|reject)
    S->>S: authorize resolve_approval (owner / approver) + policy engine veto
    S->>S: dry-run domain rule on a copy (precise errors)
    S->>R: decide(...) [atomic, exactly one winner]
    R-->>S: (request, outcome)
    alt approved / rejected / expired
        S->>U: one batch: permission.* event (idempotent key) + session/turn waiting_for_approval -> running
        S->>X: notify_approval_resolved (best effort)
    else still pending (N-of-M)
        S-->>C: progress, no event
    end
```

* **Authorization**: `Operation::ResolveApproval` through `authorize_session`. Observers and
  editors get `authorization`, non-members `not_found`. The recorded `Approver.access_level` is
  the level that actually allowed the operation. `ApprovalPolicyEngine` (port, default
  `DomainRulesOnly`) can only add restrictions; a `Deny` leaves the approval pending.
* **Rules** `any approver`, `owner only`, `designated`, `N-of-M` are enforced by the domain
  inside `ApprovalRepo::decide`; the service dry-runs the same code on a copy so that a rule
  violation is a precise `authorization` error instead of a generic constraint.
* **Exactly one decision wins**: concurrent decisions race on the repository's atomic
  `decide`; losers get `session_conflict` with `details.existing_decision`. A second vote by the
  same user (N-of-M) is a conflict. Resolved approvals are final.
* **Expiry never approves**: a late decision stores `Expired`, emits `permission.expired`
  (idempotent) and fails with `session_conflict {status: expired}`.
* **Follow-up** (`finalize_resolution`): one idempotent batch (`AppendOptions::idempotent`,
  key `approval-resolved:<id>`) with the `permission.approved|rejected|expired` event and, when
  no other approval is pending, `waiting_for_approval -> running` of the session and of the
  waiting turn (revision-guarded). A rejection and an expiry resume the runtime too: the runtime
  reads the resolution and proceeds with a denial.
* **Crash safety**: `ApprovalRepo::decide` is not a `WriteOp`, so decision and follow-up are
  two commits. If the process dies in between, the approval is resolved but has no event.
  `ApprovalService::reconcile` / recovery detects that (resolved approval without matching
  `permission.*` event) and completes the follow-up; the idempotency key makes a repeat harmless.

### Sweeper lifecycle

`ApprovalSweeper::start(ctx) -> SweeperHandle` owns exactly one task in a `JoinSet` guarded by a
`CancellationToken`. Every `limits.approvals.sweep_interval` it calls `run_once()`
(`expire_due(now)` then `finalize_resolution` per expired approval). `handle.shutdown(deadline)`
cancels, waits at most `deadline`, aborts on timeout and reports whether the stop was graceful;
dropping the handle cancels and aborts. `run_once()` is public so tests and an operator command
can sweep deterministically. Pending approvals live in the repository, so they survive a restart;
the next sweep expires what became due while the daemon was down.

## 2. OrchestrationService

A child is a genuine durable session (`parent_session_id`, depth, owner = parent's owner) plus an
`AgentDelegation` (`pending -> running -> completed | failed | cancelled`, `failed -> pending`
retry). All commands are authorized on the **parent** (spawn/start/collect/fail/retry:
`submit_input`; interrupt: `interrupt`; cancel: `cancel`; reads: `get`).

**Invariant: a child never mutates its parent.** Child failure, cancellation or interruption
writes the child's own session/turns. The parent only ever receives explicit delegation events
(`agent.delegated`, `agent.completed`, `agent.failed`; a cancellation is `agent.failed` with
code `delegation.cancelled`), under idempotency keys `delegation-result:<id>:<attempt>`. Its
status and turns are never touched (tested).

Order of writes (spawn), chosen so a crash leaves a detectable orphan, never a corrupt tree:

1. one batch: parent revision-guarded touch (serializes concurrent spawns, so the fan-out limit
   is race-free) + child session (`MustNotExist`) + child `session.created` + parent
   `agent.delegated`;
2. delegation record (`pending`); failure compensates by cancelling the fresh child.

Limits come from `ServiceLimits::delegation` through `Session::new_child` (depth, fan-out, cycle
check); budgets are overlaid on the parent's config and clamped to its ceiling. Execution is
handed to the `TurnScheduler`: `start_delegation` queues the child's first turn (turn, user
item, `turn.created`/`item.created`/`turn.queued`, session `-> queued` in one batch) and enqueues it.
`collect_result` validates the `OutputContract` (non-empty summary; with a schema, a structured
object containing the schema's `required` keys) before completing. `retry_delegation` reuses the
same child with a new attempt and a new turn; a cancelled child must be re-spawned.

## 3. RecoveryService

`recover(operator) -> RecoveryReport`; performs no execution. Rules:

| Observation | Action |
|---|---|
| `queued`; runtime `starting`/`running` with a live lease | untouched |
| session or runtime already `recovering` | untouched (idempotence) |
| runtime `running`/`stalled` with expired/missing lease; `running`/`waiting_*` without runtime | runtime -> `recovering` + `runtime.recovering`; `running`/`waiting_for_input` session -> `recovering`; `waiting_for_approval` stays (its approvals stay pending) |
| executions `running` | `interrupt` + `recover` (`recovery_count + 1`) + `execution.recovered` |
| in-flight tool / process / provider call | `classify_incomplete`; safely retryable and reconstructable are recorded only |
| `requires_intervention` / `cannot_resume` | tool -> `failed(recovery.requires_intervention)`, process -> `lost`, executing turn and executions -> `interrupted`, session -> `interrupted` with reason "needs intervention after recovery" |
| resolved approval without its event | follow-up completed |

State, runtime, turn, tool and execution writes and their events share one batch per session.
Processes are not in `WriteBatch`; they are marked first and the marking is idempotent.
The stale worker is fenced by its expired lease and by `Recovering` rejecting worker writes; the
generation is bumped by the supervisor's restart (`RuntimeRepo::bump_generation`, needs a new
worker). Run the pass again after the lease TTL when leases of the dead incarnation were still live.

## 4. DiagnosticsService

`check(operator)` is read-only and returns `Finding {code, severity, subject, message,
suggested_action}` ordered by severity. Catalogue: `stale_worker`, `missing_runtime`,
`expired_lease`, `runtime_stalled`, `session_running_without_turn`, `dangling_current_turn`,
`queued_turn_not_picked_up`, `outbox_backlog`, `child_without_delegation`,
`delegation_without_child`, `delegation_stale`, `orphaned_process` (meaning and severity in the
module docs). `inspect_session(principal, id, InspectOptions)` aggregates status, executing
turn, runtime and lease, children, pending approvals, recent events and the attachment count
from repositories alone (no attachment needed, AC-024). Raw tool inputs need
`include_raw` **and** the separate `Grant::RawPayloadRead`.

## 5. Port limitations found

* `ApprovalRepo::decide` cannot carry events or a session transition (not a `WriteOp`).
* `DelegationRepo` and `ProcessRepo` writes are not `WriteOp`s (spawn and recovery need two commits).
* `RuntimeRepo::bump_generation` needs a worker; recovery therefore cannot fence by generation alone.
* `TurnRepo` has no "last ordinal" / "count by status": next ordinals are found by paging.
* `AttachmentRepo` has no list-by-client; `SessionFilter` cannot express "has a parent" (diagnostics scans).
* Domain authorization failures surface from `ApprovalRepo::decide` as `PortError::Constraint`
  (string match used as a fallback after the dry run).

## 6. Test inventory

`tests/services_approval_flow.rs` (decision, matrix, rules, N-of-M, 16-way race, expiry, policy
veto, reconcile, restart, sweeper `run_once`, paused-time task + graceful shutdown, drop),
`services_orchestration_flow.rs` (spawn, start/scheduler, matrix, depth, fan-out incl. concurrent,
budgets, isolation, contract validation, retry, cancel, interrupt, reconciliation),
`services_recovery_flow.rs` (expired lease, healthy, idempotence, never re-run, safely retryable,
approvals, executions, operator only), `services_diagnostics_flow.rs` (one test per finding,
inspection, raw grant).
