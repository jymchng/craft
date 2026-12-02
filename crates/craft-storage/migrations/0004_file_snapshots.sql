-- craft-storage schema, version 4: file snapshots, shell caveats and rewind operations
-- (ADR 0021, docs/architecture/checkpoints-and-rewind.md).
--
-- Purely additive: three new tables, no change to an existing one, so this migration is
-- independent of versions 2 and 3 and applies in any order relative to them.
--
-- Pre-image bytes never live here: `blob_sha256` names a content-addressed blob in the daemon's
-- snapshot blob store (`<data>/snapshots/blobs`). Paths are workspace-relative and `/`-separated.

CREATE TABLE file_snapshots (
    seq               INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id        BLOB    NOT NULL CHECK (length(session_id) = 16),
    turn_id           BLOB    NOT NULL CHECK (length(turn_id) = 16),
    tool_execution_id BLOB    NOT NULL CHECK (length(tool_execution_id) = 16),
    tool_name         TEXT    NOT NULL,
    workspace_root    TEXT    NOT NULL,
    path              TEXT    NOT NULL CHECK (length(path) BETWEEN 1 AND 4096),
    existed_before    INTEGER NOT NULL CHECK (existed_before IN (0, 1)),
    mode              INTEGER CHECK (mode IS NULL OR mode >= 0),
    size              INTEGER NOT NULL CHECK (size >= 0),
    blob_sha256       TEXT    CHECK (blob_sha256 IS NULL OR length(blob_sha256) = 64),
    not_restorable    TEXT,
    -- State the tool left the path in: NULL until the tool finished; 'missing', 'file' (with
    -- post_sha256) or 'other' (with post_what).
    post_kind         TEXT    CHECK (post_kind IS NULL OR post_kind IN ('missing', 'file', 'other')),
    post_sha256       TEXT    CHECK (post_sha256 IS NULL OR length(post_sha256) = 64),
    post_what         TEXT,
    pruned            INTEGER NOT NULL DEFAULT 0 CHECK (pruned IN (0, 1)),
    created_at        INTEGER NOT NULL
) STRICT;
CREATE INDEX idx_file_snapshots_session ON file_snapshots (session_id, seq);
CREATE INDEX idx_file_snapshots_blob ON file_snapshots (blob_sha256)
    WHERE blob_sha256 IS NOT NULL AND pruned = 0;
-- The first pre-image of a path within one tool execution wins (a resumed call records nothing).
CREATE UNIQUE INDEX ux_file_snapshots_call_path ON file_snapshots (tool_execution_id, path);

CREATE TABLE file_snapshot_caveats (
    seq               INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id        BLOB    NOT NULL CHECK (length(session_id) = 16),
    turn_id           BLOB    NOT NULL CHECK (length(turn_id) = 16),
    tool_execution_id BLOB    NOT NULL UNIQUE CHECK (length(tool_execution_id) = 16),
    tool_name         TEXT    NOT NULL,
    reason            TEXT    NOT NULL,
    created_at        INTEGER NOT NULL
) STRICT;
CREATE INDEX idx_file_snapshot_caveats_session ON file_snapshot_caveats (session_id, seq);

CREATE TABLE file_rewinds (
    rewind_id   TEXT    NOT NULL PRIMARY KEY CHECK (length(rewind_id) BETWEEN 1 AND 128),
    session_id  BLOB    NOT NULL CHECK (length(session_id) = 16),
    to_turn_id  BLOB    NOT NULL CHECK (length(to_turn_id) = 16),
    boundary    TEXT    NOT NULL CHECK (boundary IN ('after', 'before')),
    mode        TEXT    NOT NULL CHECK (mode IN ('code', 'conversation', 'both')),
    forced      INTEGER NOT NULL CHECK (forced IN (0, 1)),
    status      TEXT    NOT NULL CHECK (status IN ('in_progress', 'completed', 'failed')),
    started_at  INTEGER NOT NULL,
    finished_at INTEGER,
    summary     TEXT
) STRICT;
CREATE INDEX idx_file_rewinds_session ON file_rewinds (session_id, started_at);
