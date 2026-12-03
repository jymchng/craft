-- craft-storage schema, version 1.
--
-- Conventions (docs/adr/0012-sqlite-schema-conventions.md):
--   * ids are 16-byte UUID blobs (ADR 0006); `hex(id)` in the sqlite3 shell shows them;
--   * timestamps are INTEGER nanoseconds since the Unix epoch (UTC);
--   * enums are lowercase wire names in TEXT columns;
--   * `doc` holds the serialised domain entity (bounded JSON) -- the typed columns next to it
--     exist for constraints, joins and indexes only and are always derived from the entity by the
--     adapter inside the same transaction;
--   * every versioned table has `revision` (optimistic concurrency);
--   * tables are STRICT; JSON is never inspected by SQL.
--
-- Soft references (no FOREIGN KEY, on purpose): sessions -> projects/workspaces/users,
-- event log -> sessions, leases/runtimes/approvals/provider/tool records -> sessions.
-- The event log outlives its session (ADR 0003, tombstone + retention), execution-plane
-- records may be written before the control plane's rows are visible, and the in-memory
-- backend that services are tested against does not enforce them either.

-- ---------------------------------------------------------------- tenancy

CREATE TABLE organizations (
    id          BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    slug        TEXT    NOT NULL UNIQUE CHECK (length(slug) > 0),
    name        TEXT    NOT NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    revision    INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc         TEXT    NOT NULL
) STRICT;

CREATE TABLE users (
    id            BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    auth_provider TEXT    NOT NULL,
    auth_subject  TEXT    NOT NULL,
    name          TEXT    NOT NULL,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL,
    revision      INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc           TEXT    NOT NULL
) STRICT;
-- find_by_identity (login path).
CREATE INDEX idx_users_identity ON users (auth_provider, auth_subject);

CREATE TABLE projects (
    id          BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    owner_id    BLOB    NOT NULL CHECK (length(owner_id) = 16),
    name        TEXT    NOT NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    revision    INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc         TEXT    NOT NULL
) STRICT;
-- list_by_owner, ordered by (created_at, id).
CREATE INDEX idx_projects_owner ON projects (owner_id, created_at, id);

CREATE TABLE workspaces (
    id          BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    project_id  BLOB    NOT NULL REFERENCES projects (id) ON DELETE RESTRICT,
    name        TEXT    NOT NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    revision    INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc         TEXT    NOT NULL
) STRICT;
-- list_by_project; also serves the RESTRICT foreign-key check.
CREATE INDEX idx_workspaces_project ON workspaces (project_id, created_at, id);

-- ---------------------------------------------------------------- sessions

CREATE TABLE sessions (
    id                  BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    project_id          BLOB    NOT NULL CHECK (length(project_id) = 16),
    workspace_id        BLOB    NOT NULL CHECK (length(workspace_id) = 16),
    owner_id            BLOB    NOT NULL CHECK (length(owner_id) = 16),
    parent_session_id   BLOB    REFERENCES sessions (id) ON DELETE RESTRICT,
    depth               INTEGER NOT NULL CHECK (depth >= 0),
    title               TEXT    NOT NULL,
    title_sort          TEXT    NOT NULL,
    status              TEXT    NOT NULL,
    execution_mode      TEXT    NOT NULL,
    agent_profile       TEXT,
    current_turn_id     BLOB    CHECK (current_turn_id IS NULL OR length(current_turn_id) = 16),
    last_event_sequence INTEGER CHECK (last_event_sequence IS NULL OR last_event_sequence >= 1),
    created_at          INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL,
    completed_at        INTEGER,
    archived_at         INTEGER,
    revision            INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc                 TEXT    NOT NULL
) STRICT;
-- Default listing: last activity, newest first (keyset on (updated_at, id)).
CREATE INDEX idx_sessions_activity  ON sessions (updated_at, id);
-- Listing by creation time.
CREATE INDEX idx_sessions_created   ON sessions (created_at, id);
-- The most common filter: one project, newest activity first.
CREATE INDEX idx_sessions_project   ON sessions (project_id, updated_at, id);
-- Workspace views (a workspace belongs to one project, so this is the narrow variant).
CREATE INDEX idx_sessions_workspace ON sessions (workspace_id, updated_at, id);
-- children / ancestors / descendants / count_active_children; also the RESTRICT check.
CREATE INDEX idx_sessions_parent    ON sessions (parent_session_id, created_at, id)
    WHERE parent_session_id IS NOT NULL;
-- Dashboards ("all running sessions").
CREATE INDEX idx_sessions_status    ON sessions (status, updated_at, id);

CREATE TABLE session_tags (
    session_id BLOB NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    tag        TEXT NOT NULL CHECK (length(tag) > 0),
    PRIMARY KEY (session_id, tag)
) STRICT;

CREATE TABLE turns (
    id              BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    session_id      BLOB    NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    ordinal         INTEGER NOT NULL CHECK (ordinal >= 1),
    status          TEXT    NOT NULL,
    idempotency_key TEXT,
    runtime_id      BLOB    CHECK (runtime_id IS NULL OR length(runtime_id) = 16),
    created_at      INTEGER NOT NULL,
    started_at      INTEGER,
    completed_at    INTEGER,
    revision        INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc             TEXT    NOT NULL,
    UNIQUE (session_id, ordinal),
    UNIQUE (session_id, idempotency_key)
) STRICT;
-- PRD 01 6.6: at most one turn per session occupies the execution slot. The
-- list of statuses is StateMachine `TurnStatus::is_executing`.
CREATE UNIQUE INDEX ux_turns_one_active ON turns (session_id)
    WHERE status IN ('running', 'waiting_for_approval', 'waiting_for_input');

CREATE TABLE items (
    id            BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    session_id    BLOB    NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    turn_id       BLOB    NOT NULL REFERENCES turns (id) ON DELETE CASCADE
                          DEFERRABLE INITIALLY DEFERRED,
    ordinal       INTEGER NOT NULL CHECK (ordinal >= 1),
    kind          TEXT    NOT NULL,
    status        TEXT    NOT NULL,
    execution_id  BLOB    CHECK (execution_id IS NULL OR length(execution_id) = 16),
    redaction_id  BLOB    CHECK (redaction_id IS NULL OR length(redaction_id) = 16),
    created_at    INTEGER NOT NULL,
    completed_at  INTEGER,
    revision      INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc           TEXT    NOT NULL,
    UNIQUE (session_id, ordinal)
) STRICT;
-- list_by_turn.
CREATE INDEX idx_items_turn      ON items (turn_id, ordinal);
-- "everything the model produced in execution X" (PRD 04 9.5 execution id).
CREATE INDEX idx_items_execution ON items (execution_id, ordinal) WHERE execution_id IS NOT NULL;

-- ---------------------------------------------------------------- event log

-- Per-session sequence head. NOT a foreign key to sessions: the log outlives the session row.
CREATE TABLE event_streams (
    session_id       BLOB    NOT NULL PRIMARY KEY CHECK (length(session_id) = 16),
    head_sequence    INTEGER NOT NULL CHECK (head_sequence >= 1),
    archived_through INTEGER NOT NULL DEFAULT 0 CHECK (archived_through >= 0),
    updated_at       INTEGER NOT NULL,
    CHECK (archived_through <= head_sequence)
) STRICT;

CREATE TABLE events (
    session_id         BLOB    NOT NULL CHECK (length(session_id) = 16),
    sequence           INTEGER NOT NULL CHECK (sequence >= 1),
    event_id           BLOB    NOT NULL CHECK (length(event_id) = 16),
    event_type         TEXT    NOT NULL,
    schema_version     INTEGER NOT NULL CHECK (schema_version >= 1),
    turn_id            BLOB    CHECK (turn_id IS NULL OR length(turn_id) = 16),
    execution_id       BLOB    CHECK (execution_id IS NULL OR length(execution_id) = 16),
    runtime_id         BLOB    CHECK (runtime_id IS NULL OR length(runtime_id) = 16),
    runtime_generation INTEGER CHECK (runtime_generation IS NULL OR runtime_generation >= 1),
    item_id            BLOB    CHECK (item_id IS NULL OR length(item_id) = 16),
    trace_id           TEXT,
    span_id            TEXT,
    correlation_id     BLOB    NOT NULL CHECK (length(correlation_id) = 16),
    causation_id       BLOB    NOT NULL CHECK (length(causation_id) = 16),
    occurred_at        INTEGER NOT NULL,
    recorded_at        INTEGER NOT NULL,
    ephemeral          INTEGER NOT NULL CHECK (ephemeral IN (0, 1)),
    redaction_id       BLOB    CHECK (redaction_id IS NULL OR length(redaction_id) = 16),
    payload            TEXT    NOT NULL,
    PRIMARY KEY (session_id, sequence)
) STRICT;
-- Idempotent append and get_by_id.
CREATE UNIQUE INDEX ux_events_event_id ON events (event_id);
-- read_by_type / filtered reads (ADR 0006 point 7).
CREATE INDEX idx_events_type      ON events (session_id, event_type, sequence);
-- read_by_turn (PRD 04 9.5 turn id).
CREATE INDEX idx_events_turn      ON events (session_id, turn_id, sequence) WHERE turn_id IS NOT NULL;
-- Debugging by execution (PRD 04 9.5 execution id); crosses sessions on purpose.
CREATE INDEX idx_events_execution ON events (execution_id, sequence) WHERE execution_id IS NOT NULL;
-- "Message sequence": the events of one transcript item / message.
CREATE INDEX idx_events_item      ON events (session_id, item_id, sequence) WHERE item_id IS NOT NULL;
-- Trace correlation (PRD 04 9.5 trace id).
CREATE INDEX idx_events_trace     ON events (trace_id) WHERE trace_id IS NOT NULL;
-- Time-window debugging across sessions (monotonic, so cheap to maintain).
CREATE INDEX idx_events_recorded  ON events (recorded_at);

-- Cold tier written by archive_range / sweep_retention. Same columns; sequences never change.
CREATE TABLE events_archive (
    session_id         BLOB    NOT NULL CHECK (length(session_id) = 16),
    sequence           INTEGER NOT NULL CHECK (sequence >= 1),
    event_id           BLOB    NOT NULL CHECK (length(event_id) = 16),
    event_type         TEXT    NOT NULL,
    schema_version     INTEGER NOT NULL CHECK (schema_version >= 1),
    turn_id            BLOB    CHECK (turn_id IS NULL OR length(turn_id) = 16),
    execution_id       BLOB    CHECK (execution_id IS NULL OR length(execution_id) = 16),
    runtime_id         BLOB    CHECK (runtime_id IS NULL OR length(runtime_id) = 16),
    runtime_generation INTEGER CHECK (runtime_generation IS NULL OR runtime_generation >= 1),
    item_id            BLOB    CHECK (item_id IS NULL OR length(item_id) = 16),
    trace_id           TEXT,
    span_id            TEXT,
    correlation_id     BLOB    NOT NULL CHECK (length(correlation_id) = 16),
    causation_id       BLOB    NOT NULL CHECK (length(causation_id) = 16),
    occurred_at        INTEGER NOT NULL,
    recorded_at        INTEGER NOT NULL,
    ephemeral          INTEGER NOT NULL CHECK (ephemeral IN (0, 1)),
    redaction_id       BLOB    CHECK (redaction_id IS NULL OR length(redaction_id) = 16),
    payload            TEXT    NOT NULL,
    PRIMARY KEY (session_id, sequence)
) STRICT;
CREATE UNIQUE INDEX ux_events_archive_event_id ON events_archive (event_id);

-- Batch-level idempotency of EventStore::append (scoped to the session).
CREATE TABLE event_batches (
    session_id      BLOB    NOT NULL CHECK (length(session_id) = 16),
    idempotency_key TEXT    NOT NULL,
    first_sequence  INTEGER NOT NULL CHECK (first_sequence >= 1),
    last_sequence   INTEGER NOT NULL CHECK (last_sequence >= first_sequence),
    created_at      INTEGER NOT NULL,
    PRIMARY KEY (session_id, idempotency_key)
) STRICT;

-- Transactional outbox (ADR 0011). Written in the same transaction as the event it announces.
CREATE TABLE outbox (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id   BLOB    NOT NULL CHECK (length(session_id) = 16),
    sequence     INTEGER NOT NULL CHECK (sequence >= 1),
    attempts     INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    created_at   INTEGER NOT NULL,
    delivered_at INTEGER,
    UNIQUE (session_id, sequence)
) STRICT;
-- The relay only ever asks for "oldest undelivered".
CREATE INDEX idx_outbox_pending ON outbox (id) WHERE delivered_at IS NULL;

-- Record of every retention action (archive / sweep): history is never dropped silently.
CREATE TABLE retention (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id       BLOB    NOT NULL CHECK (length(session_id) = 16),
    action           TEXT    NOT NULL CHECK (action IN ('archive', 'sweep')),
    through_sequence INTEGER NOT NULL,
    affected         INTEGER NOT NULL CHECK (affected >= 0),
    policy           TEXT,
    executed_at      INTEGER NOT NULL
) STRICT;
CREATE INDEX idx_retention_session ON retention (session_id, id);

-- ---------------------------------------------------------------- execution plane

CREATE TABLE runtimes (
    id           BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    session_id   BLOB    NOT NULL CHECK (length(session_id) = 16),
    worker_id    BLOB    CHECK (worker_id IS NULL OR length(worker_id) = 16),
    status       TEXT    NOT NULL,
    generation   INTEGER NOT NULL CHECK (generation >= 1),
    liveness_at  INTEGER NOT NULL,
    created_at   INTEGER NOT NULL,
    revision     INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc          TEXT    NOT NULL
) STRICT;
-- RuntimeRepo::create: at most one non-terminal runtime per session.
CREATE UNIQUE INDEX ux_runtimes_one_live ON runtimes (session_id)
    WHERE status NOT IN ('terminated', 'failed');
-- list_stalled: running runtimes by last sign of life.
CREATE INDEX idx_runtimes_stalled ON runtimes (liveness_at) WHERE status = 'running';

CREATE TABLE workers (
    id            BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    status        TEXT    NOT NULL,
    registered_at INTEGER NOT NULL,
    liveness_at   INTEGER NOT NULL,
    revision      INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc           TEXT    NOT NULL
) STRICT;
CREATE INDEX idx_workers_status ON workers (status, registered_at, id);
-- list_stale.
CREATE INDEX idx_workers_stale  ON workers (liveness_at) WHERE status <> 'offline';

-- One row per session: the fencing authority (not a FK: see header).
CREATE TABLE leases (
    session_id BLOB    NOT NULL PRIMARY KEY CHECK (length(session_id) = 16),
    runtime_id BLOB    NOT NULL CHECK (length(runtime_id) = 16),
    generation INTEGER NOT NULL CHECK (generation >= 1),
    worker_id  BLOB    NOT NULL CHECK (length(worker_id) = 16),
    issued_at  INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    CHECK (expires_at >= issued_at)
) STRICT;
-- list_expired sweep.
CREATE INDEX idx_leases_expiry ON leases (expires_at);

CREATE TABLE clients (
    id           BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    user_id      BLOB    NOT NULL CHECK (length(user_id) = 16),
    connected_at INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL,
    revision     INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc          TEXT    NOT NULL
) STRICT;
CREATE INDEX idx_clients_user ON clients (user_id, connected_at, id);

CREATE TABLE attachments (
    id           BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    session_id   BLOB    NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    client_id    BLOB    NOT NULL CHECK (length(client_id) = 16),
    user_id      BLOB    NOT NULL CHECK (length(user_id) = 16),
    connected_at INTEGER NOT NULL,
    detached_at  INTEGER,
    last_acknowledged_sequence INTEGER,
    revision     INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc          TEXT    NOT NULL
) STRICT;
-- At most one connected attachment per (session, client).
CREATE UNIQUE INDEX ux_attachments_connected ON attachments (session_id, client_id)
    WHERE detached_at IS NULL;
CREATE INDEX idx_attachments_session ON attachments (session_id, connected_at, id);

CREATE TABLE executions (
    id                  BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    session_id          BLOB    NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    parent_execution_id BLOB    REFERENCES executions (id) ON DELETE CASCADE,
    kind                TEXT    NOT NULL,
    status              TEXT    NOT NULL,
    active              INTEGER NOT NULL CHECK (active IN (0, 1)),
    created_at          INTEGER NOT NULL,
    revision            INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc                 TEXT    NOT NULL
) STRICT;
CREATE INDEX idx_executions_session ON executions (session_id, created_at, id);
CREATE INDEX idx_executions_active  ON executions (session_id) WHERE active = 1;
CREATE INDEX idx_executions_parent  ON executions (parent_execution_id, created_at, id)
    WHERE parent_execution_id IS NOT NULL;

-- One row per ATTEMPT (PRD 04 7): a retry never overwrites the failed attempt.
CREATE TABLE provider_invocations (
    id                 BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    session_id         BLOB    NOT NULL CHECK (length(session_id) = 16),
    execution_id       BLOB    NOT NULL CHECK (length(execution_id) = 16),
    turn_id            BLOB    CHECK (turn_id IS NULL OR length(turn_id) = 16),
    root_invocation_id BLOB    NOT NULL CHECK (length(root_invocation_id) = 16),
    attempt            INTEGER NOT NULL CHECK (attempt >= 1),
    provider_id        TEXT    NOT NULL,
    model_id           TEXT    NOT NULL,
    status             TEXT    NOT NULL,
    terminal           INTEGER NOT NULL CHECK (terminal IN (0, 1)),
    started_at         INTEGER NOT NULL,
    trace_id           TEXT,
    revision           INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc                TEXT    NOT NULL,
    UNIQUE (root_invocation_id, attempt)
) STRICT;
CREATE INDEX idx_provinv_execution ON provider_invocations (execution_id, started_at, id);
CREATE INDEX idx_provinv_turn      ON provider_invocations (turn_id, started_at, id)
    WHERE turn_id IS NOT NULL;
CREATE INDEX idx_provinv_incomplete ON provider_invocations (session_id) WHERE terminal = 0;
CREATE INDEX idx_provinv_trace     ON provider_invocations (trace_id) WHERE trace_id IS NOT NULL;

CREATE TABLE tool_executions (
    id           BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    session_id   BLOB    NOT NULL CHECK (length(session_id) = 16),
    turn_id      BLOB    NOT NULL CHECK (length(turn_id) = 16),
    execution_id BLOB    CHECK (execution_id IS NULL OR length(execution_id) = 16),
    agent_id     TEXT,
    tool_id      TEXT    NOT NULL,
    status       TEXT    NOT NULL,
    terminal     INTEGER NOT NULL CHECK (terminal IN (0, 1)),
    requested_at INTEGER NOT NULL,
    trace_id     TEXT,
    revision     INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc          TEXT    NOT NULL
) STRICT;
CREATE INDEX idx_toolexec_turn       ON tool_executions (turn_id, requested_at, id);
CREATE INDEX idx_toolexec_execution  ON tool_executions (execution_id, requested_at, id)
    WHERE execution_id IS NOT NULL;
CREATE INDEX idx_toolexec_incomplete ON tool_executions (session_id) WHERE terminal = 0;
CREATE INDEX idx_toolexec_agent      ON tool_executions (agent_id, requested_at)
    WHERE agent_id IS NOT NULL;
CREATE INDEX idx_toolexec_trace      ON tool_executions (trace_id) WHERE trace_id IS NOT NULL;

CREATE TABLE processes (
    id         BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    runtime_id BLOB    NOT NULL CHECK (length(runtime_id) = 16),
    session_id BLOB    NOT NULL CHECK (length(session_id) = 16),
    status     TEXT    NOT NULL,
    terminal   INTEGER NOT NULL CHECK (terminal IN (0, 1)),
    created_at INTEGER NOT NULL,
    revision   INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc        TEXT    NOT NULL
) STRICT;
CREATE INDEX idx_processes_runtime ON processes (runtime_id, created_at, id);
CREATE INDEX idx_processes_active  ON processes (session_id) WHERE terminal = 0;

-- ---------------------------------------------------------------- permissions

CREATE TABLE permission_policies (
    id         BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    scope_key  TEXT    NOT NULL,
    expires_at INTEGER,
    created_at INTEGER NOT NULL,
    revision   INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc        TEXT    NOT NULL
) STRICT;
-- list_applicable.
CREATE INDEX idx_policies_scope ON permission_policies (scope_key, created_at, id);

CREATE TABLE approval_requests (
    id                BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    session_id        BLOB    NOT NULL CHECK (length(session_id) = 16),
    turn_id           BLOB    NOT NULL CHECK (length(turn_id) = 16),
    runtime_id        BLOB    NOT NULL CHECK (length(runtime_id) = 16),
    tool_execution_id BLOB    CHECK (tool_execution_id IS NULL OR length(tool_execution_id) = 16),
    status            TEXT    NOT NULL,
    created_at        INTEGER NOT NULL,
    expires_at        INTEGER NOT NULL,
    resolved_at       INTEGER,
    revision          INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc               TEXT    NOT NULL
) STRICT;
CREATE INDEX idx_approvals_session ON approval_requests (session_id, created_at, id);
-- expire_due sweep and "what is pending right now".
CREATE INDEX idx_approvals_pending ON approval_requests (expires_at) WHERE status = 'pending';

-- Mirror of ApprovalRequest::decisions: UNIQUE enforces one vote per approver.
CREATE TABLE approval_decisions (
    approval_id BLOB    NOT NULL REFERENCES approval_requests (id) ON DELETE CASCADE,
    decided_by  BLOB    NOT NULL CHECK (length(decided_by) = 16),
    decision    TEXT    NOT NULL,
    reason      TEXT,
    decided_at  INTEGER NOT NULL,
    PRIMARY KEY (approval_id, decided_by)
) STRICT;

CREATE TABLE agent_delegations (
    id                BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    parent_session_id BLOB    NOT NULL CHECK (length(parent_session_id) = 16),
    child_session_id  BLOB    NOT NULL CHECK (length(child_session_id) = 16),
    status            TEXT    NOT NULL,
    active            INTEGER NOT NULL CHECK (active IN (0, 1)),
    created_at        INTEGER NOT NULL,
    revision          INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc               TEXT    NOT NULL
) STRICT;
CREATE INDEX idx_delegations_parent ON agent_delegations (parent_session_id, created_at, id);
CREATE INDEX idx_delegations_child  ON agent_delegations (child_session_id);

-- ---------------------------------------------------------------- recovery and debugging

CREATE TABLE checkpoints (
    id                  BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    session_id          BLOB    NOT NULL CHECK (length(session_id) = 16),
    kind                TEXT    NOT NULL,
    last_event_sequence INTEGER,
    created_at          INTEGER NOT NULL,
    revision            INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc                 TEXT    NOT NULL
) STRICT;
CREATE INDEX idx_checkpoints_session ON checkpoints (session_id, last_event_sequence, created_at);

CREATE TABLE snapshots (
    id                  BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    session_id          BLOB    NOT NULL CHECK (length(session_id) = 16),
    kind                TEXT    NOT NULL,
    last_event_sequence INTEGER,
    schema_version      INTEGER NOT NULL,
    created_at          INTEGER NOT NULL,
    revision            INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc                 TEXT    NOT NULL,
    body                TEXT    NOT NULL
) STRICT;
CREATE INDEX idx_snapshots_session ON snapshots (session_id, last_event_sequence, created_at);

CREATE TABLE replay_manifests (
    id                  BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    source_session_id   BLOB    NOT NULL CHECK (length(source_session_id) = 16),
    source_execution_id BLOB    NOT NULL CHECK (length(source_execution_id) = 16),
    status              TEXT    NOT NULL,
    created_at          INTEGER NOT NULL,
    revision            INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc                 TEXT    NOT NULL
) STRICT;
CREATE INDEX idx_replays_execution ON replay_manifests (source_execution_id, created_at, id);
CREATE INDEX idx_replays_session   ON replay_manifests (source_session_id, created_at, id);

-- Append-only audit trail of redactions (PRD 04 14.5). Triggers make UPDATE/DELETE impossible.
CREATE TABLE redactions (
    seq          INTEGER PRIMARY KEY AUTOINCREMENT,
    id           BLOB    NOT NULL UNIQUE CHECK (length(id) = 16),
    session_id   BLOB    NOT NULL CHECK (length(session_id) = 16),
    target_kind  TEXT    NOT NULL,
    target_id    TEXT    NOT NULL,
    mode         TEXT    NOT NULL,
    requested_at INTEGER NOT NULL,
    doc          TEXT    NOT NULL
) STRICT;
CREATE INDEX idx_redactions_session ON redactions (session_id, seq);
CREATE TRIGGER redactions_no_update BEFORE UPDATE ON redactions
BEGIN SELECT RAISE(ABORT, 'redactions are append-only'); END;
CREATE TRIGGER redactions_no_delete BEFORE DELETE ON redactions
BEGIN SELECT RAISE(ABORT, 'redactions are append-only'); END;

-- ---------------------------------------------------------------- cross-cutting

CREATE TABLE usage_records (
    seq           INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id    BLOB    NOT NULL CHECK (length(session_id) = 16),
    turn_id       BLOB    CHECK (turn_id IS NULL OR length(turn_id) = 16),
    invocation_id BLOB    CHECK (invocation_id IS NULL OR length(invocation_id) = 16),
    provider_id   TEXT    NOT NULL,
    model_id      TEXT    NOT NULL,
    recorded_at   INTEGER NOT NULL,
    doc           TEXT    NOT NULL
) STRICT;
CREATE INDEX idx_usage_session ON usage_records (session_id, seq);
CREATE INDEX idx_usage_turn    ON usage_records (turn_id) WHERE turn_id IS NOT NULL;
-- Recording the same provider attempt twice stores it once.
CREATE UNIQUE INDEX ux_usage_invocation ON usage_records (invocation_id)
    WHERE invocation_id IS NOT NULL;

CREATE TABLE configuration (
    scope_key  TEXT    NOT NULL,
    name       TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 128),
    revision   INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    updated_at INTEGER NOT NULL,
    value      TEXT    NOT NULL,
    PRIMARY KEY (scope_key, name)
) STRICT;

CREATE TABLE idempotency_keys (
    principal   TEXT    NOT NULL,
    operation   TEXT    NOT NULL,
    idem_key    TEXT    NOT NULL,
    fingerprint TEXT    NOT NULL,
    response    TEXT,
    created_at  INTEGER NOT NULL,
    expires_at  INTEGER NOT NULL,
    PRIMARY KEY (principal, operation, idem_key)
) STRICT;
CREATE INDEX idx_idempotency_expiry ON idempotency_keys (expires_at);

-- Artifact METADATA only. Bytes live in craft-artifacts (PRD 04 9.3); a row never holds content.
CREATE TABLE artifacts (
    id         BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    session_id BLOB    NOT NULL CHECK (length(session_id) = 16),
    sha256     TEXT,
    media_type TEXT    NOT NULL,
    size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
    created_at INTEGER NOT NULL,
    revision   INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc        TEXT    NOT NULL
) STRICT;
CREATE INDEX idx_artifacts_session ON artifacts (session_id, created_at, id);
CREATE INDEX idx_artifacts_hash    ON artifacts (sha256) WHERE sha256 IS NOT NULL;

-- ---------------------------------------------------------------- catalogs (PRD 01 20.2)
-- Registry tables without a port yet: opaque bounded documents keyed by a stable text id.

CREATE TABLE agents (
    id TEXT NOT NULL PRIMARY KEY, name TEXT NOT NULL, created_at INTEGER NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1), doc TEXT NOT NULL
) STRICT;
CREATE TABLE agent_executions (
    id TEXT NOT NULL PRIMARY KEY, agent_id TEXT NOT NULL, session_id BLOB,
    created_at INTEGER NOT NULL, revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc TEXT NOT NULL
) STRICT;
CREATE INDEX idx_agent_executions_agent ON agent_executions (agent_id, created_at);
CREATE TABLE providers (
    id TEXT NOT NULL PRIMARY KEY, name TEXT NOT NULL, created_at INTEGER NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1), doc TEXT NOT NULL
) STRICT;
CREATE TABLE models (
    id TEXT NOT NULL PRIMARY KEY, provider_id TEXT NOT NULL REFERENCES providers (id),
    name TEXT NOT NULL, created_at INTEGER NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1), doc TEXT NOT NULL
) STRICT;
CREATE INDEX idx_models_provider ON models (provider_id);
CREATE TABLE tools (
    id TEXT NOT NULL PRIMARY KEY, name TEXT NOT NULL, created_at INTEGER NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1), doc TEXT NOT NULL
) STRICT;
CREATE TABLE skills (
    id TEXT NOT NULL PRIMARY KEY, name TEXT NOT NULL, created_at INTEGER NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1), doc TEXT NOT NULL
) STRICT;
CREATE TABLE workflows (
    id TEXT NOT NULL PRIMARY KEY, name TEXT NOT NULL, created_at INTEGER NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1), doc TEXT NOT NULL
) STRICT;

-- PRD 01 20.2 names the migration table `schema_migrations`; sqlx keeps its own bookkeeping in
-- `_sqlx_migrations` (version, checksum, success, installed_on). Expose it under the PRD name.
CREATE VIEW schema_migrations AS
    SELECT version, description, success, installed_on, checksum, execution_time
    FROM _sqlx_migrations;
