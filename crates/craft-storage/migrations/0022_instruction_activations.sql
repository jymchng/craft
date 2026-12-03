-- craft-storage schema, version 22: durable on-demand instruction activations (WP12 T2,
-- docs/architecture/memory.md).
--
-- A nested instruction file (`docs/CLAUDE.md`) or a path-scoped rule becomes part of a session's
-- instructions when the agent touches a file under it. The activation is recorded here so that it
-- survives compaction, a daemon restart, resume and replay; the file itself stays in the workspace
-- and is re-read on every request.
--
-- Purely additive: one new table, no change to an existing one, so this migration is independent
-- of every other version and applies in any order relative to them. Version numbers 20 to 22 are
-- reserved by WP12 (20 memory, 21 memory search, 22 this table).

CREATE TABLE instruction_activations (
    seq               INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id        BLOB    NOT NULL CHECK (length(session_id) = 16),
    -- Workspace-relative (`/`-separated) for repository files, absolute for user rules.
    path              TEXT    NOT NULL CHECK (length(path) BETWEEN 1 AND 4096),
    kind              TEXT    NOT NULL CHECK (kind IN ('nested', 'rule')),
    sha256            TEXT    NOT NULL CHECK (length(sha256) = 64),
    trigger_path      TEXT    NOT NULL CHECK (length(trigger_path) <= 4096),
    tool_name         TEXT,
    turn_id           BLOB    CHECK (turn_id IS NULL OR length(turn_id) = 16),
    activated_at_item INTEGER CHECK (activated_at_item IS NULL OR activated_at_item >= 0),
    activated_at      INTEGER NOT NULL
) STRICT;
-- One activation per session and path; replays of the same activation are no-ops.
CREATE UNIQUE INDEX ux_instruction_activations_session_path
    ON instruction_activations (session_id, path);
CREATE INDEX idx_instruction_activations_session ON instruction_activations (session_id, seq);
