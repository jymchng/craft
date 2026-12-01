# ADR 0011: Ports, the write-batch unit of work and the transactional outbox

- Status: Accepted
- Date: 2026-12-01
- Related: ADR 0002 (durable session model), ADR 0003 (event delivery), ADR 0006 (SQLite/sqlx),
  ADR 0007 (crate boundaries), ADR 0010 (Execution/Item mapping); PRD 01 §6.6, §8, §20; PRD 04
  §4.3, §9.2; `crates/craft-application/src/ports`

## Context

Every state transition in craft is "change some records **and** append the events that describe
the change". If the two are not atomic, a crash leaves state without history (clients can never
learn of it) or history without state (replay lies). PRD 04 §4.3 names the failure explicitly:
an event reaching clients before it is durable. At the same time `craft-application` must define
the boundary that `craft-storage` (SQLite today, Postgres later), the in-memory test double and
a remote worker gateway all implement, and services must be testable without a database.

## Decisions

### 1. Ports are dyn-compatible `async_trait` traits over domain types

`craft-application::ports` defines the repositories, `EventStore`, `OutboxStore`, `UnitOfWork`,
`TranscriptStore`, `ArtifactStore`, `TelemetrySink`, `IdGenerator` and the runtime-facing
`ApprovalSink`, `WorkerGateway`, `EventPublisher`, `ProviderUsageSink`. Services hold
`Arc<dyn Port>`; only the composition root names backends. All failures are one `PortError`
(`NotFound`, `Conflict{expected, actual}`, `AlreadyExists`, `Constraint`, `Unavailable`,
`Corrupt`, `Unsupported`, `Other`) so services react to the *kind* of failure, not the backend.
Pagination is cursor-based (`PageRequest`/`Page<T>`, opaque cursors); concurrency control is an
explicit `Revision` on aggregates that services update and a status/generation compare-and-set on
records that move monotonically.

### 2. The unit of work is a **write batch**, not an interactive transaction

`UnitOfWork::commit(WriteBatch) -> CommitReceipt` applies an ordered list of typed writes
(sessions, turns, items, tool executions, executions, provider invocations, approvals, runtimes)
**and** `AppendEvents` operations atomically, or none of them. Each write carries an optimistic
`Precondition` (`MustNotExist`, `Revision(r)`) or status/generation guard.

Considered:

| Option | Verdict |
|---|---|
| Interactive `Tx` object with repository handles bound to it | Rejected: duplicates every repository trait, holds connections across `.await` in service code, hard to make backend-neutral and dyn-compatible |
| `run(|tx| async { .. })` closure | Rejected: async closures over `dyn` traits are not ergonomic on stable Rust and invite long-held transactions |
| **Write batch (chosen)** | Services *read* through normal repositories, decide, then submit one batch. Transactions stay short (no I/O between first and last write), conflicts are explicit (`Conflict` means "re-read and decide again"), and backends map it directly: SQLite `BEGIN IMMEDIATE .. COMMIT`; Postgres a transaction; memory validate-and-apply under one lock on a state clone |

Operations that are already atomic on their own do not need a batch and are separate port
methods with the same guarantee: `SessionRepo::create`/`update`/`delete` (state **plus** events),
`TurnRepo::acquire_turn_lease`, `ApprovalRepo::decide`, `RuntimeRepo::bump_generation`,
`EventStore::append`.

### 3. Event append owns sequences, fencing and idempotency

`EventStore::append` allocates gapless per-session sequences, validates the writer's
`FencingToken` against the session lease **inside the same atomic step**, supports
`expected_last_sequence`, an `idempotency_key` and event-id de-duplication, and rejects
`TelemetryOnly` event types. `Session::last_event_sequence` is owned by the event store;
`SessionRepo::update` ignores a caller-supplied value, so a stale copy cannot rewind it.
Reads never skip history: a cursor below the retained floor fails with the cursor-expired error
(`PortError::Conflict` on entity `event_cursor`, see `is_cursor_expired`), a cursor ahead of the
head with `Constraint`; both map to the `cursor_expired` / `cursor_invalid` wire errors.

### 4. Transactional outbox

Every appended event is enqueued in the `OutboxStore` in the same atomic step as the event
(`OutboxEntry { id, event, attempts }`, commit order). A relay (owned by a later crate with an
explicit lifecycle: nothing here spawns tasks) calls `fetch_undelivered`, delivers to live
subscribers or external sinks, then `mark_delivered`. Delivery is at-least-once; consumers
de-duplicate by `(session_id, sequence)` (ADR 0003). The outbox is **not** a second source of
truth: the event table remains the log, so ADR 0003's rejection of "outbox instead of event
table" still holds; the outbox is only the durable record of *what still needs fanning out*, which
removes the window where a crash between commit and broadcast silently loses a notification, and
guarantees nothing is broadcast that is not committed.

### 5. Contract tests are part of the port

`craft_application::contract` (feature `contract-tests`) provides generic suites taking a factory
`Fn(Arc<ManualClock>) -> Future<Output = Fixture>`: event store (32 concurrent appenders, no
duplicates, idempotent re-append, fenced stale writers, cursor/expired semantics, retention,
outbox, unit-of-work atomicity), sessions (optimistic concurrency, filters, pagination,
hierarchy), turns (one active lease, duplicate protection), approvals (atomic decide, expiry never
approves), idempotency keys. The in-memory backend (`memory` feature) passes them here;
`craft-storage` must pass the same suites against SQLite, which is how "services tested on memory
behave the same on a database" is enforced rather than hoped for.

## Consequences

* Positive: one failure vocabulary, one atomicity story, backend-neutral services and tests.
* Positive: the same suites bind every backend; regressions in concurrency semantics show up as
  contract failures in the crate that introduced them.
* Negative: the batch cannot read within the transaction; read-modify-write logic uses revisions
  and retries. This is deliberate (short transactions) but services must implement the retry loop.
* Negative: the in-memory unit of work clones the state per commit (fine for tests, not for
  production); production backends must not copy that strategy.
* Negative: `PortError::Conflict` carries both revision conflicts and cursor expiry; the latter is
  distinguished by entity name. Acceptable for a closed set of kinds; if more special cases appear
  they should become variants.

## Open points

* `craft-permissions` defines its own small `ApprovalSink` (ADR 0007) so it need not depend on this
  crate; the `ApprovalSink` here is the control-plane-side shape an adapter delegates to. The two
  names should be reconciled when the permissions crate lands (either re-export or rename).
* Postgres-specific concerns (advisory locks for sequence allocation, `LISTEN/NOTIFY` as outbox
  wake-up) are left to `craft-storage`; nothing in the port blocks them.
