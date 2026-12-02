//! Usage accounting, configuration documents, API idempotency keys and artifact metadata.

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use craft_application::ports::{
    ConfigScope, ConfigStore, IdempotencyRecord, IdempotencyScope, IdempotencyState,
    IdempotencyStore, Page, PageCursor, PageRequest, PortError, PortResult, Revision,
    SortDirection, UsageRepo, Versioned,
};
use craft_domain::entities::{Artifact, UsageRecord, UsageTotals};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{ArtifactId, ProviderInvocationId, SessionId, TurnId};
use futures::TryStreamExt;
use sqlx::Row;

use crate::codec::{DbId, Val, from_doc, from_ts, to_doc, ts};
use crate::error::{corrupt, db};
use crate::store::SqliteStore;
use crate::stored::{KeyKind, Keyset, keyset_page, load, upsert};

// ---------------------------------------------------------------------------------------------
// Usage
// ---------------------------------------------------------------------------------------------

#[async_trait]
impl UsageRepo for SqliteStore {
    async fn record(
        &self,
        record: UsageRecord,
        invocation: Option<ProviderInvocationId>,
    ) -> PortResult<bool> {
        let env = self.env();
        let doc = to_doc("usage record", &record, env.max_doc)?;
        let recorded_at = ts(record.recorded_at)?;
        let mut tx = self.begin_write().await?;
        let r = async {
            if let Some(inv) = invocation {
                let seen: Option<i64> =
                    sqlx::query_scalar("SELECT 1 FROM usage_records WHERE invocation_id = ?")
                        .bind(inv.to_db())
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(db)?;
                if seen.is_some() {
                    return Ok(false);
                }
            }
            sqlx::query(
                "INSERT INTO usage_records (session_id, turn_id, invocation_id, provider_id, \
                 model_id, recorded_at, doc) VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(record.session_id.to_db())
            .bind(record.turn_id.map(DbId::to_db))
            .bind(invocation.map(DbId::to_db))
            .bind(record.provider_id.to_string())
            .bind(record.model_id.to_string())
            .bind(recorded_at)
            .bind(doc)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            Ok(true)
        }
        .await;
        tx.finish(r).await
    }

    async fn totals_for_session(&self, session: &SessionId) -> PortResult<UsageTotals> {
        self.totals("session_id", session.to_db()).await
    }

    async fn totals_for_turn(&self, turn: &TurnId) -> PortResult<UsageTotals> {
        self.totals("turn_id", turn.to_db()).await
    }

    async fn list_by_session(
        &self,
        session: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<UsageRecord>> {
        let after: i64 = match &page.cursor {
            None => 0,
            Some(c) => c
                .as_str()
                .parse()
                .map_err(|_| PortError::Constraint("malformed page cursor".to_owned()))?,
        };
        let limit = page.effective_limit();
        let mut c = self.read_conn().await?;
        let rows = sqlx::query(
            "SELECT seq, doc FROM usage_records WHERE session_id = ? AND seq > ? \
             ORDER BY seq LIMIT ?",
        )
        .bind(session.to_db())
        .bind(after)
        .bind(i64::try_from(limit + 1).unwrap_or(i64::MAX))
        .fetch_all(&mut *c)
        .await
        .map_err(db)?;
        let more = rows.len() > limit;
        let mut items = Vec::new();
        let mut last = after;
        for row in rows.iter().take(limit) {
            last = row.try_get("seq").map_err(db)?;
            let doc: String = row.try_get("doc").map_err(db)?;
            items.push(from_doc::<UsageRecord>("usage record", &doc)?);
        }
        Ok(Page {
            items,
            next_cursor: more.then(|| PageCursor::new(last.to_string())),
        })
    }
}

impl SqliteStore {
    async fn totals(&self, column: &'static str, id: Vec<u8>) -> PortResult<UsageTotals> {
        let mut c = self.read_conn().await?;
        let sql = format!("SELECT doc FROM usage_records WHERE {column} = ?");
        let mut totals = UsageTotals::default();
        let mut rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch(&mut *c);
        while let Some(row) = rows.try_next().await.map_err(db)? {
            let doc: String = row.try_get("doc").map_err(db)?;
            totals.add(&from_doc::<UsageRecord>("usage record", &doc)?);
        }
        Ok(totals)
    }
}

// ---------------------------------------------------------------------------------------------
// Configuration documents
// ---------------------------------------------------------------------------------------------

fn scope_text(scope: &ConfigScope) -> String {
    match scope {
        ConfigScope::Global => "global".to_owned(),
        ConfigScope::Project(p) => format!("project:{p}"),
        ConfigScope::Session(s) => format!("session:{s}"),
    }
}

fn validate_config_key(key: &str) -> PortResult<()> {
    let ok = !key.is_empty()
        && key.len() <= 128
        && key.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        });
    if ok {
        Ok(())
    } else {
        Err(PortError::Constraint(format!(
            "invalid config key `{key}`: use 1-128 chars of [a-z0-9._-]"
        )))
    }
}

fn revision_of_row(raw: i64) -> PortResult<Revision> {
    u64::try_from(raw)
        .ok()
        .filter(|r| *r >= 1)
        .map(Revision::from_raw)
        .ok_or_else(|| corrupt("revision"))
}

#[async_trait]
impl ConfigStore for SqliteStore {
    async fn get(
        &self,
        scope: &ConfigScope,
        key: &str,
    ) -> PortResult<Option<Versioned<serde_json::Value>>> {
        let mut c = self.read_conn().await?;
        let row = sqlx::query(
            "SELECT revision, value FROM configuration WHERE scope_key = ? AND name = ?",
        )
        .bind(scope_text(scope))
        .bind(key)
        .fetch_optional(&mut *c)
        .await
        .map_err(db)?;
        row.map(|r| decode_config(&r)).transpose()
    }

    async fn put(
        &self,
        scope: &ConfigScope,
        key: &str,
        value: serde_json::Value,
        expected: Option<Revision>,
    ) -> PortResult<Revision> {
        validate_config_key(key)?;
        let env = self.env();
        let text = to_doc("config document", &value, env.max_doc)?;
        let now = ts(self.now())?;
        let (scope_key, key) = (scope_text(scope), key.to_owned());
        let mut tx = self.begin_write().await?;
        let r = async {
            let stored: Option<i64> =
                sqlx::query_scalar("SELECT revision FROM configuration WHERE scope_key = ? AND name = ?")
                    .bind(&scope_key)
                    .bind(&key)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db)?;
            let stored = stored.map(revision_of_row).transpose()?;
            match (expected, stored) {
                (None, None) => {}
                (None, Some(have)) => {
                    return Err(PortError::conflict("config", "no document", have));
                }
                (Some(want), None) => {
                    return Err(PortError::conflict("config", want, "no document"));
                }
                (Some(want), Some(have)) if want != have => {
                    return Err(PortError::conflict("config", want, have));
                }
                (Some(_), Some(_)) => {}
            }
            let revision = stored.map_or(Revision::INITIAL, Revision::next);
            sqlx::query(
                "INSERT INTO configuration (scope_key, name, revision, updated_at, value) \
                 VALUES (?1, ?2, ?3, ?4, ?5) \
                 ON CONFLICT (scope_key, name) DO UPDATE SET revision = ?3, updated_at = ?4, value = ?5",
            )
            .bind(&scope_key)
            .bind(&key)
            .bind(i64::try_from(revision.get()).unwrap_or(i64::MAX))
            .bind(now)
            .bind(text)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            Ok(revision)
        }
        .await;
        tx.finish(r).await
    }

    async fn delete(&self, scope: &ConfigScope, key: &str) -> PortResult<()> {
        let (scope_key, key) = (scope_text(scope), key.to_owned());
        let mut tx = self.begin_write().await?;
        let r: PortResult<()> = async {
            sqlx::query("DELETE FROM configuration WHERE scope_key = ? AND name = ?")
                .bind(scope_key)
                .bind(key)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            Ok(())
        }
        .await;
        tx.finish(r).await
    }

    async fn list(
        &self,
        scope: &ConfigScope,
    ) -> PortResult<Vec<(String, Versioned<serde_json::Value>)>> {
        let mut c = self.read_conn().await?;
        let rows = sqlx::query(
            "SELECT name, revision, value FROM configuration WHERE scope_key = ? ORDER BY name",
        )
        .bind(scope_text(scope))
        .fetch_all(&mut *c)
        .await
        .map_err(db)?;
        rows.iter()
            .map(|r| {
                Ok((
                    r.try_get::<String, _>("name").map_err(db)?,
                    decode_config(r)?,
                ))
            })
            .collect()
    }
}

fn decode_config(row: &sqlx::sqlite::SqliteRow) -> PortResult<Versioned<serde_json::Value>> {
    let revision = revision_of_row(row.try_get("revision").map_err(db)?)?;
    let text: String = row.try_get("value").map_err(db)?;
    Ok(Versioned::new(
        revision,
        from_doc("config document", &text)?,
    ))
}

// ---------------------------------------------------------------------------------------------
// Idempotency keys
// ---------------------------------------------------------------------------------------------

fn decode_idem(row: &sqlx::sqlite::SqliteRow) -> PortResult<IdempotencyRecord> {
    let response: Option<String> = row.try_get("response").map_err(db)?;
    Ok(IdempotencyRecord {
        fingerprint: row.try_get("fingerprint").map_err(db)?,
        response: response
            .map(|t| from_doc::<serde_json::Value>("idempotency response", &t))
            .transpose()?,
        created_at: from_ts(row.try_get("created_at").map_err(db)?),
        expires_at: from_ts(row.try_get("expires_at").map_err(db)?),
    })
}

#[async_trait]
impl IdempotencyStore for SqliteStore {
    async fn begin(
        &self,
        scope: &IdempotencyScope,
        key: &IdempotencyKey,
        fingerprint: &str,
        now: DateTime<Utc>,
        ttl: Duration,
    ) -> PortResult<IdempotencyState> {
        let (principal, operation, key, fingerprint) = (
            scope.principal.clone(),
            scope.operation.clone(),
            key.as_str().to_owned(),
            fingerprint.to_owned(),
        );
        let (now_ns, expires_ns) = (ts(now)?, ts(now + ttl)?);
        let mut tx = self.begin_write().await?;
        let r = async {
            let row = sqlx::query(
                "SELECT fingerprint, response, created_at, expires_at FROM idempotency_keys \
                 WHERE principal = ? AND operation = ? AND idem_key = ?",
            )
            .bind(&principal)
            .bind(&operation)
            .bind(&key)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
            if let Some(row) = row {
                let rec = decode_idem(&row)?;
                if rec.expires_at > now {
                    if rec.fingerprint != fingerprint {
                        return Ok(IdempotencyState::FingerprintMismatch);
                    }
                    return Ok(match rec.response {
                        Some(r) => IdempotencyState::Replay(r),
                        None => IdempotencyState::InFlight,
                    });
                }
            }
            sqlx::query(
                "INSERT INTO idempotency_keys (principal, operation, idem_key, fingerprint, \
                 response, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6) \
                 ON CONFLICT (principal, operation, idem_key) DO UPDATE SET fingerprint = ?4, \
                 response = NULL, created_at = ?5, expires_at = ?6",
            )
            .bind(&principal)
            .bind(&operation)
            .bind(&key)
            .bind(&fingerprint)
            .bind(now_ns)
            .bind(expires_ns)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            Ok(IdempotencyState::Started)
        }
        .await;
        tx.finish(r).await
    }

    async fn complete(
        &self,
        scope: &IdempotencyScope,
        key: &IdempotencyKey,
        response: serde_json::Value,
        _now: DateTime<Utc>,
    ) -> PortResult<()> {
        let env = self.env();
        let text = to_doc("idempotency response", &response, env.max_doc)?;
        let (principal, operation, key) = (
            scope.principal.clone(),
            scope.operation.clone(),
            key.clone(),
        );
        let mut tx = self.begin_write().await?;
        let r: PortResult<()> = async {
            let n = sqlx::query(
                "UPDATE idempotency_keys SET response = ? \
                 WHERE principal = ? AND operation = ? AND idem_key = ?",
            )
            .bind(text)
            .bind(&principal)
            .bind(&operation)
            .bind(key.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db)?
            .rows_affected();
            if n == 0 {
                return Err(PortError::not_found("idempotency_key", &key));
            }
            Ok(())
        }
        .await;
        tx.finish(r).await
    }

    async fn abandon(&self, scope: &IdempotencyScope, key: &IdempotencyKey) -> PortResult<()> {
        let (principal, operation, key) = (
            scope.principal.clone(),
            scope.operation.clone(),
            key.as_str().to_owned(),
        );
        let mut tx = self.begin_write().await?;
        let r: PortResult<()> = async {
            sqlx::query(
                "DELETE FROM idempotency_keys WHERE principal = ? AND operation = ? \
                 AND idem_key = ? AND response IS NULL",
            )
            .bind(principal)
            .bind(operation)
            .bind(key)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            Ok(())
        }
        .await;
        tx.finish(r).await
    }

    async fn get(
        &self,
        scope: &IdempotencyScope,
        key: &IdempotencyKey,
        now: DateTime<Utc>,
    ) -> PortResult<Option<IdempotencyRecord>> {
        let mut c = self.read_conn().await?;
        let row = sqlx::query(
            "SELECT fingerprint, response, created_at, expires_at FROM idempotency_keys \
             WHERE principal = ? AND operation = ? AND idem_key = ? AND expires_at > ?",
        )
        .bind(&scope.principal)
        .bind(&scope.operation)
        .bind(key.as_str())
        .bind(ts(now)?)
        .fetch_optional(&mut *c)
        .await
        .map_err(db)?;
        row.as_ref().map(decode_idem).transpose()
    }

    async fn purge_expired(&self, now: DateTime<Utc>) -> PortResult<u64> {
        let cutoff = ts(now)?;
        let mut tx = self.begin_write().await?;
        let r = async {
            Ok(
                sqlx::query("DELETE FROM idempotency_keys WHERE expires_at <= ?")
                    .bind(cutoff)
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?
                    .rows_affected(),
            )
        }
        .await;
        tx.finish(r).await
    }
}

// ---------------------------------------------------------------------------------------------
// Artifact metadata (bytes live in craft-artifacts; see docs/architecture/persistence.md)
// ---------------------------------------------------------------------------------------------

impl SqliteStore {
    /// Record (or replace) the metadata row of an artifact. The blob itself is **not** stored
    /// here: `craft-application`'s `ArtifactStore` is a content-addressed blob port implemented
    /// by `craft-artifacts`; this table only holds the references the transcript and the
    /// replay manifests point at (PRD 04 9.3).
    pub async fn put_artifact(&self, artifact: &Artifact) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = upsert(&mut tx, env, artifact).await.map(|_| ());
        tx.finish(r).await
    }

    /// Fetch artifact metadata.
    pub async fn get_artifact(&self, id: &ArtifactId) -> PortResult<Artifact> {
        let mut c = self.read_conn().await?;
        Ok(load::<Artifact>(&mut c, *id).await?.value)
    }

    /// Artifacts of a session, oldest first.
    pub async fn list_artifacts(
        &self,
        session: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<Artifact>> {
        let mut c = self.read_conn().await?;
        let p = keyset_page::<Artifact>(
            &mut c,
            Keyset {
                table: "artifacts",
                key: "created_at",
                kind: KeyKind::Int,
                filter: "session_id = ?".to_owned(),
                binds: vec![Val::Blob(session.to_db())],
                direction: SortDirection::Ascending,
            },
            page,
        )
        .await?;
        Ok(p.map(|v| v.value))
    }
}
