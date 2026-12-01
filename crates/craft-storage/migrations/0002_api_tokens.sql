-- craft schema version 2: durable API tokens.
--
-- Additive only: one new table and its indexes; no existing table or row changes, so a
-- version 1 database upgrades in place and a failed upgrade rolls back as a whole (sqlx runs
-- every migration in its own transaction).
--
-- A row never holds a token or a secret: `salt` is random per row and `digest` is
-- SHA-256(salt || secret), computed by the server (craft-server auth). `id` is the public
-- record id (`tok_<32 hex>`). Configuration-declared tokens (`source = 'config'`) carry the
-- non-secret configuration path that declared them in `source_ref`, unique among them.
CREATE TABLE api_tokens (
    id           TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 1 AND 64),
    user_id      BLOB    NOT NULL CHECK (length(user_id) = 16),
    name         TEXT    NOT NULL CHECK (length(name) <= 512),
    scopes       TEXT    NOT NULL,
    source       TEXT    NOT NULL CHECK (source IN ('api', 'config')),
    source_ref   TEXT,
    salt         BLOB    NOT NULL CHECK (length(salt) BETWEEN 16 AND 64),
    digest       BLOB    NOT NULL CHECK (length(digest) = 32),
    created_at   INTEGER NOT NULL,
    expires_at   INTEGER,
    revoked_at   INTEGER,
    last_used_at INTEGER,
    CHECK ((source = 'config') = (source_ref IS NOT NULL))
) STRICT;
-- auth.token.list for one user.
CREATE INDEX idx_api_tokens_user ON api_tokens (user_id, created_at, id);
-- One row per configuration reference.
CREATE UNIQUE INDEX ux_api_tokens_config_ref ON api_tokens (source_ref) WHERE source = 'config';
