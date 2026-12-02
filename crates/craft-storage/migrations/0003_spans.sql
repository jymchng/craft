-- craft-storage schema, version 3: the local trace store (PRD 04 6.2, 12.5).
--
-- Independent of every other migration: it only adds one table and its indexes, so it applies
-- cleanly on top of version 1 or version 2 and is never needed by them.
--
-- One row per span. Identity is the W3C pair (trace_id, span_id), stored as the canonical
-- lowercase hex text (32 and 16 characters). `doc` is the serialised `SpanRecord`; the typed
-- columns exist for lookups and ordering only and are derived from it inside the same
-- transaction (ADR 0012). Spans hold correlation and timing data, never content.
--
-- Soft reference (no FOREIGN KEY, on purpose): spans -> sessions. Spans are diagnostic data
-- with their own retention category (`traces`) and may outlive the session record.

CREATE TABLE spans (
    trace_id       TEXT    NOT NULL CHECK (length(trace_id) = 32),
    span_id        TEXT    NOT NULL CHECK (length(span_id) = 16),
    parent_span_id TEXT    CHECK (parent_span_id IS NULL OR length(parent_span_id) = 16),
    session_id     BLOB    CHECK (session_id IS NULL OR length(session_id) = 16),
    name           TEXT    NOT NULL,
    status         TEXT    NOT NULL,
    started_at     INTEGER NOT NULL,
    ended_at       INTEGER,
    revision       INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    doc            TEXT    NOT NULL,
    PRIMARY KEY (trace_id, span_id)
) STRICT;
CREATE INDEX idx_spans_trace   ON spans (trace_id, started_at, span_id);
CREATE INDEX idx_spans_span    ON spans (span_id);
CREATE INDEX idx_spans_parent  ON spans (trace_id, parent_span_id, started_at, span_id)
    WHERE parent_span_id IS NOT NULL;
CREATE INDEX idx_spans_session ON spans (session_id, started_at, trace_id, span_id)
    WHERE session_id IS NOT NULL;
