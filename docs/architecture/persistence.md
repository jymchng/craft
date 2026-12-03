# Persistence (`craft-storage`)

Status: implemented for SQLite. PostgreSQL is a second adapter against the same ports and contract
suites and is **not** implemented yet. Related: ADR 0006 (SQLite via SQLx), ADR 0011 (ports,
write batch, outbox), ADR 0012 (schema conventions), `docs/operations/backups.md`.

`craft-storage` implements every persistence port of `craft-application` with one cheap-to-clone
type, `SqliteStore`. Nothing in the port-facing API is SQLite-specific: services hold
`Arc<dyn Port>` and only the composition root names the adapter.

## Schema overview

Migrations live in `crates/craft-storage/migrations/` (forward-only, checksummed by SQLx,
tracked in `_sqlx_migrations`, exposed as the `schema_migrations` view). Version 1 creates every
table of PRD 01 section 20.2 plus the tables the ports need (`leases`, `executions`,
`provider_invocations`, `replay_manifests`, `redactions`, `outbox`, `idempotency_keys`,
`retention`, `event_streams`, `events_archive`, `event_batches`, `session_tags`). Version 10
(`0010_background_work.sql`) adds `background_tasks` and `background_notices` for
`BackgroundStore` (see "Background work" below and "Migrations" for why it is 10 and not 2).

Version 2 (`0002_api_tokens.sql`, additive) adds `api_tokens`: the durable records of
`ApiTokenRepo`. A row holds the public id (`tok_...`), the user, name, scopes (JSON array),
source (`api` or `config` with the configuration path in `source_ref`, unique among `config`
rows), a random per-row `salt` (16 to 64 bytes) and `digest` (`SHA-256(salt || secret)`, 32
bytes, computed by `craft-server`), `created_at`, `expires_at`, `revoked_at`, `last_used_at`.
**No row ever holds a token or a secret.** Indexes: `(user_id, created_at, id)` for listing, and
the partial unique index on `source_ref`. Revocation keeps the row (audit); `record_use` only
moves `last_used_at` forward.

Version 3 (`0003_spans.sql`) adds the local trace store `spans` (PRD 04 6.2): one row per
span, identity `(trace_id, span_id)` as canonical lowercase hex, typed columns for the trace,
parent, session and start time, the `SpanRecord` in `doc`. It only adds a table and indexes, so
it is independent of version 2 (API tokens) and applies on top of either (a database at
`{1, 3}` receives `2` on the next read-write open). `SpanStore::record`
is an upsert that merges with the stored row (`SpanRecord::merged_with`: earliest start, an
end is never lost, an error status is sticky) in one write transaction. Listings are keyset
paginated on `(started_at, span_id)`. `ReplayStore::list_by_status` (the replay reconciler's
input) uses the existing `replay_manifests` columns. `ExecutionRepo::create` accepts a parent
execution in another session only for replay/branch executions carrying a `replay_id`
(`Execution::for_replay`, ADR 0019).

**Durability classes at the event log.** `EventStore::append` (and every `UnitOfWork` batch that
appends) accepts `Durable` and unknown event types only: a batch containing a `TelemetryOnly`
(`runtime.heartbeat`) or an `EphemeralStream` type (`item.delta`, `tool.execution.output`,
`process.output`, `agent.progress`) is refused as a whole with the typed `Constraint` error built
by `craft_application::ports::not_appendable` (`is_not_appendable`), and nothing is written.
Ephemeral updates are delivered live only (ADR 0015). Databases written before that rule may
hold sequenced `item.delta` rows (`ephemeral = 1`): they stay readable and replay unchanged, and
`EventFilter::exclude_ephemeral` still skips them; no migration rewrites history.

Version 4 (`0004_file_snapshots.sql`, ADR 0021) adds `file_snapshots`, `file_snapshot_caveats`
and `file_rewinds` for checkpoints and rewind. It is purely additive and independent of versions
2 and 3; SQLx applies every missing version in order. Pre-image bytes are not stored in SQLite but as content-addressed
blobs under `<data>/snapshots/blobs` (see `docs/architecture/checkpoints-and-rewind.md`).

Agent and session messaging (ADR 0023) needs **no schema change**: a message is an `items` row
of kind `message` (the `kind` column has no check constraint and the payload lives in `doc`),
and pending `notify_when_idle` subscriptions are the `idle_watches` field of the session
document (`sessions.doc`, serde-defaulted, omitted when empty). Rows written before the field
existed read as "no watches"; an older binary rewriting a session drops pending watches (they
are one-shot notices, not user data).

Version 22 (`0022_instruction_activations.sql`, WP12 T2) adds `instruction_activations`: the
durable on-demand activations of a session (a nested `CLAUDE.md` or a path-scoped rule that
became active when the agent touched a file under it), unique per `(session_id, path)` so a
replayed activation is a no-op. Purely additive; numbers 20 to 22 are reserved by WP12
(`0020_memory`, `0021_memory_search`). Instruction files themselves are never stored: they are
re-read from the workspace on every request (see `docs/architecture/memory.md`).

Version 20 (`0020_memory.sql`, WP12, `docs/architecture/memory.md`) adds agentic memory. It is
purely additive and independent of every earlier version (versions 10 and 11 are background work and
the agent hub, 22 is instruction activations; the runner applies missing versions by number). Tables, all `STRICT`:

| Table | Holds | Notes |
|---|---|---|
| `memory_entries` | current state of each entry: typed `scope_kind`, `scope_id`, `name`, `memory_type`, `status`, `revision`, `change_seq`, timestamps, and the JSON `doc` (authoritative) | partial unique index `(scope_kind, scope_id, name) WHERE status = 'active'`: one active entry per name and scope, tombstones free the name |
| `memory_revisions` | one row per revision, `PRIMARY KEY (memory_id, revision)`, full content in `doc`, `content_sha256`, `change_seq` (unique), actor and session/turn/tool ids | append-only: a trigger rejects `UPDATE`; only an owner-level purge (later task) may delete |
| `memory_links` | links of the **current** revision, for backlink queries (`to_name` index) | replaced on every revision; each revision's own links stay in its `doc` |
| `memory_claims` | path and symbol claims of every revision with the latest check (`last_checked_at`, `last_result`) | a check updates only the rows of the revision it checked |
| `memory_changes` | the global change feed: `change_seq` primary key, entry, revision, kind, scope, name, time; never a body | indexed by `(scope_kind, scope_id, change_seq)` for scope-filtered reads |
| `memory_feed` | one row: `head_seq` (highest sequence ever assigned, never reused) and `floor_seq` (highest pruned sequence) | sequences are allocated from `head_seq` inside the write transaction |

Every memory write is one `BEGIN IMMEDIATE` transaction: preconditions (expected revision,
status, active-name uniqueness), the entry row, the revision row, derived link and claim rows, the
change row and the new head commit together. **Change-feed retention**: `prune_changes(through)`
deletes feed rows up to `through` (clamped to the head) and raises the floor; revisions are never
touched, so history and replay (`list_as_of`) are unaffected. **Floor semantics**: a cursor
`since` is valid when `floor <= since <= head`; below the floor the reader gets a typed resync
(`cursor_expired`), above the head a typed resync (`cursor_invalid`), each naming `resync_from` =
the head; never an empty page that would skip changes. No pruning job exists yet: the feed grows
by one small row per memory write until a retention workflow calls `prune_changes`.

```mermaid
```mermaid
erDiagram
    projects ||--o{ workspaces : "FK"
    sessions ||--o{ turns : "FK cascade"
    sessions ||--o{ items : "FK cascade"
    turns ||--o{ items : "FK cascade, deferred"
    sessions ||--o{ executions : "FK cascade"
    sessions ||--o{ attachments : "FK cascade"
    sessions ||--o{ session_tags : "FK cascade"
    sessions |o--o{ sessions : "parent FK restrict"
    executions |o--o{ executions : "parent FK cascade"
    approval_requests ||--o{ approval_decisions : "FK cascade"
    sessions ||..o{ events : "soft (log outlives session)"
    sessions ||..o| event_streams : "soft: sequence head"
    events ||--o| outbox : "(session_id, sequence)"
    sessions ||..o{ approval_requests : soft
    sessions ||..o| leases : "soft: fencing authority"
    sessions ||..o{ runtimes : soft
    sessions ||..o{ tool_executions : soft
    sessions ||..o{ provider_invocations : soft
    executions ||..o{ provider_invocations : soft
    sessions ||..o{ background_tasks : soft
    sessions ||..o{ background_notices : "soft: wake-up outbox"

    sessions {
        blob id PK
        blob project_id
        text status
        int updated_at
        int last_event_sequence "mirror of event_streams.head"
        int revision
        text doc
    }
    turns {
        blob id PK
        blob session_id FK
        int ordinal "UNIQUE per session"
        text status "one executing per session"
        text idempotency_key "UNIQUE per session"
        int revision
    }
    items {
        blob id PK
        blob session_id FK
        blob turn_id FK
        int ordinal "UNIQUE per session"
        text kind
        text status
    }
    event_streams {
        blob session_id PK
        int head_sequence
        int archived_through
    }
    events {
        blob session_id PK
        int sequence PK
        blob event_id UK
        text event_type
        int schema_version
        text payload
    }
    outbox {
        int id PK
        blob session_id
        int sequence
        int delivered_at
    }
    leases {
        blob session_id PK
        blob runtime_id
        int generation
        blob worker_id
        int expires_at
    }
    approval_requests {
        blob id PK
        text status
        int expires_at
    }
```

Soft references (drawn dotted) are intentional; the reasons are in ADR 0012 section 4.

### Row shape

Aggregates are one row: `id` (16-byte UUID blob), `revision`, a few **projection columns**
derived from the entity inside the writing transaction (for constraints, joins and indexes) and
the serde JSON of the entity in `doc` (bounded, 4 MiB by default). Large payloads (provider
bodies, tool output, file contents) are never stored in a row: they are artifacts and rows hold
`ArtifactRef`s. One bounded exception: the file references of a user message
(`UserMessage::file_references`) keep the content captured at submit time in the item's `doc`,
at most 256 KiB per message, so the model view stays deterministic. New optional entity fields
(`ProviderInvocation::context`, `UsageRecord::price_source`, `StatusUpdatePayload::phase`, the
typed compaction item payloads) live in `doc` with serde defaults and need no migration. The `events` table has no `doc`; the envelope is columns and only `payload` is
JSON.

### Indexes and why they exist

Every index below serves a named query; there are no speculative ones (PRD 04 9.5 asks for
"avoid excessive indexes"). `EXPLAIN QUERY PLAN` assertions for the hot queries run on a seeded
50k-event / 5k-item session (`tests/plans.rs`).

| Index | Serves |
|---|---|
| `events` PK `(session_id, sequence)` | event range reads, cursor resume, `get(session, seq)`, sequence uniqueness |
| `ux_events_event_id` | idempotent re-append by `event_id`, `get_by_id` |
| `idx_events_type (session_id, event_type, sequence)` | `read_by_type`, type-filtered reads (event type) |
| `idx_events_turn (session_id, turn_id, sequence)` partial | `read_by_turn` (turn id) |
| `idx_events_execution (execution_id, sequence)` partial | debugging one execution across sessions (execution id) |
| `idx_events_item (session_id, item_id, sequence)` partial | events of one message (message sequence) |
| `idx_events_trace (trace_id)` partial | trace correlation (trace id) |
| `idx_events_recorded (recorded_at)` | time-window debugging (timestamp); monotonic, cheap to maintain |
| `idx_outbox_pending (id)` partial `delivered_at IS NULL` | the relay's "oldest undelivered" fetch |
| `ux_turns_one_active (session_id)` partial on the executing statuses | **one active turn per session** and `active_turn` |
| `turns` UNIQUE `(session_id, ordinal)`, `(session_id, idempotency_key)` | duplicate-turn protection |
| `items` UNIQUE `(session_id, ordinal)`; `idx_items_turn`, `idx_items_execution` | transcript paging (message sequence), `list_by_turn`, execution filter |
| `idx_sessions_activity / _created / _project / _workspace / _status / _parent` | the listing sort keys with their common filters, hierarchy queries |
| `ux_runtimes_one_live (session_id)` partial | at most one non-terminal runtime per session |
| `idx_runtimes_stalled`, `idx_workers_stale`, `idx_leases_expiry` | recovery sweeps (stalled runtimes, stale workers, expired leases) |
| `ux_attachments_connected (session_id, client_id)` partial | one connected attachment per `(session, client)` |
| `provider_invocations` UNIQUE `(root_invocation_id, attempt)`; `_execution`, `_turn`, `_incomplete`, `_trace` | one row per attempt, the debugging views by execution/turn/trace/status |
| `tool_executions` `_turn`, `_execution`, `_incomplete`, `_agent`, `_trace` | tool invocation id (PK), turn, execution, agent, trace, status |
| `idx_approvals_session`, `idx_approvals_pending (expires_at)` partial | listings and the expiry sweep |
| `ux_usage_invocation` partial | recording one provider attempt twice stores it once |
| `idx_idempotency_expiry`, others | TTL purge, tenancy lookups |
| `idx_bg_tasks_session (session_id, created_at, seq)`; `idx_bg_tasks_running` partial `status = 'running'`; `ux_bg_tasks_tool_execution` partial | `list_tasks`; `list_running` / `count_running` and the restart sweep; `find_by_tool_execution` (one task per tool call) |
| `idx_bg_notices_open (session_id, created_at, id)` partial on `pending`/`claimed`; `idx_bg_notices_batch`; `idx_bg_notices_created`; `idx_bg_notices_delivered` partial | `pending_notices`, `sessions_with_pending_notices`; `mark_delivered`; the notice and wake rate limits |

Not indexed on purpose: sorting sessions by name (small result sets, sorted by the keyset scan),
`events.recorded_at` per session (sequence order is time order), free-text title search (a
`LIKE` over the filtered set; full-text search is a later feature).

## Transaction boundaries

| Operation | Transaction |
|---|---|
| `EventStore::append` | validate, fence, replay-check, head check, allocate, insert events + outbox, mirror head: **one** `BEGIN IMMEDIATE` |
| `SessionRepo::create/update/delete` | session row + tags + events (+ cascade on delete): one transaction |
| `UnitOfWork::commit(WriteBatch)` | every op of the batch in order, one transaction; first failure rolls back **everything** (AC-022) |
| `TurnRepo::acquire_turn_lease` | fencing check, turn state check, other-executing check, turn update, session `current_turn_id`: one transaction |
| `ApprovalRepo::decide` | read, domain `decide`, store, decisions mirror: one transaction |
| `RuntimeRepo::bump_generation`, `WorkerRepo::reserve_slot`, `AttachmentRepo::acknowledge`, ... | read-modify-write in one transaction |
| Reads | single statements on pooled `query_only` connections; multi-statement reads (cursor check + range, transcript pages) in a deferred read transaction (one WAL snapshot) |

| `BackgroundStore::update_task` | read, compare stored status with `expected` (and freeze terminal records), update: one transaction |
| `BackgroundStore::add_notice` / `claim_notices` / `mark_delivered` / `drop_notices` | one idempotent `INSERT .. ON CONFLICT (id) DO NOTHING` or conditional `UPDATE .. WHERE state = ..` per call (chunked `IN` lists inside one transaction) |

No transaction spans an unrelated `.await`; no I/O other than SQLite happens between `BEGIN` and
`COMMIT`.

## Background work

`BackgroundStore` (WP5) keeps two typed tables, written outside any `WriteBatch`:

* `background_tasks`: one row per background process, keyed by `process_id` (UNIQUE) with an
  explicit `seq INTEGER PRIMARY KEY AUTOINCREMENT` creation counter. "Oldest first" is
  `(created_at, seq)`; an implicit rowid is not used because `VACUUM` may renumber it.
  `update_task` is a compare-and-set on the stored `status` inside one `BEGIN IMMEDIATE`
  transaction: `Conflict` when the stored status differs from `expected`; a terminal stored row
  may only be "rewritten" with an identical value (a no-op, so retries converge); changing the
  session is a `Constraint` error. A tool call maps to at most one task (partial unique index).
* `background_notices`: the outbox of wake-up turns, keyed by the deterministic notice id
  (`exit:<process>`, `mon:<process>:<n>`, ...). `add_notice` is `INSERT .. ON CONFLICT (id) DO
  NOTHING` and reports whether it inserted. States move `pending -> claimed (batch_id) ->
  delivered (turn, time)` or to `dropped`, each by a conditional `UPDATE` that only touches rows
  still in the source state, so a repeated claim or delivery changes nothing. Open notices are
  ordered by `(created_at, id)` (byte order of the id).
* `settle_task` runs the `update_task` compare-and-set and the notice insert in the **same**
  `BEGIN IMMEDIATE` transaction: a lost compare-and-set or an invalid notice rolls both back,
  so a task never ends without the notice that wakes its session.

Rows have no `doc`/`revision`: both records are defined field by field by the port and every
field is queried or compared. Text fields are bounded by `max_document_bytes`. References to
sessions, processes and tool calls are soft (ADR 0012 section 4), like `processes`.

## Sequence allocation

```sql
-- inside the append transaction (one writer, BEGIN IMMEDIATE)
INSERT INTO event_streams (session_id, head_sequence, archived_through, updated_at)
VALUES (?1, ?2, 0, ?3)
ON CONFLICT (session_id) DO UPDATE SET head_sequence = head_sequence + ?2, updated_at = ?3
RETURNING head_sequence;          -- last = RETURNING, first = last - n + 1
```

The batch gets the contiguous range `[first, last]`. The counter row, the event rows, the outbox
rows and `sessions.last_event_sequence` commit or roll back together, so a failure consumes no
sequence number (no gaps) and two appenders can never receive the same number: the single writer
connection serialises them in-process and `BEGIN IMMEDIATE` serialises other processes. The
primary key `(session_id, sequence)` is the backstop.

`expected_last_sequence`, idempotency keys (`event_batches`) and event-id de-duplication are
checked **inside** the same transaction before allocation. Fencing is checked there too: the
lease row and the runtime's current generation are read in the writing transaction, so a stale
worker cannot pass the check and then lose a race.

`recorded_at` is assigned from the injected `Clock`; `occurred_at` is preserved from the producer.

## Cursors and archival

* `earliest_available = archived_through + 1`, `head = event_streams.head_sequence`.
* A cursor below `earliest_available - 1` fails with the `cursor_expired` error, a cursor above
  the head with `cursor_invalid`, exactly like the in-memory backend (shared contract tests).
* `archive_range` / `sweep_retention` **move** rows to `events_archive` (sequences unchanged) and
  record the action in `retention` in the same transaction. `get_by_id` and range reads look
  only at the hot tier; idempotent replay, the outbox and transcript anchoring also see the
  archive, so an event archived before it was delivered is still delivered.

## Transactional outbox

`outbox(id AUTOINCREMENT, session_id, sequence, attempts, delivered_at)`. Rows are inserted in the
same transaction as their events (a rejected or rolled-back append leaves none) and reference the
event by `(session_id, sequence)`. `fetch_undelivered` joins the hot and archive tiers in commit
order; `mark_delivered` sets `delivered_at` (idempotent: unknown or already delivered ids are
ignored); `record_attempt` bumps `attempts`. Delivery is at-least-once; consumers de-duplicate by
`(session_id, sequence)`. `purge_delivered_outbox(before)` is housekeeping for the relay.

## Concurrency model

* One **writer** connection (pool of one, `acquire_timeout` 30 s by default), `BEGIN IMMEDIATE`
  for every write, WAL mode, `synchronous=NORMAL` (configurable `FULL`), `foreign_keys=ON`,
  `busy_timeout` 5 s, `secure_delete=FAST`, `journal_size_limit` 64 MiB.
* A bounded **read pool** (4 by default) of `query_only` connections; WAL readers do not block the
  writer and vice versa.
* In-memory databases use a single connection for both roles (private memory databases cannot be
  shared).
* A writer that waits longer than `acquire_timeout` fails with `PortError::Unavailable`; a held
  database lock beyond `busy_timeout` (another process) also maps to `Unavailable`. Callers retry
  with back-off (`PortError::is_transient`).
* If the database cannot be written (read-only open, quota via `max_database_bytes`, disk full,
  I/O error) the error is `Unavailable`; nothing partial is committed.
* Every write is a single short transaction. Group commit is not needed at the measured rates
  (see benchmarks); it can be added behind `append` without changing the port.

## Retention and redaction

* Events: `archive_range` / `sweep_retention` (prefix only, so sequences stay gapless for
  readers). Both write a `retention` row; nothing is dropped silently. Checkpoints, process
  output and archived sessions are retained until a retention workflow deletes them through their
  ports (`CheckpointStore::delete`, `SessionRepo::delete` with its tombstone event).
* Redaction (`ItemRepo::redact`, `RedactionStore::append`): an append-only row in `redactions`
  (triggers reject UPDATE/DELETE) plus an in-place scrub in the same transaction: item content
  cleared (`Item::redact`), event payload replaced by `{"redacted":true}` with the envelope kept,
  tool input and artifact references cleared, provider raw-payload references cleared. The
  record is the audit trail. `secure_delete=FAST` zeroes freed pages; the WAL and older backups
  can still hold the previous bytes until checkpointed/rotated (`docs/operations/backups.md`).

## Migrations

`SqliteStore::open` applies pending migrations under SQLx's checks: each migration runs in its
own transaction (an interrupted migration leaves the previous complete version and a retry
works), applied checksums are verified (a modified migration is refused), and a database with a
migration this build does not know (a newer database) is refused. Pending migrations are decided **per version**, not as "everything above the highest applied": migrations developed on parallel branches may land with a lower number than one already applied (a database at `{1, 3}` still receives `2`), SQLx applies every missing version in ascending order, the pre-migration backup is taken whenever any version is missing, and a read-only open refuses a database with a missing version. Before applying migrations to
an existing database the adapter writes `<db>.pre-migration-v<N>.bak`. Rollback is by restore;
down-migrations are not promised. Tests: fresh database, upgrade from a frozen version-1 schema
with rows, checksum tampering, interrupted migration, newer database, a lower-numbered migration
shipped after a higher one.

Versions may have holes and may land out of order: `0002`..`0010` are reserved for parallel
branches and `0011_hub` shipped first. The runner applies **every embedded version that is not
recorded**, in ascending order (not only versions above the highest applied one); the read-only
open reports a missing lower version; the backup is then named
`<db>.pre-migration-v<applied>-m<first pending>.bak` so it never collides with an older one.
Test: `a_lower_numbered_migration_is_applied_after_a_higher_one`.

### `0011_hub` (agent hub, ADR 0022)

Additive: `hub_feed` (store-wide `feed_sequence AUTOINCREMENT`, unique `(session_id,
event_sequence)`), `hub_session_state` (projection guard, status sequence, activity line, usage
aggregate), `hub_seen` (per-principal monotonic seen markers, `WITHOUT ROWID`),
`hub_preferences` (per-principal JSON document with a revision) and
`idx_approvals_status_created` for cross-session approval listings. Existing sessions get a
`hub_session_state` row with usage backfilled from their retained `turn.completed` events and the
projection guard at their head (the relay never counts those turns again); their status sequence
stays `NULL`, so an upgrade flags no old session for attention. Tests: fresh database has the hub
tables; upgrade of a version-1 database with rows backfills usage; the `HubStateStore` contract
runs on file and in-memory databases.

| Version | File | Adds |
|---|---|---|
| 1 | `0001_initial.sql` | every PRD 01 20.2 table and the port tables |
| 2 | `0002_api_tokens.sql` | `api_tokens` |
| 3 | `0003_spans.sql` | `spans` |
| 4 | `0004_file_snapshots.sql` | `file_snapshots`, `file_snapshot_caveats`, `file_rewinds` (ADR 0021) |
| 10 | `0010_background_work.sql` | `background_tasks`, `background_notices` (`BackgroundStore`, ADR 0024) |
| 11 | `0011_hub.sql` | `hub_feed`, `hub_session_state`, `hub_seen`, `hub_preferences` (ADR 0022) |

`latest_schema_version()` and `HealthReport::schema_version` are the maximum version, an
informational number; completeness is the per-version set check above.

## SQLite-specific constructs and their PostgreSQL equivalents

| SQLite construct | Where | PostgreSQL |
|---|---|---|
| `STRICT` tables | all tables | not needed (typed) |
| `BLOB` ids with `length(id) = 16` | all id columns | `uuid` (or `bytea`) |
| `INTEGER` nanosecond timestamps | all time columns | `bigint` or `timestamptz` |
| `INTEGER PRIMARY KEY AUTOINCREMENT` | `outbox`, `retention`, `redactions`, `usage_records`, `background_tasks.seq` | `bigint GENERATED ALWAYS AS IDENTITY` |
| `TEXT` JSON documents | `doc`, `payload`, `value` | `jsonb` |
| `BEGIN IMMEDIATE` + single writer | every write | `BEGIN` + row locks / advisory lock per session for allocation (`INSERT .. ON CONFLICT .. RETURNING` already row-locks `event_streams`) |
| `PRAGMA` configuration | `store.rs` | server settings |
| `RAISE(ABORT, ..)` triggers | `redactions` append-only | `BEFORE UPDATE/DELETE` trigger function or revoked privileges |
| `VACUUM INTO` | backups | `pg_dump` / physical backup |
| `length()` | CHECK constraints | `octet_length()` |
| `INSERT ... ON CONFLICT DO UPDATE ... RETURNING` | sequence allocation, upserts | identical syntax |
| Partial indexes, `ESCAPE` in `LIKE`, row-value comparison | indexes, listing | identical |
| `ROW_NUMBER() OVER (PARTITION BY ..)` | `sessions_with_pending_notices` | identical |
| `ORDER BY (col IS NULL), col DESC` for NULLS LAST | checkpoints/snapshots | `NULLS LAST` |

`LISTEN/NOTIFY` is the natural wake-up for the outbox relay on PostgreSQL (ADR 0011).

## Benchmarks

`cargo bench -p craft-storage` (criterion, file database in a temp dir, WAL,
`synchronous=NORMAL`, release profile). Numbers below were measured on the machine described in
the table and are a baseline for regressions, not a promise; the load average of the host was
high while measuring (shared build machine), so treat them as upper bounds.

**Machine.** Intel Core (Broadwell, no TSX) virtual machine, 8 vCPUs, 23 GiB RAM, Linux
7.0.0-38, database on the root ext4 volume of `/dev/sda1` (not tmpfs; `TMPDIR` pointed at it),
bundled SQLite from SQLx 0.9.1 / libsqlite3-sys 0.40, release profile. The host was shared with
other builds: load average was 16-37 on 8 CPUs during the final run, so every figure below is an
**upper bound with large variance** (criterion reported confidence intervals wider than the
mean for several benchmarks). Re-measure on a quiet machine before using the numbers for
capacity planning.

Mean time per operation (criterion, 30 samples each, `cargo bench -p craft-storage --bench
storage`); the "first run" column was taken before the outbox fetch fix described below and on a
slightly different host load, and is kept to show the spread:

| Benchmark | Final run | First run | PRD 01 26.2 target |
|---|---|---|---|
| `event_append_single` (1 event, 1 transaction) | 2.0 ms | 10.5 ms | event persistence < 50 ms |
| `event_append_batch_50` (50 events, 1 transaction) | 15.0 ms | 20.0 ms | event persistence < 50 ms |
| `event_range_read_100_of_20k` (100 events, middle of a 20k-event session) | 16.8 ms | 22.7 ms | metadata retrieval < 100 ms |
| `outbox_fetch_100` (oldest 100 of 20k+ undelivered, with their events) | 41.2 ms | 323.6 ms (O(pending) query, fixed) | n/a |
| `session_create` (row + 2 tags + `session.created` event, 1 transaction) | 16.3 ms | 10.9 ms | session create < 200 ms |
| `session_list_page_50` (project filter, newest activity first) | 5.7 ms | 5.0 ms | metadata retrieval < 100 ms |
| `session_get` | 1.1 ms | 1.2 ms | metadata retrieval < 100 ms |
| `transcript_page_latest_50_of_5k` | 0.6 ms | 6.6 ms | metadata retrieval < 100 ms |
| `event_append_16_concurrent` (16 tasks, 1 event each, same session; per round) | 15.6 ms | 233 ms | event persistence < 50 ms |

Reading the table:

* Every operation measured is within the PRD targets even on a loaded machine, with a wide
  margin for the single-statement metadata reads. The single writer serialises the 16 concurrent
  appenders at roughly the cost of 16 sequential transactions (about 1 ms each when the host is
  not saturated).
* The first outbox figure exposed a real defect: the original query joined **every** pending
  outbox row to its event before applying `LIMIT`, so the cost grew with the backlog. The query
  now takes the oldest `limit` pending ids from `idx_outbox_pending` first and joins only those
  (O(limit)); the backlog size no longer matters.
* `event_range_read` is dominated by decoding 100 events (the envelope is rebuilt from columns
  and parsed by the domain's serde implementation, including payload upcasting). If replay
  throughput becomes a bottleneck, decode directly from columns instead of through
  `serde_json::Value`; no schema change is needed.
* The numbers are for `synchronous=NORMAL` (WAL). `Synchronous::Full` adds one `fsync` per commit.

The `EXPLAIN QUERY PLAN` assertions (`tests/plans.rs`) additionally run the same hot queries on a
seeded 50k-event / 5k-item single session and assert index searches without scans or temporary
sort B-trees.

## Known limitations

* Single writer: write throughput is bounded by one connection's transaction rate. At the
  measured numbers this is orders of magnitude above the platform's event rate; the escape hatch
  is batching in the caller (`append` takes a batch) and PostgreSQL for hosted multi-worker
  deployments.
* Soft references mean dangling `project_id`/`workspace_id`/`owner_id` are possible; services
  validate them.
* Timestamps are limited to 1677..2262.
* `ArtifactStore` (blob bytes) is not implemented here; `craft-artifacts` owns it.

## Tests

| File | What it proves |
|---|---|
| `tests/contract.rs` | the `craft-application` contract suites (event store, including the rejection of ephemeral and telemetry-only types; sessions, turns, approvals, idempotency, API tokens; `run_all` and each suite; and the separate `BackgroundStore` suite) on a temp-file and an in-memory database |
| `tests/parity.rs` | differential tests: tenancy, runtimes, workers, leases, clients, attachments, executions, provider invocations, tools, processes, policies, delegations, items, transcript anchors, usage, configuration, checkpoints, snapshots, replays give the same observable results on `MemoryStore` and `SqliteStore` |
| `tests/migrations.rs` | fresh database has every table; upgrade from the frozen version-1 schema (`tests/fixtures/v0`) preserves rows and writes the pre-migration backup, both with a synthetic version 2 and with the real `0002_api_tokens`; upgrade of a version-1 database with rows to the full embedded set, whose background tables are then usable; API token records survive a restart and malformed digests or a duplicate configuration reference are refused; checksum tampering; interrupted migration; newer-than-binary database; a lower-numbered migration shipped after a higher one is applied (`{1, 3}` to `{1, 2, 3}`, read-only pending check, backup); frozen baseline equals the embedded migration |
| `tests/storage.rs` | historical ephemeral rows stay readable after appends of their type are refused; restart persistence (graceful and not), rollback atomicity under injected failure (failing precondition, trigger-injected SQL error), 64-appender stress, 32-way turn-lease / approval / idempotency races, recovery-generation and worker-slot races, readers vs writer, read-only and quota ("disk full") behaviour, corruption detection, backup, opaque future events, archive + dedupe + outbox, redaction, streaming snapshots, error hygiene, id encoding, session delete cascade |
| `tests/file_snapshots.rs` | migration 0004: the `FileSnapshotRepo` on a fresh database (first pre-image wins, post-images, idempotent caveats, pruning and blob references, rewind records), persistence across a reopen, upgrade from the frozen version-1 schema with rows kept |
| `tests/memory.rs` | migration 0020: the agentic-memory repository contract (`craft_application::contract::memory`: every scope kind, name uniqueness, revisions and `expected_revision`, tombstone and recreate, restore and undelete, links and backlinks, claim checks, change-feed order and paging, cursor below the floor and above the head, `list_as_of`, concurrent writers) on a temp-file and an in-memory database; fresh schema; restart persistence (sequences never reused); append-only revisions and the active-name index enforced by the schema; upgrade from the previous schema and from the frozen version-1 fixture with rows kept |
| `tests/instruction_activations.rs` | migration 0022: the `InstructionActivationRepo` on a fresh database (activation order, idempotent per session and path, sessions independent), the same scenario on the in-memory double, malformed rows refused by the schema, persistence across a reopen, upgrade from the frozen version-1 schema with rows kept and a backup taken |
| `tests/plans.rs` | `EXPLAIN QUERY PLAN` of the hot queries on 50k events / 5k items |
