# ADR 0012: SQLite schema conventions (addendum to ADR 0006)

- Status: Accepted
- Date: 2026-12-01
- Related: ADR 0002, 0003, 0006, 0011; PRD 01 §20; PRD 04 §9, §14.5;
  `crates/craft-storage/migrations/`

## Context

ADR 0006 chose SQLite via SQLx behind ports and fixed a few conventions (UUIDv7 ids as 16-byte
blobs, WAL, one writer, forward-only migrations). Implementing every port in `craft-storage`
required more decisions than the ADR names. This addendum records them, and the places where the
implementation deliberately differs from the letter of ADR 0006.

## Decisions

### 1. Identifiers: 16-byte blobs (ADR 0006 point 8, followed)

Every id column is `BLOB` with `CHECK (length(id) = 16)` holding the UUID bytes of the domain id
(`SessionId::as_uuid().as_bytes()`). The prefixed text form (`ses_...`) exists only at the
edges. UUIDv7 is time-ordered, so B-tree inserts are append-friendly. In the `sqlite3` shell use
`hex(id)`; `docs/operations/backups.md` lists a helper view-free recipe.

### 2. Timestamps: `INTEGER` nanoseconds since the Unix epoch

Chosen over RFC 3339 text and microseconds: it round-trips `chrono` values exactly (the contract
suites compare whole `Event` values), sorts and ranges correctly, is compact, and maps to
`BIGINT` on PostgreSQL. Range 1677..2262; the adapter rejects values outside it with a
`Constraint` error instead of wrapping.

### 3. Document + projection columns

Aggregates are stored as one row: `id`, `revision`, typed *projection columns* and the serde JSON
of the entity in `doc`. Columns exist only for what SQL must see (uniqueness, foreign keys,
filters, sort keys, partial-index predicates) and are derived from the entity inside the writing
transaction (`Stored::cols`), so they cannot drift. `doc` is bounded (`max_document_bytes`,
default 4 MiB); larger content belongs in an artifact. The event table is the exception: it has
no `doc`; every envelope field is a column and `payload` is the only JSON.

Rejected: fully normalised columns for every entity field (hundreds of columns, a migration for
every domain change, no benefit because nothing queries them) and JSON-path indexes (SQLite-only).

### 4. Soft references

`FOREIGN KEY` is used inside the session aggregate (`turns`, `items`, `executions`,
`attachments`, `session_tags` -> `sessions`; `items.turn_id` -> `turns` *deferred*;
`workspaces` -> `projects`; `sessions.parent_session_id` -> `sessions` with `RESTRICT`;
`approval_decisions` -> `approval_requests`). It is **not** used for:

* `sessions` -> `projects`/`workspaces`/`users`: the in-memory backend services are tested
  against does not enforce it and the contract suites create sessions without registering their
  project; local-first use creates ad hoc sessions.
* `events`/`event_streams`/`event_batches`/`outbox` -> `sessions`: the log outlives the session
  row (ADR 0003: a delete appends a tombstone; history is removed only by retention).
* `leases`, `runtimes`, `approval_requests`, `tool_executions`, `provider_invocations`,
  `processes`, `usage_records` -> `sessions`: execution-plane records are fencing/audit data
  that may be written before the control plane's rows are visible. `SessionRepo::delete` removes
  them explicitly, as the in-memory backend does.

### 5. Event storage

* `event_streams(session_id, head_sequence, archived_through)` is the sequence authority.
  Allocation is `INSERT ... ON CONFLICT DO UPDATE SET head_sequence = head_sequence + n
  RETURNING head_sequence` inside the append transaction; the single writer and `BEGIN IMMEDIATE`
  serialise it. (ADR 0006 sketched a counter on the session row; a separate row keeps the log
  independent of the session row, see 4. `sessions.last_event_sequence` is a mirror.)
* `events` primary key `(session_id, sequence)`; unique `event_id`.
* Archival **moves** rows to `events_archive` (same columns) and records the action in
  `retention`; sequences never change; `archived_through + 1` is the earliest retained sequence.
* `ephemeral` and `item_id` are extracted at write time so filters and transcript anchoring need
  no JSON parsing.
* Redaction replaces `payload` by `{"redacted":true}` and sets `redaction_id`; the envelope
  stays so sequences remain gapless. The redactions table rejects UPDATE/DELETE by trigger.

### 6. Outbox

`outbox(id AUTOINCREMENT, session_id, sequence, attempts, delivered_at)` references the event by
`(session_id, sequence)` (no payload copy). Rows are inserted by the same statement batch that
inserts the events. Delivered rows are kept (`delivered_at`) until `purge_delivered_outbox`.

### 7. Migrations (deviation from ADR 0006 point 5 in mechanism only)

Migrations are forward-only SQL files in `migrations/`, applied by `sqlx::migrate::Migrator`
under `_sqlx_migrations` (version, checksum, success). They are embedded with `include_str!` in
an explicit list instead of the `sqlx::migrate!` macro: this avoids compiling the sqlx proc-macro
crate (and a second bundled SQLite build) and lets tests inject earlier or synthetic migration
sets through `SqliteStore::open_with_migrator`. A unit test fails when a file in `migrations/` is
not in the list. The PRD's `schema_migrations` is a view over `_sqlx_migrations`. Before
applying pending migrations to an existing file database the adapter copies it with
`VACUUM INTO <file>.pre-migration-v<N>.bak`. Each migration runs in its own transaction, so an
interrupted migration leaves the database at the last complete version.

### 8. SQLite-specific constructs (listed so a PostgreSQL adapter can translate them)

See `docs/architecture/persistence.md` for the table. In short: `STRICT` tables, `BLOB`,
`INTEGER PRIMARY KEY AUTOINCREMENT`, `length()`, row-value comparison in keyset pagination
(portable), partial indexes (portable), `RAISE(ABORT)` triggers, `VACUUM INTO`, `PRAGMA`s.

## Consequences

* Positive: every port-level guarantee is a transaction or a constraint, testable with the shared
  contract suites; no schema change is needed when a domain entity gains a field that no query
  uses.
* Negative: blobs are unreadable without `hex()`; documents duplicate a few column values; the
  soft references mean a dangling `project_id` is possible (services own that validation).
* Negative: timestamps beyond year 2262 are unsupported.
