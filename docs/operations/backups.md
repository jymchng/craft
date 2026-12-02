# Backups, restore and integrity checks (SQLite)

Scope: the SQLite database managed by `craft-storage` (ADR 0006, ADR 0012). Artifact blobs live
in `craft-artifacts` storage and are backed up separately (see
`docs/architecture/artifact-storage.md`); the database only holds their metadata and hashes.

## What to back up

| What | Where | Notes |
|---|---|---|
| The database | `<data dir>/craft.db` (`[database].path`) | Plus `craft.db-wal` / `craft.db-shm` while the daemon runs. **Never copy these three files with `cp` while the daemon is running.** |
| Artifact store | `<data dir>/artifacts/` | Content-addressed; copy any time (files are immutable). |
| Configuration | `<config dir>/` | Not secrets: credentials are referenced, never stored. |

SQLite on a network filesystem is unsupported (locking is unreliable).

## Online backup (recommended)

`SqliteStore::backup_to(dest)` runs `VACUUM INTO`, which writes a **consistent, defragmented,
single-file** copy of the database as of one read snapshot. It is safe while the daemon is running:
under WAL, readers and the writer are not blocked for the duration of the copy. `dest` must not
exist (the call refuses to overwrite a backup).

From a shell with the `sqlite3` CLI (same effect, works while the daemon runs):

```bash
sqlite3 /path/to/craft.db "VACUUM INTO '/backups/craft-$(date -u +%Y%m%dT%H%M%SZ).db'"
```

Recommended schedule: at least daily, plus before upgrades (the adapter already makes
`<db>.pre-migration-v<N>.bak` automatically before applying migrations to an existing database;
keep the newest one until the upgraded daemon has run for a while).

Encrypt backups at rest if the database may contain sensitive transcripts. Session content is
stored in clear text in the database file.

API tokens (schema version 2, table `api_tokens`) are stored as salted SHA-256 digests only: a
backup never contains a usable token. Restoring a backup restores the token **states** of that
moment: a token revoked after the backup was taken is active again after the restore. Revoke such
tokens again (`auth.token.list {"include_inactive": true}` shows what exists) or rotate the
configured `[server.auth] token`, which is re-imported from the configuration at every start.
Restoring a version 1 backup with a version 2 binary upgrades it on start (the table is created
empty: every minted token must be re-created).

## Restore

Restore is **offline**: stop the daemon first.

1. Stop the daemon (`craft daemon stop`, or the service manager).
2. Move the damaged database aside, including its sidecar files:
   `mv craft.db craft.db.damaged; rm -f craft.db-wal craft.db-shm`.
   (A stale `-wal` next to a restored file would be replayed onto it. Always remove it.)
3. Copy the backup to the database path: `cp /backups/craft-....db craft.db`.
4. Start the daemon. It opens the database, verifies the migration checksums and applies any
   pending migrations (making its own pre-migration backup first).
5. Run the integrity check (below) before accepting traffic.

Consequences to plan for:

* **Event cursors.** Clients that are ahead of the restored head get `cursor_invalid` (their
  cursor refers to events that no longer exist) and must resync from a snapshot. Sequence numbers
  after the restore reuse the numbers of the lost events; this is detectable because the cursor
  is above the head at the time of the restore (ADR 0003).
* **Leases and runtimes.** Execution leases are rows; restored leases are expired or stale and
  recovery re-issues them with a higher generation. Workers still running from before the
  restore are fenced out.
* **Outbox.** Rows delivered after the backup was taken are undelivered again in the restored
  database: consumers see some events twice (delivery is at-least-once and de-duplicated by
  `(session_id, sequence)`).
* **Redactions.** A restore re-introduces content redacted *after* the backup was taken, because
  the pre-redaction bytes are in the backup. Re-apply redactions recorded in your audit trail, or
  rotate/destroy older backups when you erase data on request. The adapter cannot erase data
  from backups it does not control.

## Integrity checks

`SqliteStore::integrity_check()` runs `PRAGMA integrity_check` and `PRAGMA foreign_key_check`
and returns `IntegrityReport { ok, problems }`. It reads the whole file, so run it off-peak
(weekly) and on every restored backup. From a shell:

```bash
sqlite3 craft.db "PRAGMA integrity_check; PRAGMA foreign_key_check;"
```

`SqliteStore::health()` is cheap and suitable for a liveness endpoint: it verifies both pools can
serve a query and reports the schema version, journal mode (`wal`), whether foreign keys are
enforced, size and free pages.

If the integrity check fails: stop the daemon, keep the damaged file for analysis, restore the
most recent good backup, and replay forward from the outbox/telemetry where possible. Do not
attempt `.recover` on the live database.

## WAL maintenance

* `synchronous = NORMAL` (default): a power loss can lose the last few commits but cannot corrupt
  the database. Set `StorageConfig::synchronous = Synchronous::Full` for durability of every commit
  (slower fsyncs).
* The WAL is checkpointed automatically; `close()` runs `PRAGMA wal_checkpoint(TRUNCATE)` so a
  gracefully stopped daemon leaves a single file. The WAL file size is capped
  (`journal_size_limit` 64 MiB) after checkpoints.
* After a crash the next open replays the WAL; nothing to do.

## Reading blob columns by hand

Ids are 16-byte blobs. In the `sqlite3` shell:

```sql
SELECT hex(id), title, status FROM sessions ORDER BY updated_at DESC LIMIT 10;
SELECT sequence, event_type, datetime(recorded_at / 1000000000, 'unixepoch') AS at
  FROM events WHERE session_id = x'<32 hex digits>' ORDER BY sequence DESC LIMIT 20;
```

To convert a prefixed id (`ses_0192...`) drop the prefix and the hyphens: the remaining 32 hex
digits are the blob.

## Retention and deletion

Nothing is deleted silently. `archive_range` / `sweep_retention` *move* events to
`events_archive` and write a `retention` row; redaction writes an append-only `redactions` row
and scrubs content in place (`docs/architecture/persistence.md`, "Retention and redaction").
`purge_delivered_outbox` and `IdempotencyStore::purge_expired` remove only bookkeeping rows.
