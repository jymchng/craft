-- craft-storage schema, version 20: agentic memory (WP12 T1, docs/architecture/memory.md).
--
-- Purely additive: five new tables, no change to an existing one, so this migration is
-- independent of every earlier version and applies in any order relative to the migrations of
-- parallel branches (the runner applies missing versions by number, not by "highest applied").
--
-- Model: `memory_entries` holds the current state of each entry (typed index columns beside the
-- JSON `doc`, as in 0001); `memory_revisions` is the append-only history (one row per revision,
-- the full content in `doc`); `memory_links` and `memory_claims` are derived from the content
-- for backlink queries and claim-check results; `memory_changes` is the global change feed with
-- a durable cursor. `memory_feed` holds the feed head (highest sequence ever assigned, never
-- reused) and floor (highest pruned sequence).
--
-- Bodies live only in `doc` columns. No column here is read by logs or spans.

CREATE TABLE memory_entries (
    memory_id    BLOB    NOT NULL PRIMARY KEY CHECK (length(memory_id) = 16),
    scope_kind   TEXT    NOT NULL
        CHECK (scope_kind IN ('user', 'project', 'workspace', 'session', 'agent')),
    -- Owner key: the owner's prefixed id, or `<owner id>/<agent>` for the agent scope.
    scope_id     TEXT    NOT NULL CHECK (length(scope_id) BETWEEN 1 AND 512),
    name         TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
    memory_type  TEXT    NOT NULL CHECK (memory_type IN ('user', 'feedback', 'project', 'reference')),
    status       TEXT    NOT NULL CHECK (status IN ('active', 'deleted')),
    revision     INTEGER NOT NULL CHECK (revision >= 1),
    change_seq   INTEGER NOT NULL CHECK (change_seq >= 1),
    created_at   INTEGER NOT NULL,
    modified_at  INTEGER NOT NULL,
    verified_at  INTEGER,
    doc          TEXT    NOT NULL
) STRICT;
-- One active entry per (scope, name); tombstones free the name.
CREATE UNIQUE INDEX ux_memory_entries_active_name
    ON memory_entries (scope_kind, scope_id, name) WHERE status = 'active';
CREATE INDEX idx_memory_entries_scope ON memory_entries (scope_kind, scope_id, status);

CREATE TABLE memory_revisions (
    memory_id         BLOB    NOT NULL REFERENCES memory_entries (memory_id),
    revision          INTEGER NOT NULL CHECK (revision >= 1),
    status            TEXT    NOT NULL CHECK (status IN ('active', 'deleted')),
    change_kind       TEXT    NOT NULL
        CHECK (change_kind IN ('created', 'updated', 'deleted', 'restored')),
    content_sha256    TEXT    NOT NULL CHECK (length(content_sha256) = 64),
    change_seq        INTEGER NOT NULL UNIQUE CHECK (change_seq >= 1),
    actor             TEXT    NOT NULL CHECK (actor IN ('model', 'user', 'import')),
    session_id        BLOB    CHECK (session_id IS NULL OR length(session_id) = 16),
    turn_id           BLOB    CHECK (turn_id IS NULL OR length(turn_id) = 16),
    tool_execution_id BLOB    CHECK (tool_execution_id IS NULL OR length(tool_execution_id) = 16),
    recorded_at       INTEGER NOT NULL,
    doc               TEXT    NOT NULL,
    PRIMARY KEY (memory_id, revision)
) STRICT;
-- "Written in session X" for viewers and audits.
CREATE INDEX idx_memory_revisions_session ON memory_revisions (session_id)
    WHERE session_id IS NOT NULL;
-- History is immutable. Purge (owner-only, a later task) deletes rows; nothing updates them.
CREATE TRIGGER memory_revisions_append_only BEFORE UPDATE ON memory_revisions
BEGIN SELECT RAISE(ABORT, 'memory_revisions are append-only'); END;

-- Links of the *current* revision (the revision `doc` keeps each revision's own links).
CREATE TABLE memory_links (
    memory_id BLOB NOT NULL REFERENCES memory_entries (memory_id),
    to_name   TEXT NOT NULL CHECK (length(to_name) BETWEEN 1 AND 64),
    relation  TEXT NOT NULL CHECK (relation IN ('related', 'supersedes', 'contradicts')),
    source    TEXT NOT NULL CHECK (source IN ('body', 'explicit')),
    PRIMARY KEY (memory_id, to_name, relation)
) STRICT, WITHOUT ROWID;
CREATE INDEX idx_memory_links_to ON memory_links (to_name);

-- Claims of every revision with the latest check result of each.
CREATE TABLE memory_claims (
    memory_id       BLOB    NOT NULL REFERENCES memory_entries (memory_id),
    revision        INTEGER NOT NULL CHECK (revision >= 1),
    kind            TEXT    NOT NULL CHECK (kind IN ('path', 'symbol')),
    value           TEXT    NOT NULL CHECK (length(value) BETWEEN 1 AND 512),
    last_checked_at INTEGER,
    last_result     TEXT
        CHECK (last_result IS NULL
               OR last_result IN ('found', 'missing', 'outside_workspace', 'unchecked')),
    PRIMARY KEY (memory_id, revision, kind, value)
) STRICT, WITHOUT ROWID;

-- The global change feed. Sequences are assigned from memory_feed.head_seq (never reused, also
-- after pruning); rows with change_seq <= memory_feed.floor_seq have been pruned.
CREATE TABLE memory_changes (
    change_seq INTEGER PRIMARY KEY CHECK (change_seq >= 1),
    memory_id  BLOB    NOT NULL CHECK (length(memory_id) = 16),
    revision   INTEGER NOT NULL CHECK (revision >= 1),
    kind       TEXT    NOT NULL
        CHECK (kind IN ('created', 'updated', 'deleted', 'restored', 'verified')),
    scope_kind TEXT    NOT NULL,
    scope_id   TEXT    NOT NULL,
    name       TEXT    NOT NULL,
    at         INTEGER NOT NULL
) STRICT;
CREATE INDEX idx_memory_changes_scope ON memory_changes (scope_kind, scope_id, change_seq);

CREATE TABLE memory_feed (
    id        INTEGER PRIMARY KEY CHECK (id = 1),
    head_seq  INTEGER NOT NULL CHECK (head_seq >= 0),
    floor_seq INTEGER NOT NULL CHECK (floor_seq >= 0 AND floor_seq <= head_seq)
) STRICT;
INSERT INTO memory_feed (id, head_seq, floor_seq) VALUES (1, 0, 0);
