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
| `TurnService` | `turn.rs`, `control.rs`, `file_references.rs` | idempotent `start` (with file references expanded at submit time), queueing, `steer`, turn interrupt / cancel, runtime-facing `begin_execution` / `finish` |
| `AttachmentService` | `attachment.rs` | client registry, capability negotiation, attach / detach / ack, presence |
| `EventService`, `SubscriptionHub`, `OutboxRelay`, snapshot builder | `event.rs`, `hub.rs`, `relay.rs`, `snapshot.rs` | history reads, snapshots, replay-to-live subscriptions, durable fan-out ([section 8](#8-event-delivery)) |
| `ApprovalService`, `ApprovalSweeper` | `approval.rs` | approve / reject, expiry ([section 9](#9-approvals-orchestration-recovery-diagnostics)) |
| `OrchestrationService` | `orchestration.rs` | parent / child sessions and delegations |
| `RecoveryService` | `recovery.rs` | startup recovery pass |
| `DiagnosticsService` | `diagnostics.rs` | structural health checks, `inspect_session` |
| `CatalogService` | `catalog.rs` | `provider.list` / `model.list` over the `ModelCatalog` port; validation of model selections (`unknown_provider`, `unknown_model`, `reasoning_unsupported`) |
| `SessionControlService` | `session_controls.rs`, `compaction.rs` | `set_model` (validated, durable, from the next turn), `compact` (queues a compaction turn), `context` (window usage report), `usage` (totals from usage records) ([section 6a](#6a-session-controls)) |
| `WorkspaceViewService` | `workspace_view.rs` | `list_files` / `status` / `diff` of a session's workspace over the `WorkspaceInspector` port; filtering, glob, sorting and keyset pagination |
| `OverviewService`, `FeedHub`, `Projector` | `overview/` | agent-hub capabilities over the optional `HubStateStore` port: daemon-wide feed (`feed.*`), per-principal attention and `mark_seen`, hub preferences, activity line and usage aggregate, cross-session approvals ([section 6b](#6b-agent-hub-overview-service)) |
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
| `ModelCatalog { providers, models, lookup, default_model }` | daemon `RegistryModelCatalog` over the provider registry | read-only; listings cached by the adapter; `lookup` distinguishes `Listed`, `Unverified` (provider cannot list) and `Unknown` |
| `WorkspaceInspector { list_files, status, diff }` | daemon adapter over the workspace executor + executor-backed git | read-only; executor path policy applies (sensitive paths never returned); `Unsupported` for git views of non-git workspaces |

All of the mutating out-calls are called **after** the durable state change has committed, so a
failure never loses a decision; the service logs and relies on recovery / re-delivery for liveness.
The read-only ports (`ModelCatalog`, `WorkspaceInspector`, `UsageRepo`) are wired through
`ServiceExtensions` (`Services::with_extensions`); without them the operations answer `unsupported`
and model selections are refused.

## 6a. Session controls

* **Model switching** (`set_model`): authorize `Operation::Update` (editor), merge the patch into the
  stored `SessionConfig`, validate provider / model / reasoning effort with the `ModelCatalog`, then
  one `SessionRepo::update` with `session.updated` (`changed_fields`: `config` plus
  `config.provider` / `config.model` / `config.reasoning_effort`). The agent loop reads the
  configuration once per turn, so the change applies from the next turn and never to one in flight.
  `session.update` with a configuration whose model selection changed runs the same validation
  (`check_config_change`).
* **Manual compaction** (`compact`): a *compaction turn*. One `UnitOfWork::commit` writes the turn,
  its input item (a completed, typed `compaction_request` item, never model visible),
  `turn.created` / `item.created` / `turn.queued` and the session's move to `queued`; the
  turn is then handed to the scheduler. It is refused (`session_conflict`, `active_turn_id`) while any
  turn is executing or queued, so it never races the agent loop. The worker runs the context
  engine's summarization instead of the loop (see `agent-runtime.md`). Sessions written before the
  typed `compaction_request` / `compaction_summary` kinds hold `status_update` items with markers;
  the markers are defined once in `compaction.rs` (`COMPACTION_SUMMARY_MARKER`,
  `COMPACTION_REQUEST_MARKER`) and are read (`CompactionRequest::from_item`,
  `SummaryFacts::from_item`), never written.
* **Context report** (`context`): model from the session configuration, else the most recent
  provider request (current turn, then up to 20 earlier turns), else the catalog default; window
  facts from `ModelCatalog::lookup`; last request's input tokens from the provider invocation's
  reported (else estimated) usage; the newest summary item (transcript pages of
  `compaction_summary` and legacy `status_update` items, newest first, bounded) for
  `last_compaction`. The most recent request's `ProviderInvocation.context` (the runtime's
  `ContextAccounting`) gives the `breakdown`, and its `auto_compact_at_tokens` only when that
  request used the model the report names (the threshold depends on the window). Unknown values
  stay `None`.
* **Usage** (`usage`): pages the session's `UsageRecord`s and sums them overall and per provider /
  model (`UsageTotals`, which counts `priced_requests`). A record is priced when it has a
  `price_source`, or, for records written before the field, a non-zero cost (`legacy`). The
  report's `price_source` is `mixed` when priced records name different sources.
* **File references** (`file_references.rs`, used by `TurnService::start`): validates
  `turn.start` references without I/O, then reads each through `WorkspaceInspector::read_reference`
  (attached with `TurnService::with_inspector`; without one, and through the port's default
  method, references are refused as `unsupported`; the daemon's `ExecutorWorkspaceInspector`
  reads through the executor's file system with root confinement, symlink checks, the
  sensitive-path denylist, `.git` refused and secret redaction). The captured content is stored on
  `UserMessage::file_references` in the same commit as the turn. A refused reference fails the
  whole request before anything is written. Caps: 16 references, 2000 lines and 64 KiB per file,
  256 KiB per message, 500 directory entries, no content above 4 MiB or for binary files.

## 6b. Agent hub (overview service)

`OverviewService` (ADR 0022) serves multi-session views without polling. Its store,
`HubStateStore`, is **not** part of `Ports`: it is a projection plus per-principal state, never a
source of truth, and workers never touch it. `Services::with_hub_state(store)` enables it (the
daemon passes its SQLite store); without it every method answers `unsupported` and
`annotate` returns nothing, so embeddings and tests that do not opt in are unchanged.

* **Projection.** `Services::start_relay` delivers each outbox batch to the `SubscriptionHub`, then
  to the `Projector` (`FanoutSink`). The projector maps hub-relevant events to feed entries,
  keeps the activity line (bounded, single line, untrusted text stripped of control characters),
  the usage aggregate (`turn.completed`) and `status_sequence`, and commits them per session in one
  `HubStateStore::project` call guarded by `projected_sequence` (idempotent under the
  at-least-once relay). Transient store errors fail the relay pass; permanent ones are logged.
* **Feed.** `FeedHub` is the live fan-out (bounded per subscriber, resync on overflow);
  `FeedSubscription` runs register → head → cursor check → replay → `Live` → live, re-reading the
  store on any hole. Visibility is checked per entry with the principal's ownership and grants;
  principal entries (`attention`, `preferences`) go only to their principal.
* **Attention** is derived per principal on read: waiting statuses need someone; `failed` /
  `completed` need attention until the principal's `hub_seen` marker reaches `status_sequence`.
  `mark_seen` authorizes `Operation::Get`, is monotonic and appends an `attention` entry.
* **Preferences** are validated (`HubPreferences::validate`) and stored with a compare-and-set on
  the revision; a `preferences` entry tells the principal's other clients to re-read them.
* **Suggested titles.** After a `turn.completed` is projected, `SessionService::suggest_title`
  derives a short title from the first turn's user message (deterministic, no model call) and
  applies it only while `Session.title_source` is `placeholder`, as one compare-and-set on the
  session revision with an ordinary `session.updated` event. A rename by a person sets
  `title_source = user` and is never replaced.
* **Cross-session approvals.** `list_approvals` pages `(created_at, id)` over every session
  (`HubStateStore::list_approvals`) and keeps those the principal may observe
  (`authorize_session(Get)`, cached per page).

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

(Limitations specific to the event, approval, orchestration and recovery services are listed in
sections 8 and 9.)

## 8. Event delivery

Code: `crates/craft-application/src/services/{event,hub,relay,snapshot}.rs`. Decision records:
ADR 0003 (event delivery), ADR 0011 (ports, write batch, outbox).

### 1. Roles

| Component | Role | Owns |
|---|---|---|
| Event store (`EventStore`) | Authoritative, gapless per-session history | sequences |
| Outbox (`OutboxStore`) | Durable list of "committed, not yet fanned out" rows, written in the same atomic step as the event | delivery bookkeeping |
| `OutboxRelay` | Drains the outbox in commit order into a `RelaySink` (the hub) | one task (`JoinSet` + `CancellationToken`) |
| `SubscriptionHub` | Delivery mechanism: per-subscriber bounded queues | subscriber registry |
| `Subscription` | Client-side handle: lazy replay from the store, then live | its cursor |
| `EventService` | Authorized read side: `read_range`, `head`, `snapshot`, `subscribe` | nothing |

Live fan-out is **delivery only**. Every live event is also in the store; a subscriber that cannot keep
up is told to resynchronize instead of being silently skipped. Nothing in the hub is required for
correctness after a restart: a new relay re-delivers undelivered rows, a new subscriber replays from the
store.

Writers never call the hub: state changes commit `{state, events}` in one `UnitOfWork` batch (or
`SessionRepo::create/update`), the store enqueues each event in the outbox atomically, and the relay
publishes it **after commit**. So nothing is ever broadcast that is not durable.

### 2. Subscribe: replay to live without gaps or duplicates

`SubscriptionHub::subscribe(principal, SubscribeRequest { session_id, after_sequence, filter,
capabilities, include_ephemeral })`:

1. Authorize `Operation::Subscribe` (no access at all is `not_found`).
2. **Register** the live receiver (a bounded queue). From now on every `publish` for the session is
   buffered. Over `max_per_session` subscriptions: `rate_limited`.
3. Read the committed high-watermark `H = EventStore::last_sequence` (and the retention floor).
4. Resolve the cursor with `craft_domain::events::resolve_cursor(after, earliest, H)`:
   `Invalid` -> `cursor_invalid`, `SnapshotRequired` -> `cursor_expired`, `UpToDate` -> straight to live.
5. Record `H` as the baseline for live gap detection (`set_baseline`).
6. Return the `Subscription`. Replay of `(after, H]` is **lazy**: each `next()` reads one page
   (`SubscriptionLimits::replay_page`) from the durable store, so a slow consumer never holds the whole
   history in memory.
7. When replay is done, deliver the buffered live events with `sequence > H`; drop anything
   `<=` the last processed sequence.

```mermaid
sequenceDiagram
    participant C as Client
    participant S as Subscription
    participant H as SubscriptionHub
    participant DB as EventStore
    participant R as OutboxRelay
    C->>H: subscribe(after = N)
    H->>H: authorize, register bounded receiver
    H->>DB: last_sequence() = H0, earliest_available()
    alt N beyond head
        H-->>C: cursor_invalid
    else N below retention floor
        H-->>C: cursor_expired (earliest, head, snapshot_required)
    else valid
        H->>S: baseline = H0 (replay range (N, H0])
        H-->>C: Subscription
        loop next()
            S->>DB: read_range(after, through = H0, page)
            S-->>C: events (filtered, capability-gated)
        end
        R->>H: publish(events committed after registration)
        H->>S: push into bounded queue (never blocks)
        S-->>C: live events with sequence > last delivered
    end
```

Why it is correct: the receiver is registered **before** `H0` is read. An event committed before the
read has `sequence <= H0` and is replayed from the store. An event committed after the read is
published after its commit, hence after registration, hence buffered. Events around the boundary may
be in both sets; the `sequence <= last delivered` check removes the duplicate. If the live stream
itself has a hole (relay restarted with stale state, missed publish) the hub detects it from sequence
continuity and queues a **gap marker**; the subscriber re-reads the missing range from the store
instead of trusting the channel. The adversarial test (section 8) interleaves producers and relay
passes with registration, the high-watermark read and every replay page.

#### 2.1 Subscriber state machine

```mermaid
stateDiagram-v2
    [*] --> Replaying: subscribe(after) with events to replay
    [*] --> Live: subscribe(after == head)
    Replaying --> Live: (after, H] delivered
    Live --> Repairing: gap marker (hole in live stream)
    Repairing --> Live: missing range re-read from store
    Replaying --> Resync: queue overflow / history unreadable
    Live --> Resync: queue overflow
    Repairing --> Resync: history unreadable
    Live --> Closed: session deleted / hub closed it / close()
    Resync --> Closed: after ResyncRequired frame
    Closed --> [*]
```

### 3. Frames

| Frame | Meaning |
|---|---|
| `Event(Event)` | Durable, sequenced. Consumers de-duplicate by `(session, sequence)`. |
| `Ephemeral(EphemeralEvent)` | Live-only stream update (`item.delta`, `tool.execution.output`, `process.output`, `agent.progress`). `stream_seq` is the producer's per-entity counter (from 1), `offset` the byte offset of the fragment in the entity's accumulated content, `anchor` the durable head the producer had observed, `gap` is set when this subscriber lost earlier updates of the entity. Never persisted, never sequenced, never replayed. |
| `ResyncRequired { from_sequence, reason }` | The consumer must resubscribe `after from_sequence` (or fetch a snapshot). `reason` is `SlowConsumer` or `HistoryUnavailable`. Always followed by `Closed`. |
| `Closed { reason }` | End of stream (`Resync`, `SessionDeleted`, `SessionClosed`, `Unsubscribed`); `next()` returns `None` afterwards. |

`Subscription::next` is cancel-safe. Dropping a `Subscription` (or `close()`) unregisters it; a failed
`subscribe` unregisters too.

### 4. Backpressure and lag policy

| Resource | Bound | Policy when full |
|---|---|---|
| Per-subscriber durable queue | `limits.subscription.buffer` events | Subscription **terminated**: `ResyncRequired { from_sequence = last processed }` then `Closed`. The queue is cleared (memory freed). Never silent, never unbounded. |
| Per-subscriber ephemeral queue | `limits.subscription.ephemeral_buffer` frames, separate from the durable queue | **Drop oldest of the entity**: the oldest queued update of the *same entity* (item / tool execution / process / delegation) makes room, else the oldest overall. The next update delivered for an entity that lost one carries `gap = true` (the consumer refetches the durable snapshot). Ephemeral frames are never required for correctness, never fill or terminate the durable queue, and `next()` always serves durable frames first. Counted in `SubscriptionHub::ephemeral_stats()`. |
| Replay | `replay_page` events per store read, lazily | Read on demand; no history held in memory. |
| Subscriptions per session | `max_per_session` | `subscribe` fails with `rate_limited` (retryable). |
| Producer (`publish`) | none | Never blocks: a `std::sync::Mutex` per subscriber guards a bounded `VecDeque`; the lock is never held across `.await`. A slow consumer cannot slow the relay, other subscribers or committers. |

A terminated subscriber recovers by resubscribing after `from_sequence`; everything it missed is in
the store (or `cursor_expired` tells it to fetch a snapshot).

### 5. Filters and capabilities

* `SubscriptionFilter { types, categories, turn_id }` applies to replay (pushed down to the store where
  possible) and live delivery. Unknown (opaque) event types match only when `categories` is empty.
* `required_capability(EventType)`: ephemeral stream types need `Streaming`; every durable event,
  including `permission.requested`, needs nothing: durable events are session history and reach
  every subscriber allowed to see the session (deciding is an authorization question, and
  `Approvals` only governs the server-initiated `permission.request`). Capability-gated kinds are
  **skipped** for clients that cannot render them, in replay and live. They remain readable with
  `EventService::read_range`. `capabilities: None` means "renders everything" (SDK, CLI).
* Skipping durable events makes a filtered or capability-limited stream a **subsequence** of the log;
  the `sequence` on each event identifies its position. `delivered_through()` (the resume cursor) also
  advances past skipped events.
* Ephemeral frames additionally require `include_ephemeral`.

### 5a. The ephemeral path (`EphemeralSink`, ADR 0015)

Stream updates never enter the event store. Producers offer them to the
`craft_application::ports::EphemeralSink` port:

```rust
pub trait EphemeralSink: Send + Sync {
    fn offer(&self, update: EphemeralEvent) -> Result<EphemeralReceipt, EphemeralRejected>;
}
```

`SubscriptionHub` is the production implementation (`publish_ephemeral` is the
same operation with a `ServiceError`); `DroppingEphemeralSink` counts and drops
(headless workers, tests). The contract: `offer` is synchronous and bounded, never
persists, never consumes a sequence number, and only rejects producer bugs
(`NotEphemeral` for durable or telemetry-only types, `SessionMismatch`,
`Unsequenced` for `stream_seq == 0`). "Nobody is watching" is not an error
(`EphemeralReceipt { offered_to: 0 }`).

The producer side is the worker gateway (`StoreGateway::with_ephemeral_sink`),
which computes `stream_seq`, `offset` and `anchor`
(`docs/architecture/runtime-supervision.md`).
* `runtime.heartbeat` (telemetry-only) is never delivered: the store rejects it and the hub ignores it.

### 6. Cursor semantics

| Case | Detection | Error (`ServiceError`) | Client recovery |
|---|---|---|---|
| `after` > head (or any `after` on an empty log) | `resolve_cursor` -> `Invalid` | `cursor_invalid` (`head_sequence`) | Fetch snapshot, resubscribe from `resume_after` |
| `after + 1` below the retained floor (retention sweep) | `SnapshotRequired` | `cursor_expired` (`earliest_available_sequence`, `head_sequence`, `snapshot_required`) | Fetch snapshot, resubscribe |
| History archived to cold storage | the store's `earliest_available` moves past the cursor | `cursor_expired` (there is no separate `unavailable` kind at this layer) | Same |
| `after == head` | `UpToDate` | none | Live immediately |
| Duplicate delivery | `sequence <= last processed` | none | Ignored by the hub and by clients |

`EventService::read_range` returns the same typed errors; a page carries `next_after`, `head`,
`has_more`.

### 7. Outbox relay lifecycle

```mermaid
stateDiagram-v2
    [*] --> Idle: start()
    Idle --> Delivering: rows pending / wake() / poll_interval
    Delivering --> Idle: mark_delivered(ids) after sink accepted
    Delivering --> Backoff: sink error (record_attempt)
    Backoff --> Delivering: retry_backoff elapsed
    Idle --> Stopping: shutdown()
    Delivering --> Stopping: shutdown() (in-flight batch finishes)
    Backoff --> Stopping: shutdown()
    Stopping --> [*]: joined within deadline
    Stopping --> Aborted: deadline expired -> abort_all()
    Aborted --> [*]
```

* `fetch_undelivered(batch_size)` returns rows in commit order; the relay delivers them, **then**
  `mark_delivered`. A crash between the two redelivers: at-least-once, de-duplicated by sequence in the
  hub (and by clients).
* A failed delivery calls `record_attempt` for each row and retries after `retry_backoff`.
* Restart: undelivered rows are still in the outbox; a new relay (and a new hub) delivers them.
  Subscribers of the new hub replay from the store, so nothing depends on the old hub's memory.
* `wake()` shortens latency; the relay also polls every `poll_interval`. Correctness never depends on
  either.
* `shutdown(deadline)` cancels the token, lets the in-flight batch finish, waits up to the deadline,
  then `abort_all()`s the `JoinSet`; `ShutdownReport { graceful, aborted }`. Dropping the handle aborts
  the task. `OutboxRelay::manual` creates a relay without a task, driven by `run_once()` / `drain()`
  (deterministic tests).
* Events of ephemeral-stream types found in the outbox (event logs written before ADR 0015, when
  coalesced delta batches were persisted) are delivered like any durable event: they have sequences.
  New stream updates never reach the outbox; they take the `EphemeralSink` path.
* The sink is the `RelaySink` trait; `SubscriptionHub` implements it. A second sink (external
  webhook, cross-node notifier) is a second implementation, not a change to the relay.

### 8. Snapshot

`EventService::snapshot` builds `SessionSnapshot` (session, last 100 turns, last 200 items, runtime,
pending approvals, active delegations, active processes) at a consistent position: head `H1`, gather,
re-read the session and head `H2`; accept only when `H1 == H2 == session.last_event_sequence`
(bounded retries, then `session_conflict`). `snapshot.last_event_sequence == session.last_event_sequence`
(checked by `SessionSnapshot::validate`). `SessionSnapshotView::resume_after` is the cursor to pass to
`subscribe`.

### 9. Test inventory

| Behaviour | Test (crates/craft-application/tests) |
|---|---|
| Exactly-once, in-order handoff under 250 seeded adversarial schedules (appends and relay passes interleaved at register / high-watermark / every replay page) | `services_events_handoff.rs::two_hundred_fifty_seeded_schedules_...` |
| Same, shrinkable (proptest choice lists) | `...::arbitrary_choice_lists_deliver_...` |
| Real threads: producer, relay task, consumer | `...::concurrent_producer_relay_and_consumer_...` |
| Lazy paged replay; live buffered meanwhile; dedup; two subscribers identical | `services_events_hub.rs` |
| Reconnect with last processed sequence | `reconnect_resumes_after_last_processed_sequence` |
| `cursor_invalid`, `cursor_expired` (archived), floor boundary | `cursor_ahead_of_head_is_invalid`, `archived_history_is_expired_...` |
| Filters (type / category / turn), capability gating of replay and live | `filters_by_type_category_and_turn`, `capabilities_gate_rendering_not_history` |
| Ephemeral live-only, gated, bounded, drop-oldest with `gap`; telemetry-only and durable types rejected | `ephemeral_*`, `telemetry_and_durable_types_...` |
| `EphemeralSink`: only live subscribers of the session, nothing in the store or the sequence space, stalled subscriber bounded and durable frames first, eviction marks the entity that lost | `services_events_stream.rs` |
| Slow consumer: `ResyncRequired{from_sequence}`, bounded queue, producer unblocked, fast peer unaffected, recovery by resubscribe | `slow_consumer_*` |
| Live gap repaired from the store | `gap_in_the_live_stream_...`, `gap_before_the_first_live_event_...` |
| Drop/close unregisters; `max_per_session` | `unsubscribe_unregisters_and_limit_is_enforced` |
| `session.deleted` and `close_session` end subscriptions | `session_deleted_event_and_close_session_...` |
| Authorization (stranger -> `not_found`, all four access levels may subscribe) | `subscribe_requires_visibility_...` |
| `read_range` paging and cursor errors; snapshot consistency and resume | `event_service_pages_history_...`, `snapshot_is_consistent_...` |
| Relay: retry after failure, at-least-once dedup, restart redelivery, polling with paused time, graceful shutdown, abort after deadline (stuck sink), no leaked task, drop aborts | `services_events_relay.rs` |

## 9. Approvals, orchestration, recovery, diagnostics

Code: `crates/craft-application/src/services/{approval,orchestration,recovery,diagnostics}.rs`.
All four are ordinary services over ports (`Arc<dyn Port>`): no SQLite, no sockets, no hidden
tasks except the one owned approval sweeper. Every state change commits together with its events
in one `UnitOfWork` batch wherever the ports allow it; the places where they do not are listed
under "Port limitations" together with the crash-safety argument.

### 1. ApprovalService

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

#### Sweeper lifecycle

`ApprovalSweeper::start(ctx) -> SweeperHandle` owns exactly one task in a `JoinSet` guarded by a
`CancellationToken`. Every `limits.approvals.sweep_interval` it calls `run_once()`
(`expire_due(now)` then `finalize_resolution` per expired approval). `handle.shutdown(deadline)`
cancels, waits at most `deadline`, aborts on timeout and reports whether the stop was graceful;
dropping the handle cancels and aborts. `run_once()` is public so tests and an operator command
can sweep deterministically. Pending approvals live in the repository, so they survive a restart;
the next sweep expires what became due while the daemon was down.

### 2. OrchestrationService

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
check, plus the live-descendant cap of the root); the child's config is overlaid on the parent's
(unset fields inherited, nothing clamped or narrowed). Execution is
handed to the `TurnScheduler`: `start_delegation` queues the child's first turn (turn, user
item, `turn.created`/`item.created`/`turn.queued`, session `-> queued` in one batch) and enqueues it.
`collect_result` validates the `OutputContract` (non-empty summary; with a schema, a structured
object containing the schema's `required` keys) before completing. `retry_delegation` reuses the
same child with a new attempt and a new turn; a cancelled child must be re-spawned.

### 3. RecoveryService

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

### 4. DiagnosticsService

`check(operator)` is read-only and returns `Finding {code, severity, subject, message,
suggested_action}` ordered by severity. Catalogue: `stale_worker`, `missing_runtime`,
`expired_lease`, `runtime_stalled`, `session_running_without_turn`, `dangling_current_turn`,
`queued_turn_not_picked_up`, `outbox_backlog`, `child_without_delegation`,
`delegation_without_child`, `delegation_stale`, `orphaned_process` (meaning and severity in the
module docs). `inspect_session(principal, id, InspectOptions)` aggregates status, executing
turn, runtime and lease, children, pending approvals, recent events and the attachment count
from repositories alone (no attachment needed, AC-024). Raw tool inputs need
`include_raw` **and** the separate `Grant::RawPayloadRead`.

### 5. Port limitations found

* `ApprovalRepo::decide` cannot carry events or a session transition (not a `WriteOp`).
* `DelegationRepo` and `ProcessRepo` writes are not `WriteOp`s (spawn and recovery need two commits).
* `RuntimeRepo::bump_generation` needs a worker; recovery therefore cannot fence by generation alone.
* `TurnRepo` has no "last ordinal" / "count by status": next ordinals are found by paging.
* `AttachmentRepo` has no list-by-client; `SessionFilter` cannot express "has a parent" (diagnostics scans).
* Domain authorization failures surface from `ApprovalRepo::decide` as `PortError::Constraint`
  (string match used as a fallback after the dry run).

### 6. Test inventory

`tests/services_approval_flow.rs` (decision, matrix, rules, N-of-M, 16-way race, expiry, policy
veto, reconcile, restart, sweeper `run_once`, paused-time task + graceful shutdown, drop),
`services_orchestration_flow.rs` (spawn, start/scheduler, matrix, depth, fan-out incl. concurrent,
budgets, isolation, contract validation, retry, cancel, interrupt, reconciliation),
`services_recovery_flow.rs` (expired lease, healthy, idempotence, never re-run, safely retryable,
approvals, executions, operator only), `services_diagnostics_flow.rs` (one test per finding,
inspection, raw grant).
