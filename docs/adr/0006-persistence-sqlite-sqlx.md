# ADR 0006: Persistence with SQLite via SQLx behind ports

- Status: Proposed
- Date: 2026-12-01
- Related: ADR 0002, 0003; PRD 4.2, 20; AGENTS 3.3, 12; CLAUDE 11

## Context

Persistence must be transactional, migratable, queryable (by session, turn, type, sequence)
and safe under concurrent access. Local single-user deployments need zero setup; hosted
multi-worker deployments will need PostgreSQL (PRD 20.1). Reference points (Verified): Codex
keeps history in JSONL rollout files plus a SQLite metadata database behind a `ThreadStore` trait
and uses `sqlx` with SQLite in its workspace; OpenCode V1 used JSON files and moved to SQLite
(Drizzle) in V2 (Inferred from package layout).

## Decision

1. **SQLite first**, accessed through **SQLx** (`runtime-tokio`, `sqlite`, `migrate`), in
   `craft-storage`.
2. **Ports in `craft-application`, adapters in `craft-storage`**: repository and event-store
   traits are defined by the application's needs (`SessionRepository`, `EventStore`,
   `ApprovalRepository`, `LeaseRepository`, ...). Ports are not generic CRUD; they express
   operations whose atomicity matters (for example `append_events_and_update(session, ...)`,
   `acquire_turn_lease`, `resolve_approval`).
3. **Unit of work**: state change + event append are one SQL transaction owned by the
   storage adapter behind a port method (or a `Tx` abstraction scoped to one aggregate).
   Sequence allocation uses a per-session counter row updated in that transaction.
4. **Connection policy**: WAL mode, `foreign_keys=ON`, `busy_timeout`, `synchronous=NORMAL`
   (documented trade-off), one dedicated writer connection (serialised writes) and a pool of
   read connections. Writes from many sessions are batched through a group-commit writer.
5. **Migrations**: forward-only SQL files in `migrations/`, applied by `sqlx::migrate!` at
   startup under an exclusive lock, with a recorded schema version and an automatic pre-migration
   backup copy for SQLite. Each migration is tested on a fresh database and on a database at
   the previous version containing representative rows (CLAUDE 11). Rollback is by restore from
   backup; down-migrations are not promised.
6. **Queries are explicit SQL** (`sqlx::query`/`query_as`, runtime-checked) in the first
   iterations, to avoid a build-time database requirement; offline-checked macros can be adopted
   later if worthwhile. No ORM.
7. **Event table**: `events(session_id, sequence, event_id, event_type, schema_version,
   turn_id, runtime_id, runtime_generation, ts, correlation_id, causation_id, payload JSON)`
   with primary key `(session_id, sequence)`, index on `event_id` and `(session_id, event_type,
   sequence)`. Payload is a bounded JSON blob per event; never an unbounded document per session
   (AGENTS 12).
8. **IDs** are UUIDv7 stored as 16-byte blobs (text form at the edges) (ADR 0008).
9. **PostgreSQL later** is a second adapter implementing the same ports, run against the
   same adapter contract test suite. It is not a runtime-switchable feature inside the SQLite
   adapter because dialects differ (locking, upserts, sequence allocation, `LISTEN/NOTIFY`).
10. **Retention** is configurable per data class (events, process output, artifacts, checkpoints,
    archived sessions) and never silent: compaction writes markers (ADR 0003).
11. **Backup and restore** is a documented, tested procedure (`VACUUM INTO` or the SQLite
    backup API while the daemon is quiescent or via online backup).

## Consequences

- Positive: transactional integrity for state + events; single file to back up; no external
  service; a good fit for local use.
- Positive: ports keep application services testable with an in-memory fake that passes the same
  contract tests.
- Negative: single writer limits write throughput; mitigated by batching and by keeping bulky
  data (process output, artifacts) outside the event table. Needs benchmark validation (R2).
- Negative: SQLite on network filesystems is unsafe; documented as unsupported.
- Negative: runtime-checked queries can fail at runtime; mitigated by migration and repository
  integration tests on real SQLite.

## Alternatives considered

| Alternative | Why rejected |
|---|---|
| JSONL files per session (Codex-style history) | Two stores to reconcile (JSONL + SQLite metadata); weak transactionality across state and events |
| `rusqlite` with `spawn_blocking` | Viable, but SQLx gives async, migrations, and a Postgres path with the same API vocabulary |
| Diesel / SeaORM | ORM abstractions obscure SQL semantics (AGENTS 3.3, PRD 20.1) |
| `sqlx::Any` for dual SQLite/Postgres | Lowest-common-denominator SQL; hides critical differences |
| Embedded KV store (sled, redb, RocksDB) | Weaker ad-hoc querying and tooling; PRD requires relational queries and Postgres target |
| PostgreSQL only | Unacceptable setup cost for a local-first tool |
