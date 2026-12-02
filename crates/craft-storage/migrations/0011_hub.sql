-- Agent hub state (ADR 0020): the daemon-wide feed, the per-session hub projection, per-principal
-- seen markers and hub preferences, and an index for cross-session approval listings.
--
-- Numbered 0011 on purpose: migrations 0002..0010 are reserved for branches that were developed
-- in parallel. The runner applies every embedded migration that is not yet recorded, by version,
-- so a database that already has 0011 still receives a lower-numbered migration added later
-- (store.rs `unapplied_versions`). Nothing here depends on those migrations, and they must not
-- depend on these tables.
--
-- Additive only: new tables and one new index. No existing row is changed or removed.

-- The feed: one row per hub-relevant fact. `feed_sequence` is store-wide, strictly increasing in
-- commit order (SQLite has a single writer) and never reused (AUTOINCREMENT keeps the high-water
-- mark in sqlite_sequence even after retention deletes rows), so it is a stable public cursor.
CREATE TABLE hub_feed (
    feed_sequence  INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id     BLOB    CHECK (session_id IS NULL OR length(session_id) = 16),
    event_sequence INTEGER CHECK (event_sequence IS NULL OR event_sequence >= 1),
    kind           TEXT    NOT NULL,
    owner_id       BLOB    CHECK (owner_id IS NULL OR length(owner_id) = 16),
    project_id     BLOB    CHECK (project_id IS NULL OR length(project_id) = 16),
    principal_id   BLOB    CHECK (principal_id IS NULL OR length(principal_id) = 16),
    workspace_path TEXT,
    occurred_at    INTEGER NOT NULL,
    recorded_at    INTEGER NOT NULL,
    data           TEXT    NOT NULL
) STRICT;
-- At most one projected entry per event (belt and braces for the idempotent projection).
CREATE UNIQUE INDEX ux_hub_feed_event ON hub_feed (session_id, event_sequence)
    WHERE event_sequence IS NOT NULL;

-- The hub projection of one session. `projected_sequence` is the idempotency guard of the
-- at-least-once outbox relay; `status_sequence` is the event that set the current status.
CREATE TABLE hub_session_state (
    session_id          BLOB    NOT NULL PRIMARY KEY CHECK (length(session_id) = 16),
    projected_sequence  INTEGER CHECK (projected_sequence IS NULL OR projected_sequence >= 1),
    status_sequence     INTEGER CHECK (status_sequence IS NULL OR status_sequence >= 1),
    activity            TEXT,
    input_tokens        INTEGER NOT NULL DEFAULT 0 CHECK (input_tokens >= 0),
    output_tokens       INTEGER NOT NULL DEFAULT 0 CHECK (output_tokens >= 0),
    cached_input_tokens INTEGER NOT NULL DEFAULT 0 CHECK (cached_input_tokens >= 0),
    reasoning_tokens    INTEGER NOT NULL DEFAULT 0 CHECK (reasoning_tokens >= 0),
    cost_micros         INTEGER NOT NULL DEFAULT 0 CHECK (cost_micros >= 0),
    turns               INTEGER NOT NULL DEFAULT 0 CHECK (turns >= 0),
    updated_at          INTEGER NOT NULL
) STRICT;

-- Per-principal seen marker (monotonic).
CREATE TABLE hub_seen (
    user_id       BLOB    NOT NULL CHECK (length(user_id) = 16),
    session_id    BLOB    NOT NULL CHECK (length(session_id) = 16),
    seen_sequence INTEGER NOT NULL CHECK (seen_sequence >= 1),
    seen_at       INTEGER NOT NULL,
    PRIMARY KEY (user_id, session_id)
) STRICT, WITHOUT ROWID;

-- Per-principal hub preferences (validated JSON document, compare-and-set on revision).
CREATE TABLE hub_preferences (
    user_id    BLOB    NOT NULL PRIMARY KEY CHECK (length(user_id) = 16),
    revision   INTEGER NOT NULL CHECK (revision >= 1),
    doc        TEXT    NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

-- `permission.list` without a session: pending approvals of every session, oldest first.
CREATE INDEX idx_approvals_status_created ON approval_requests (status, created_at, id);

-- Existing sessions: usage aggregate from their retained `turn.completed` events, and the
-- projection guard at the current head so the relay never counts those turns a second time.
-- `status_sequence` stays NULL: an upgrade never marks old sessions as needing attention.
INSERT INTO hub_session_state (
    session_id, projected_sequence, input_tokens, output_tokens, cached_input_tokens,
    reasoning_tokens, cost_micros, turns, updated_at
)
SELECT
    s.id,
    s.last_event_sequence,
    COALESCE(SUM(json_extract(e.payload, '$.token_usage.input_tokens')), 0),
    COALESCE(SUM(json_extract(e.payload, '$.token_usage.output_tokens')), 0),
    COALESCE(SUM(json_extract(e.payload, '$.token_usage.cached_input_tokens')), 0),
    COALESCE(SUM(json_extract(e.payload, '$.token_usage.reasoning_tokens')), 0),
    COALESCE(SUM(json_extract(e.payload, '$.cost_micro_usd')), 0),
    COUNT(e.sequence),
    s.updated_at
FROM sessions AS s
LEFT JOIN events AS e
    ON e.session_id = s.id AND e.event_type = 'turn.completed' AND e.redaction_id IS NULL
GROUP BY s.id;
