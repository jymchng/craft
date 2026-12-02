//! [`ApiTokenRepo`]: durable API token records (schema version 2, `api_tokens`).
//!
//! Rows hold a per-row salt and the digest computed by the server, never a token. Scopes are a
//! JSON array of strings. Errors never echo stored values.

use std::collections::BTreeSet;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_application::ports::{
    ApiTokenRecord, ApiTokenRepo, ApiTokenSource, PortError, PortResult,
};
use craft_domain::ids::UserId;
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::codec::{DbId, from_ts, ts};
use crate::error::{corrupt, db};
use crate::store::SqliteStore;

const ENTITY: &str = "api_token";

const COLUMNS: &str = "id, user_id, name, scopes, source, source_ref, salt, digest, \
                       created_at, expires_at, revoked_at, last_used_at";

/// Column values of one record, validated before they are bound.
struct Encoded {
    id: String,
    user: Vec<u8>,
    name: String,
    scopes: String,
    source: &'static str,
    source_ref: Option<String>,
    salt: Vec<u8>,
    digest: Vec<u8>,
    created_at: i64,
    expires_at: Option<i64>,
    revoked_at: Option<i64>,
    last_used_at: Option<i64>,
}

fn opt_ts(t: Option<DateTime<Utc>>) -> PortResult<Option<i64>> {
    t.map(ts).transpose()
}

fn encode(r: &ApiTokenRecord) -> PortResult<Encoded> {
    if r.digest.len() != 32 || !(16..=64).contains(&r.salt.len()) {
        return Err(PortError::Constraint(
            "api token digest must be 32 bytes and its salt 16 to 64 bytes".to_owned(),
        ));
    }
    let scopes = serde_json::to_string(&r.scopes)
        .map_err(|_| PortError::Constraint("api token scopes cannot be encoded".to_owned()))?;
    let (source, source_ref) = match &r.source {
        ApiTokenSource::Api => ("api", None),
        ApiTokenSource::Config { reference } => ("config", Some(reference.clone())),
    };
    Ok(Encoded {
        id: r.id.clone(),
        user: r.user_id.to_db(),
        name: r.name.clone(),
        scopes,
        source,
        source_ref,
        salt: r.salt.clone(),
        digest: r.digest.clone(),
        created_at: ts(r.created_at)?,
        expires_at: opt_ts(r.expires_at)?,
        revoked_at: opt_ts(r.revoked_at)?,
        last_used_at: opt_ts(r.last_used_at)?,
    })
}

fn decode(row: &SqliteRow) -> PortResult<ApiTokenRecord> {
    let get_ts = |name: &str| -> PortResult<Option<DateTime<Utc>>> {
        Ok(row
            .try_get::<Option<i64>, _>(name)
            .map_err(db)?
            .map(from_ts))
    };
    let user: Vec<u8> = row.try_get("user_id").map_err(db)?;
    let scopes: String = row.try_get("scopes").map_err(db)?;
    let scopes: BTreeSet<String> =
        serde_json::from_str(&scopes).map_err(|_| corrupt("api token scopes"))?;
    let source: String = row.try_get("source").map_err(db)?;
    let source_ref: Option<String> = row.try_get("source_ref").map_err(db)?;
    let source = match (source.as_str(), source_ref) {
        ("api", None) => ApiTokenSource::Api,
        ("config", Some(reference)) => ApiTokenSource::Config { reference },
        _ => return Err(corrupt("api token source")),
    };
    Ok(ApiTokenRecord {
        id: row.try_get("id").map_err(db)?,
        user_id: UserId::from_db(&user)?,
        name: row.try_get("name").map_err(db)?,
        scopes,
        source,
        salt: row.try_get("salt").map_err(db)?,
        digest: row.try_get("digest").map_err(db)?,
        created_at: from_ts(row.try_get("created_at").map_err(db)?),
        expires_at: get_ts("expires_at")?,
        revoked_at: get_ts("revoked_at")?,
        last_used_at: get_ts("last_used_at")?,
    })
}

impl SqliteStore {
    async fn insert_token(&self, r: &ApiTokenRecord, upsert: bool) -> PortResult<()> {
        let e = encode(r)?;
        let conflict = if upsert {
            " ON CONFLICT (id) DO UPDATE SET user_id = excluded.user_id, name = excluded.name, \
             scopes = excluded.scopes, source = excluded.source, \
             source_ref = excluded.source_ref, salt = excluded.salt, digest = excluded.digest, \
             created_at = excluded.created_at, expires_at = excluded.expires_at, \
             revoked_at = excluded.revoked_at, last_used_at = excluded.last_used_at"
        } else {
            ""
        };
        let sql = format!(
            "INSERT INTO api_tokens ({COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?){conflict}"
        );
        let mut tx = self.begin_write().await?;
        let r = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(e.id)
            .bind(e.user)
            .bind(e.name)
            .bind(e.scopes)
            .bind(e.source)
            .bind(e.source_ref)
            .bind(e.salt)
            .bind(e.digest)
            .bind(e.created_at)
            .bind(e.expires_at)
            .bind(e.revoked_at)
            .bind(e.last_used_at)
            .execute(&mut *tx)
            .await
            .map(|_| ())
            .map_err(|err| match db(err) {
                PortError::AlreadyExists { .. } => PortError::already_exists(ENTITY, &r.id),
                other => other,
            });
        tx.finish(r).await
    }
}

#[async_trait]
impl ApiTokenRepo for SqliteStore {
    async fn create(&self, record: ApiTokenRecord) -> PortResult<()> {
        self.insert_token(&record, false).await
    }

    async fn put(&self, record: ApiTokenRecord) -> PortResult<()> {
        self.insert_token(&record, true).await
    }

    async fn get(&self, id: &str) -> PortResult<ApiTokenRecord> {
        let mut c = self.read_conn().await?;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM api_tokens WHERE id = ?"
        )))
        .bind(id)
        .fetch_optional(&mut *c)
        .await
        .map_err(db)?
        .ok_or_else(|| PortError::not_found(ENTITY, id))?;
        decode(&row)
    }

    async fn list(&self) -> PortResult<Vec<ApiTokenRecord>> {
        let mut c = self.read_conn().await?;
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM api_tokens ORDER BY created_at, id"
        )))
        .fetch_all(&mut *c)
        .await
        .map_err(db)?;
        rows.iter().map(decode).collect()
    }

    async fn revoke(&self, id: &str, at: DateTime<Utc>) -> PortResult<bool> {
        let at = ts(at)?;
        let mut tx = self.begin_write().await?;
        let r = async {
            let exists: Option<Option<i64>> =
                sqlx::query_scalar("SELECT revoked_at FROM api_tokens WHERE id = ?")
                    .bind(id)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db)?;
            match exists {
                None => Err(PortError::not_found(ENTITY, id)),
                Some(Some(_)) => Ok(false),
                Some(None) => {
                    sqlx::query(
                        "UPDATE api_tokens SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL",
                    )
                    .bind(at)
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
                    Ok(true)
                }
            }
        }
        .await;
        tx.finish(r).await
    }

    async fn record_use(&self, id: &str, at: DateTime<Utc>) -> PortResult<()> {
        let at = ts(at)?;
        let mut tx = self.begin_write().await?;
        let r = async {
            let found = sqlx::query(
                "UPDATE api_tokens SET last_used_at = max(coalesce(last_used_at, ?), ?) \
                 WHERE id = ?",
            )
            .bind(at)
            .bind(at)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(db)?
            .rows_affected();
            if found == 0 {
                return Err(PortError::not_found(ENTITY, id));
            }
            Ok(())
        }
        .await;
        tx.finish(r).await
    }
}
