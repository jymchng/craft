# Artifact storage

Crate: `craft-artifacts`. Relevant PRD sections: PRD 01 artifacts; PRD 04
section 9.3 (large payloads), 9.4 (compression and deduplication), 14.3
(access control), 14.4 (retention), 14.5 (deletion and redaction).

Large or binary payloads (diffs, images, logs, raw provider payloads, tool
outputs) never go into relational rows or the event log. The database keeps the
metadata (`craft_domain::entities::Artifact`: id, session, name, media type,
size, hash, `storage_key`); the bytes live in artifact storage behind the
`ArtifactBackend` trait.

## API

```text
ArtifactBackend (async_trait, object safe)
  put(PutMeta, &mut AsyncRead)  -> ArtifactRef     streaming, hashes while writing, size-limited
  put_bytes(PutMeta, &[u8])     -> ArtifactRef
  open(&ArtifactRef, ByteRange) -> AsyncRead       streaming read, bounded ranges
  read(&ArtifactRef, ByteRange) -> Vec<u8>         inline read, at most 64 MiB
  stat / exists                                     size and owner count / presence
  delete(&ArtifactRef)          -> DeleteOutcome   explicit, idempotent
  find_orphans(live ids, cutoff) -> OrphanReport   registrations + objects nobody references
  remove_orphans(&OrphanReport)  -> GcStats        re-checks every entry before removing
```

`ArtifactRef { id, sha256, size, content_type, created_at, compression }` is
self-describing and serializable (the hash is validated on deserialization).
`ref.storage_key()` is `ab/cd/<sha256>`, a valid
`Artifact::storage_key`. `PutMeta` carries the creation time (callers pass a
clock reading), an optional chosen `ArtifactId`, an optional `Owner`
(session, turn) and an optional per-call size cap.

Remote object storage (S3-compatible) implements the same trait; nothing in it
assumes a filesystem. The content-addressed key (`sha256`) is the object key.

## Local filesystem layout

```text
<root>/objects/ab/cd/<sha256>               blob, 0600
<root>/owners/ab/cd/<sha256>/<artifact-id>  JSON registration per artifact id, 0600
<root>/tmp/<id>.part | <id>.marker          staging area
```

Directories are created `0700`. Sharding by the first two hash bytes keeps
directories small.

### Atomicity and durability

`put` streams the payload through a 64 KiB buffer into `tmp/`, hashing as it
goes, then `fsync`s the file. It takes the shard lock, `rename`s the file into
`objects/` (atomic on the same filesystem), `fsync`s the parent directory, and
writes the registration the same way (temp file, `fsync`, rename). Readers never
see a partial object. A crash leaves one of:

| Crash point | State | Recovery |
|---|---|---|
| mid-upload | stray file in `tmp/` | invisible; removed by `sweep_tmp` (also run by `open`, files older than `tmp_grace`, default 1 h) |
| after publish, before registration | object without owner | reported as `unowned_objects` by `find_orphans`, removed by `remove_orphans` |
| after registration | complete | nothing |

A dropped (cancelled) `put` future behaves like a crash mid-upload.

### Deduplication and ownership

Objects are addressed by content hash, so identical bytes are stored once. Each
`put` still registers its own `ArtifactId`; a registration is a small JSON file
(size, content type, created-at, owner). **Reference counting is the number of
registration files.** `delete` removes one registration and removes the object
only if the owner directory is then empty (an atomic `rmdir` is the "no owner
left" test).

Decision: sidecar registrations in the store, rather than leaving refcounts
entirely to the database. The database remains the authority on which ids are
live (`find_orphans(live, cutoff)` takes the live set), but the store can answer
"who references this object" and delete safely without a join, and survives a
database restored from a backup that references fewer artifacts. The simpler
alternative (backend keyed by hash only, database does refcounting) cannot
protect a shared object from a careless `delete`. One daemon owns a store
directory: the shard locks that make "last owner leaves" and "new owner
arrives" exclusive are in-process.

### Path safety

Paths are built only from `Sha256Hex` (64 lowercase hex characters, validated on
construction, deserialization and parsing) and `ArtifactId` (`art_` + UUID).
No caller-supplied string, media type, name or `storage_key` becomes a path
component, so traversal through crafted ids or hashes is not representable.
Tests feed `../`, absolute paths, NUL, Unicode lookalikes and 64-character
padded attacks through the type boundary. The store does not follow
caller-chosen paths and never opens anything outside `<root>`.

### Integrity

* Size is checked on every open; a mismatch is `Corrupt`.
* With `verify_on_read` (default on) a full read hashes while streaming and fails
  at EOF with `Corrupt` if the hash differs. A **ranged** read cannot be verified
  on the fly, so with verification on the store first hashes the whole object
  (one extra sequential read); turn verification off for hot ranged reads of
  trusted local disks.
* A `put` of identical content over a damaged object (wrong size) replaces the
  damaged copy. Same-size bit rot is detected on read, not repaired.

### Redaction

`put_with_policy(backend, redactor, RedactionPolicy, meta, reader)` applies the
capture policy before storage: `Disabled`, `TextOnly` (scrub text, pass binary)
or `RequireText` (refuse binary). `RedactingWriter` buffers a text payload
(16 MiB cap, larger is rejected rather than stored unredacted) and scrubs it
once, because a secret can straddle chunk boundaries. The scrubbed bytes are
what is hashed and stored, so the secret never reaches the object store.
Binary artifacts cannot be scrubbed; the capture policy has to decide whether to
store them.

## Compression: decision

**Not implemented; `ArtifactRef::compression` is always `None`.** PRD 04 section
9.4 says not to introduce complexity without benchmarks. Compression would add a
dependency (zstd or flate2), make ranged reads and `verify_on_read` depend on
framing, and complicate hashing (hash of plaintext or of stored bytes, which
affects dedup). The typical artifacts (diffs, logs, JSON) compress well, but the
payoff has to be measured on real transcripts first. The `compression` field and
`Compression` enum (`#[non_exhaustive]`) exist so adding an encoding later does
not change stored references. Benchmark plan before enabling: record artifact
size distributions from real sessions, measure ratio and CPU for zstd levels 1-3
on diffs, logs and provider payloads, and decide on a per-content-type threshold
(for example, only objects above 64 KiB).

## Retention, deletion and erasure

* **Retention** is policy owned by the control plane: it decides which artifact
  ids are live (retention-expired and deleted-session artifacts are not) and
  calls `find_orphans(live, now - grace)` then `remove_orphans`. The grace period
  protects an artifact that was stored a moment ago whose database row is not
  committed yet.
* **`delete` removes this store's copy of the object only** (and only when no
  other artifact references it). It cannot erase copies that already left the
  store: backups of the storage directory, exports, caches, external telemetry.
  Do not tell a user that data is gone if such copies may exist.
* **Cryptographic erasure** (for deployments that must make deletion
  verifiable, for example immutable backups) is the intended future path:
  encrypt objects with a per-session or per-artifact data key held by the
  control plane and destroy the key. The `Compression`/encoding field in
  `ArtifactRef` is where an `encryption` marker would live. Not implemented.
* Raw redaction of already stored artifacts is a rewrite: put the scrubbed
  content (new hash), repoint the database row, delete the old registration.

## Access control

The store does no authorization: it has no notion of users. Access to an
artifact is checked by the application layer before it hands out a reference or
bytes (PRD 04 section 14.3: access to a session does not automatically grant
access to every artifact). Never expose `storage_key` or filesystem paths in the
public protocol; clients use artifact ids through authorized protocol methods.

## Limits and failure modes

| Item | Default |
|---|---|
| Max object size | 1 GiB (`max_object_size`), per call `PutMeta::max_size` (smaller wins) |
| I/O chunk (memory per `put`) | 64 KiB |
| Inline read | 64 MiB (`MAX_INLINE_READ`); larger objects must be streamed with `open` |
| Redaction buffer | 16 MiB |
| Staging file grace | 1 hour |

Windows is not a supported target for the permission bits (0600/0700 are applied
on unix only).

## Testing

`crates/craft-artifacts/tests/store.rs`: round trip, dedup and last-owner
deletion, concurrent identical puts (16 tasks), concurrent put/delete churn, 4 MiB
streaming with the source asserting it is never asked for more than one chunk,
endless-source size limit (aborts early, leaves nothing), corruption (bit flip,
truncation, growth, missing), self-healing put, traversal attempts, range reads
including out-of-bounds, orphan sweep with grace period and re-check, permission
bits, crash simulations (stray staging file, cancelled put, unregistered object,
damaged registration), redaction.
