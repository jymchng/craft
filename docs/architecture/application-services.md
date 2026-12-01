# Application services

Status: implemented in `crates/craft-application/src/services/**` (PRD 01 §3.2, §6, §8.4-8.6,
§10, §14, §16.5-16.7, §27; PRD 04 §4.2-4.3, §5, §13.1; ADR 0002, 0003, 0007, 0011).

The service layer is the **single implementation of session semantics** behind every client
(TUI, web, mobile, IDE, CLI, SDK). It depends only on the [ports](../adr/0011-unit-of-work-and-ports.md)
(`Arc<dyn Port>`) and on `craft-domain`; it never names SQLite, axum, sockets or `craft-protocol`.
The server later maps protocol methods one-to-one onto service methods and
`ServiceError` kinds one-to-one onto the wire taxonomy (`docs/api/errors.md`).

```mermaid
flowchart LR
    subgraph clients[Clients]
        TUI & WEB[Web] & MOB[Mobile] & IDE & SDK
    end
    clients --> PROTO[craft-server / craft-protocol]
    PROTO --> SVC
    subgraph SVC[craft-application::services]
        PS[Project / Workspace] --- SS[Session] --- TS[Turn]
        AS[Attachment] --- ES[Event + SubscriptionHub]
        APS[Approval + Sweeper] --- OS[Orchestration]
        RS[Recovery] --- DS[Diagnostics]
        RELAY[OutboxRelay] --> ES
    end
    SVC --> PORTS[ports: repos, EventStore, OutboxStore, UnitOfWork, ...]
    SVC -. out-calls .-> EXT[WorkspaceOps, RuntimeControl, TurnScheduler, ApprovalPolicyEngine]
    PORTS --> STORAGE[craft-storage / MemoryStore]
    EXT --> PLANE[supervisor, scheduler, craft-git, craft-permissions]
```

## 1. Service map

| Service | Module | Responsibility |
|---|---|---|
| `ProjectService`, `WorkspaceService` | `project.rs` | project / workspace records; workspace directory via `WorkspaceOps` |
| `SessionService` | `session.rs`, `control.rs` | create / get / list / update / archive / delete / fork / clone / execution mode / tree queries; interrupt, cancel, terminate, resume |
| `TurnService` | `turn.rs`, `control.rs` | idempotent `start`, queueing, `steer`, turn interrupt / cancel, runtime-facing `begin_execution` / `finish` |
| `AttachmentService` | `attachment.rs` | client registry, capability negotiation, attach / detach / ack, presence |
| `EventService`, `SubscriptionHub`, `OutboxRelay`, snapshot builder | `event.rs`, `hub.rs`, `relay.rs`, `snapshot.rs` | history reads, snapshots, replay-to-live subscriptions, durable fan-out ([events](application-services-events.md)) |
| `ApprovalService`, `ApprovalSweeper` | `approval.rs` | approve / reject, expiry ([approvals, recovery](application-services-approvals-recovery.md)) |
| `OrchestrationService` | `orchestration.rs` | parent / child sessions and delegations |
| `RecoveryService` | `recovery.rs` | startup recovery pass |
| `DiagnosticsService` | `diagnostics.rs` | structural health checks, `inspect_session` |
| `ServiceContext`, `Principal`, `ServiceError` | `context.rs`, `principal.rs`, `error.rs` | shared environment, caller identity, error taxonomy |

`Services` (in `services/mod.rs`) is a thin facade that builds every service over one
`Arc<ServiceContext>`; there is no god object: each service is constructed and usable on its own.

## 2. Cross-cutting rules

### 2.1 Authorization on every operation

* A `Principal { user_id, client_id?, grants, correlation_id? }` is built per request by the
  authenticating layer. Services never authenticate.
* **Base access** to a session = ownership, `Grant::Session`, `Grant::Project` (per-project level),
  or `Grant::Operator` (the daemon itself and admins: owner on everything).
* If the calling `client_id` has a **connected attachment**, the attachment's level is a *cap*:
  an owner who attached a read-only client cannot mutate through that client.
* The decision is `craft_domain::authz::AccessLevel::allows(Operation)`; observers cannot mutate,
  `Terminate` / `Delete` are owner-only, `ResolveApproval` needs `Owner` or `Approver`.
* No base access at all => `not_found` (the session is not visible; existence is not leaked).
  Access that does not cover the operation => `authorization`.
* Raw / diagnostic payload access is the **separate** `Grant::RawPayloadRead`; it is never implied
  by session access.
* Runtime-facing operations (`TurnService::begin_execution`, `finish`, recovery, diagnostics
  `check`) require `Grant::Operator`.

### 2.2 Transaction boundaries (no dual writes)

Services *read* through repositories, decide, then submit **one** atomic call:

| Operation | Atomic call | Contents |
|---|---|---|
| create session | `SessionRepo::create` | session + `session.created` |
| update / archive / unarchive / set mode | `SessionRepo::update(session, expected_revision, events)` | session + events |
| delete | `SessionRepo::delete` | removal + `session.deleted` tombstone |
| start turn | `UnitOfWork::commit` | session (revision guard) + turn (`MustNotExist`) + input item + `turn.created`, `item.created`, `turn.queued`, `session.status.changed` |
| interrupt / cancel / terminate / resume / finish | `UnitOfWork::commit` | session + turns (revision guards) + events |
| begin execution | `TurnRepo::acquire_turn_lease` then `SessionRepo::update` | see limitation L1 |
| attach / detach | `AttachmentRepo` then `EventStore::append` (idempotent key) | see limitation L2 |

Lost races (`Conflict`, `AlreadyExists`) are retried by `ServiceContext::retry_races`: re-read,
re-decide, re-commit (bounded by `limits.max_conflict_retries`). A caller-supplied
`expected_revision` is never retried.

### 2.3 Status changes only through state machines

`transitions::move_session` calls `Session::transition`; an invalid edge is `session_conflict`
and writes nothing. Restarts never complete a session (domain graph); `Completed`/`Failed` go
`-> Queued` for the next turn (`TurnService::finish` goes `Running -> Completed -> Queued` in one
batch when more work waits).

### 2.4 Errors

`ServiceError { kind, message (sanitized), retryable, retry_after, details, cause (logs only) }`.
Kinds mirror the wire taxonomy: `authentication`, `authorization`, `validation`, `not_found`,
`session_conflict`, `idempotency_conflict`, `cursor_invalid`, `cursor_expired`,
`unsupported_capability`, `rate_limited`, `unavailable`, `internal`. `PortError::Unavailable` is
retryable; `Corrupt`/`Other` become a generic `internal` whose cause is never shown to clients.

### 2.5 Observability

Every public operation runs inside `ServiceContext::traced`: a `tracing` span with
`component = "application"`, `operation`, `session_id`, `correlation_id`. Payloads and
credentials are never logged. Out-call failures after a durable commit are logged at `warn`
with the error's `Display` only.

## 3. Session control semantics (PRD 01 §6.2)

| Operation | Effect | Idempotent no-op when |
|---|---|---|
| interrupt | stop the **current turn**: `RuntimeControl::interrupt_turn`; the runtime reports `Interrupted` (`TurnService::finish`). With no runtime the service applies it durably (turn + session `Interrupted`) | no executing turn |
| cancel | cancel queued **and** active work: durable first (all non-terminal turns `Cancelled`, session `Cancelled` - terminal), then best-effort withdraw / approval cancel / `RuntimeControl::cancel_work` | already `Cancelled`; `Completed`/`Failed` sessions are rejected by the state machine |
| terminate | stop the **runtime**: `RuntimeControl::terminate_runtime`, then executing turn + session `Interrupted`. Identity and history remain | no live runtime |
| resume | `Interrupted -> Queued`, interrupted turn `-> Queued`, `TurnScheduler::enqueue` | session already progressing |
| archive / unarchive | flag only; rejected while active | already in that state |
| delete | owner only, explicit `confirm`, not while active or with children; `session.deleted` tombstone | - |

Fork / clone create a **new root session** (`Created`, no runtime, no turns) with lineage in
`session.forked` and `metadata["forked_from"]`; the source is never written and no live process
or runtime is shared.

## 4. Turn start, idempotency and concurrency

```mermaid
sequenceDiagram
    participant C as Client
    participant T as TurnService
    participant I as IdempotencyStore
    participant U as UnitOfWork
    participant S as TurnScheduler
    C->>T: start(session, text, key)
    T->>T: authorize SubmitInput
    T->>I: begin(scope, key, fingerprint)
    alt Replay or turn exists for key
        I-->>T: Replay / turn found
        T-->>C: Duplicate(original turn), no writes
    else Started
        T->>U: commit(session@rev, turn, item, events)
        alt lost race (revision / ordinal)
            U-->>T: Conflict
            T->>T: re-read, re-decide (busy? queue? duplicate?)
        end
        T->>I: complete(key, turn id)
        T->>S: enqueue(session, turn)
        T-->>C: Created
    end
```

* Same key + same parameters => the original turn; same key + different parameters =>
  `idempotency_conflict`. The key stored on the turn is namespaced by the caller's user id.
* Sixteen concurrent starts with one key => exactly one `Created`, fifteen `Duplicate`
  (tested). Sixteen with different keys and no queueing => exactly one succeeds.
* Busy sessions (`active` or `Queued` turn present) reject unless the request sets
  `queue_if_busy` **and** `QueuePolicy::Queue { max_queued }` allows it.
* The single active turn is enforced by `TurnRepo::acquire_turn_lease` (fenced by the runtime's
  `FencingToken`), not by the service alone.

## 5. Attachments and presence

Attach / detach / acknowledge record *who is watching and how far they have read*; they never
change a session or a runtime (a test detaches the last client of a running session and asserts the
runtime, session status and `RuntimeControl` calls are untouched). Acknowledgements are monotonic
and bounded by the session head; a re-attach resumes from the client's last acknowledgement.
Capability negotiation intersects protocol versions and render capabilities; the negotiated
render set is stored on the `Client` and used to filter subscriptions.

## 6. Ports the services call out to

Implemented elsewhere; fakes live in `services::testing`.

| Port | Implemented by | Contract |
|---|---|---|
| `WorkspaceOps { provision, remove }` | adapter over `craft-git` | create / remove the directory behind a `Workspace`; `remove` must refuse to drop uncommitted work unless `discard_changes` |
| `RuntimeControl { interrupt_turn, cancel_work, terminate_runtime, deliver_input, notify_approval_resolved }` | the runtime supervisor | commands to the execution plane; **idempotent**; `Ok(NoRuntime)` when nothing owns the session |
| `TurnScheduler { enqueue, withdraw }` | the scheduler | at-least-once hand-off of `Queued` turns; lease acquisition is the real gate |
| `ApprovalPolicyEngine { check_decision }` | `craft-permissions` | extra veto only; built-in rules (any / owner-only / designated / N-of-M) are always enforced atomically by `ApprovalRepo::decide` |

All of these are called **after** the durable state change has committed, so a failure never loses a
decision; the service logs and relies on recovery / re-delivery for liveness.

## 7. Known port limitations (reported, worked around)

* **L1** `TurnRepo::acquire_turn_lease` cannot carry events or the session status change. The
  service performs it first, then `SessionRepo::update` with `turn.started` + status change. A crash
  in between leaves a `Running` turn on a `Queued` session; diagnostics report it, recovery repairs it.
* **L2** `AttachmentRepo` / `ClientRepo` are not in `WriteBatch`; the attachment row is written first,
  the audit event second (idempotent key), so a crash loses at most the audit event. There is also
  no `list_by_client`, so connection teardown must detach by attachment id (the server tracks them).
* **L3** `TurnRepo` has no "last ordinal" / "count by status": `start` pages through the session's
  turns. Fine for tests and normal sessions; storage should add the accessors.
* **L4** `Queued` has no state-machine edge back to `Created`/`Interrupted`, so cancelling the only
  queued turn of a `Queued` session moves it `Queued -> Failed` (reason recorded).
* **L5** Session-level fork copies lineage, not rows; readers resolve the transcript up to the fork
  point from `metadata["forked_from"]`.

(Further limitations of the event, approval, orchestration and recovery services are listed in
their documents.)
