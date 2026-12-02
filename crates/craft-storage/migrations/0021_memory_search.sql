-- craft-storage schema, version 21: full-text search over agentic memory (WP12 T4,
-- docs/architecture/memory.md §Search).
--
-- Purely additive: one FTS5 virtual table kept in step with `memory_entries` by triggers, plus a
-- backfill of the entries that exist when the migration runs (an upgraded database is searchable
-- at once). Requires version 20 (memory_entries); it changes no existing table or row.
--
-- The index holds the **active** entries only: a tombstone (status 'deleted') is removed, a
-- restore re-adds it. Columns: name, description and body are indexed (ranked 5 : 3 : 1 by the
-- search query's bm25 weights); `memory_id` is stored unindexed and joins back to
-- `memory_entries`. Rows are keyed by `memory_id`, not by rowid: `memory_entries` has a BLOB
-- primary key, so its implicit rowid may change on VACUUM.
--
-- The index stores a copy of the active text (FTS5 `snippet` and ranking need it). Deleting an
-- entry row (purge) deletes its index row through `memory_search_ad`, so a purge never leaves a
-- body behind in the index.

CREATE VIRTUAL TABLE memory_search USING fts5(
    name,
    description,
    body,
    memory_id UNINDEXED,
    tokenize = 'unicode61 remove_diacritics 2'
);

CREATE TRIGGER memory_search_ai AFTER INSERT ON memory_entries
WHEN new.status = 'active'
BEGIN
    INSERT INTO memory_search (name, description, body, memory_id)
    VALUES (
        new.name,
        json_extract(new.doc, '$.description'),
        json_extract(new.doc, '$.body'),
        new.memory_id
    );
END;

CREATE TRIGGER memory_search_au AFTER UPDATE ON memory_entries
BEGIN
    DELETE FROM memory_search WHERE memory_id = old.memory_id;
    INSERT INTO memory_search (name, description, body, memory_id)
    SELECT
        new.name,
        json_extract(new.doc, '$.description'),
        json_extract(new.doc, '$.body'),
        new.memory_id
    WHERE new.status = 'active';
END;

CREATE TRIGGER memory_search_ad AFTER DELETE ON memory_entries
BEGIN
    DELETE FROM memory_search WHERE memory_id = old.memory_id;
END;

-- Backfill: entries written before this version.
INSERT INTO memory_search (name, description, body, memory_id)
SELECT
    name,
    json_extract(doc, '$.description'),
    json_extract(doc, '$.body'),
    memory_id
FROM memory_entries
WHERE status = 'active';
