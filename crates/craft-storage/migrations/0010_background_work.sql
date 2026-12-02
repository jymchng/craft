-- craft-storage schema, version 10: background work (WP5, `BackgroundStore`).
--
-- Numbering: this migration is deliberately numbered 10, not 2. Other branches land low numbers
-- (0002, 0003, ...) independently; a clearly higher number avoids two different files claiming
-- the same version. SQLx applies every migration that is not yet recorded in `_sqlx_migrations`
-- whatever its position, and the adapter decides "pending" and "up to date" by the SET of applied
-- versions (not by the maximum), so a gap in the numbering and a lower number landing later are
-- both handled (see docs/architecture/persistence.md, "Migrations").
--
-- Conventions as in 0001 (ADR 0012): 16-byte id blobs, INTEGER nanosecond timestamps, lowercase
-- enum names in TEXT with CHECK, STRICT tables. Both records are defined by the port itself
-- (`craft_application::ports::background`), every field is either queried or compared, and they
-- are not domain aggregates, so they are plain typed columns without a `doc`/`revision`
-- (concurrency control is a compare-and-set on `status` / `state`).
--
-- Soft references (no FOREIGN KEY), like `processes` and `tool_executions`: background work is
-- execution-plane data recorded by the supervisor and must survive (and be reported as `lost`)
-- even when the session row is gone or not yet visible.

-- One row per background process (shell or monitor).
CREATE TABLE background_tasks (
    -- Explicit creation order. An implicit rowid may be renumbered by VACUUM; this one is not.
    seq               INTEGER PRIMARY KEY AUTOINCREMENT,
    process_id        BLOB    NOT NULL UNIQUE CHECK (length(process_id) = 16),
    session_id        BLOB    NOT NULL CHECK (length(session_id) = 16),
    kind              TEXT    NOT NULL CHECK (kind IN ('shell', 'monitor')),
    description       TEXT    NOT NULL,
    command           TEXT    NOT NULL,
    tool_execution_id BLOB    CHECK (tool_execution_id IS NULL OR length(tool_execution_id) = 16),
    promoted          INTEGER NOT NULL CHECK (promoted IN (0, 1)),
    status            TEXT    NOT NULL CHECK (status IN
                          ('running', 'exited', 'failed', 'stopped', 'expired', 'lost')),
    exit_code         INTEGER,
    wake              INTEGER NOT NULL CHECK (wake IN (0, 1)),
    timeout_ms        INTEGER CHECK (timeout_ms IS NULL OR timeout_ms >= 0),
    deadline_at       INTEGER,
    filter            TEXT,
    events_delivered  INTEGER NOT NULL CHECK (events_delivered >= 0),
    created_at        INTEGER NOT NULL,
    ended_at          INTEGER,
    end_message       TEXT
) STRICT;
-- list_tasks: one session, oldest first (created_at, then creation order).
CREATE INDEX idx_bg_tasks_session ON background_tasks (session_id, created_at, seq);
-- list_running / count_running (all sessions); the restart sweep marks these `lost`.
CREATE INDEX idx_bg_tasks_running ON background_tasks (created_at, seq) WHERE status = 'running';
-- find_by_tool_execution: a tool call starts (or is promoted into) at most one task.
CREATE UNIQUE INDEX ux_bg_tasks_tool_execution ON background_tasks (tool_execution_id)
    WHERE tool_execution_id IS NOT NULL;

-- The outbox of wake-up turns: one row per thing a session must be told.
CREATE TABLE background_notices (
    -- Deterministic (`exit:<process>`, `mon:<process>:<n>`, ...): recording twice is a no-op.
    id                TEXT    NOT NULL PRIMARY KEY CHECK (length(id) > 0),
    session_id        BLOB    NOT NULL CHECK (length(session_id) = 16),
    process_id        BLOB    NOT NULL CHECK (length(process_id) = 16),
    kind              TEXT    NOT NULL CHECK (kind IN
                          ('exit', 'monitor_output', 'monitor_ended', 'lost')),
    text              TEXT    NOT NULL,
    created_at        INTEGER NOT NULL,
    state             TEXT    NOT NULL CHECK (state IN
                          ('pending', 'claimed', 'delivered', 'dropped')),
    batch_id          TEXT,
    delivered_turn_id BLOB    CHECK (delivered_turn_id IS NULL OR length(delivered_turn_id) = 16),
    delivered_at      INTEGER
) STRICT;
-- pending_notices (one session, by (created_at, id)) and sessions_with_pending_notices.
CREATE INDEX idx_bg_notices_open ON background_notices (session_id, created_at, id)
    WHERE state IN ('pending', 'claimed');
-- mark_delivered: the claimed notices of one batch.
CREATE INDEX idx_bg_notices_batch ON background_notices (batch_id) WHERE batch_id IS NOT NULL;
-- count_notices_since (notice rate limit).
CREATE INDEX idx_bg_notices_created ON background_notices (session_id, created_at);
-- count_wakes_since (wake rate limit).
CREATE INDEX idx_bg_notices_delivered ON background_notices (session_id, delivered_at)
    WHERE state = 'delivered';
