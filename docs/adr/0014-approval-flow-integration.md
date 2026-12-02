# ADR 0014: One approval, end to end

- Status: accepted
- Date: 2026-12-01
- Deciders: integration (composition root)
- Related: ADR 0004 (execution supervision), ADR 0007 (crate boundaries), ADR 0011 (unit of
  work), `docs/architecture/permissions-and-approvals.md`,
  `docs/architecture/application-services.md` section 9, `docs/architecture/daemon.md`

## Context

Three subsystems were built against in-memory fakes and each grew its own idea of an approval:

| Where | Abstraction | Used by |
|---|---|---|
| `craft-permissions` | `ApprovalSink` (`create`, `get`, `find_by_tool_execution`, `decide_atomic`, `expire_due`, `cancel`) over an `ApprovalRecord` = domain `ApprovalRequest` + `ApprovalSubject` | `PermissionBroker`, and through it `craft-tools` |
| `craft-application` | `ports::ApprovalRepo` (durable rows, atomic `decide`) and `ApprovalService` (authorization, policy veto, events, session resume, runtime wake-up) | `craft-server` (`permission.list/get/approve/reject`), the sweeper, recovery |
| `craft-application` | `ports::ApprovalSink` (`record_evaluation`, `request_approval`, `await_resolution`, `cancel_approval`) | nothing in production; only a test double implemented it |
| `craft-runtime` | `WorkerGateway::request_approval` (approval row + `waiting_for_approval` + `permission.requested` in one fenced batch) | nothing in the agent loop; the worker host only *verifies* that such a request exists when a turn parks |

Wired naively, a tool call would create an approval in one store (the broker's sink) while a
client decided an approval in another (the repository): the turn would wait forever, or two
records would disagree. `craft-permissions` cannot depend on `craft-application` (ADR 0007), so
the two cannot share a trait.

## Decision

**The durable `ApprovalRequest` row behind `ApprovalRepo` is the only approval record.** The
composition root (`craft-daemon`) implements the broker's `ApprovalSink` over it
(`adapters::DurableApprovalSink`). The protocol path is authoritative for decisions.

```mermaid
sequenceDiagram
    autonumber
    participant L as Agent loop
    participant T as ToolRuntime
    participant B as PermissionBroker
    participant S as DurableApprovalSink
    participant DB as Store (ApprovalRepo, UnitOfWork, ConfigStore)
    participant C as Any client
    participant A as ApprovalService
    participant X as RuntimeSupervisor

    L->>T: begin(tool call)
    T->>B: authorize
    B->>S: find_by_tool_execution
    B->>S: create(record)
    S->>DB: put subject (side-record)
    S->>DB: ONE batch: approval + turn/session waiting_for_approval + permission.requested (fenced)
    B-->>T: Pending(approval id)
    T-->>L: AwaitingApproval
    L-->>X: TurnEnd::AwaitingApproval (host verifies the row, releases the lease)
    Note over DB: the daemon may restart here; the row stays pending
    C->>A: permission.approve / reject
    A->>DB: ApprovalRepo.decide (atomic, exactly one winner)
    A->>DB: ONE batch: permission.approved|rejected + session/turn running (idempotent)
    A->>X: notify_approval_resolved
    X->>L: resume the turn (new runtime, resume = true)
    L->>T: resume(tool execution id)
    T->>B: wait_for_resolution (non-blocking probe)
    B->>S: get(approval id)
    S->>DB: the SAME row
    B-->>T: Granted(permit) or Denied
```

### Mapping of the sink onto the repository

| `craft_permissions::ApprovalSink` | Implementation |
|---|---|
| `create(record)` | Idempotent per approval id. Writes the `ApprovalSubject` as a `ConfigStore` document (`approval-subject.<id>`, session scope), then commits **one** `UnitOfWork` batch: the approval row, the turn and the session `-> waiting_for_approval`, `permission.requested` and `session.status.changed`. The event append carries the worker's fencing token (`ApprovalRecord::fencing`) and the idempotency key `approval-requested:<id>`. |
| `get(id)` | `ApprovalRepo::get` + the stored subject. |
| `find_by_tool_execution(id)` | The tool execution names its session; the newest approval of that session for that tool execution. |
| `decide_atomic(id, decision, expected)` | `apply_decision` (the reference rules of `craft-permissions`) on a **copy** for precise errors and idempotent repeats, then `ApprovalRepo::decide` as the atomic compare-and-set, then `ApprovalService::reconcile` to complete the follow-up. |
| `expire_due(now)` | `ApprovalRepo::expire_due` + `ApprovalService::reconcile` per affected session. |
| `cancel(id, now)` | `ApprovalRepo::cancel`. |

The subject (request fingerprint, scope, redacted target summary) is what lets the broker match
an existing approval to a retried tool call after a restart. The domain `ApprovalRequest` has no
field for it, so it is stored next to the row instead of changing the schema.

### What is not used

* `craft_application::ports::ApprovalSink` has no production implementation and the daemon does
  not add one. It stays as a port for a future remote worker that reaches the control plane over
  the protocol; it must then be implemented over the same repository.
* `WorkerGateway::request_approval` is not called by the agent loop (the broker allocates the
  approval id, the gateway would allocate another). The sink writes the same batch, with the same
  idempotency key and the same fencing, so the worker host's `get_approval` check finds the row.

### Policy and audit

* `StoredPolicyStore`: rules from `[[permissions.rules]]` (rebuilt at each start, never
  persisted) plus grants added by approvers at run time (persisted as `ConfigStore` documents,
  `permission-rule.<policy id>`). A stored rule that cannot be decoded fails the lookup; the broker
  fails closed.
* `LogAuditSink`: the audit trail is a structured log stream (`component = "audit"`). The durable
  evidence of a decision is the event log (`permission.evaluated`, `permission.requested`,
  `permission.approved`, ...). Audit records never contain the target or description of a request.

## Crash safety (the two-commit places)

| Window | State after a crash | Repair |
|---|---|---|
| subject written, park batch not committed | an orphaned subject document; no approval | none needed; the retried tool call writes the same key again |
| park batch committed, worker dies before reporting | approval pending, turn and session `waiting_for_approval`, runtime not finalized | startup recovery: the runtime is terminated, the approval stays pending (ADR 0004) |
| `ApprovalRepo::decide` committed, follow-up batch not | approval resolved, no `permission.*` event, session still waiting | `ApprovalService::reconcile` at startup recovery (idempotency key `approval-resolved:<id>`) |
| follow-up committed, `notify_approval_resolved` lost | session `running` with no runtime | startup recovery resumes the turn |

`ApprovalRepo::decide` is not a `WriteOp`, so decision and follow-up cannot be one commit. This
was already documented in `application-services.md`; nothing here widens that window.

## Consequences

* A decision made through `permission.approve` / `permission.reject` is exactly the record the
  broker reads on resume. No second store, no synchronisation.
* An approval survives a daemon restart with its identity (tested: `e2e_restart`), is decided by
  a client that never saw the request (`e2e_tools`), and an approved tool runs exactly once.
* A rejected, expired or cancelled approval never produces a permit: the broker derives the
  authorization from the row's status, and `ApprovalStatus` has no edge from `Expired` to
  `Approved`.
* "Allow for this session / workspace / project" grants are supported by the broker and persisted
  by `StoredPolicyStore`. `permission.approve {scope}` carries the scope through
  `ApprovalService::decide_with_grant` to `ApprovalPolicyEngine::create_grant`, implemented by
  the daemon's `PolicyAdmin` with the broker's own grant rules over the stored subject (amendment,
  see `permissions-and-approvals.md`, "Grants through the protocol"). The broker advertises the
  acceptable scopes in `ApprovalRequest::offered_scopes`.
* Multi-approver rules are enforced by the repository's atomic `decide`; the broker's own
  `resolve` entry point is not reachable from the protocol and is kept only for embedding.

## Alternatives considered

1. **Implement the application `ApprovalSink` and adapt the broker to it.** Rejected: the broker
   needs `find_by_tool_execution`, a subject and `decide_atomic` semantics the application trait
   does not have, and the application trait blocks in `await_resolution`, which contradicts "a
   pending approval is durable state, not a suspended future".
2. **Let the sink call `WorkerGateway::request_approval`.** Rejected: the gateway allocates the
   approval id, the broker has already returned its own.
3. **Add the subject to the domain `ApprovalRequest`.** Cleaner in the long run, but a schema
   migration and a change to three crates for a value only the broker interprets. Deferred.
4. **Route decisions through the broker (`PermissionBroker::resolve`).** Rejected: the services
   already own authorization against session access, the pluggable policy veto, idempotent
   follow-up and recovery; duplicating that in the broker path would create the second flow this
   ADR removes.
