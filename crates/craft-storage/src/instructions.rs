//! Durable on-demand instruction activations (migration 0022, WP12 T2).

use async_trait::async_trait;
use craft_application::ports::{
    ActivationKind, InstructionActivation, InstructionActivationRepo, PortError, PortResult,
};
use craft_domain::ids::{SessionId, TurnId};
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::codec::{DbId, from_ts, ts};
use crate::error::{corrupt, db};
use crate::store::SqliteStore;

fn activation_from_row(row: &SqliteRow) -> PortResult<InstructionActivation> {
    let kind: String = row.try_get("kind").map_err(db)?;
    let turn: Option<Vec<u8>> = row.try_get("turn_id").map_err(db)?;
    let item: Option<i64> = row.try_get("activated_at_item").map_err(db)?;
    Ok(InstructionActivation {
        session_id: SessionId::from_db(&row.try_get::<Vec<u8>, _>("session_id").map_err(db)?)?,
        path: row.try_get("path").map_err(db)?,
        kind: ActivationKind::parse(&kind).ok_or_else(|| corrupt("instruction activation kind"))?,
        sha256: row.try_get("sha256").map_err(db)?,
        trigger: row.try_get("trigger_path").map_err(db)?,
        tool_name: row.try_get("tool_name").map_err(db)?,
        turn_id: turn.map(|t| TurnId::from_db(&t)).transpose()?,
        activated_at_item: item
            .map(|i| u64::try_from(i).map_err(|_| corrupt("instruction activation ordinal")))
            .transpose()?,
        activated_at: from_ts(row.try_get("activated_at").map_err(db)?),
    })
}

#[async_trait]
impl InstructionActivationRepo for SqliteStore {
    async fn record_activation(&self, a: &InstructionActivation) -> PortResult<bool> {
        let at = ts(a.activated_at)?;
        let item = a
            .activated_at_item
            .map(i64::try_from)
            .transpose()
            .map_err(|_| PortError::Constraint("item ordinal out of range".to_owned()))?;
        let mut tx = self.begin_write().await?;
        let r = async {
            let done = sqlx::query(
                "INSERT INTO instruction_activations (session_id, path, kind, sha256, \
                 trigger_path, tool_name, turn_id, activated_at_item, activated_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT (session_id, path) DO NOTHING",
            )
            .bind(a.session_id.to_db())
            .bind(&a.path)
            .bind(a.kind.as_str())
            .bind(&a.sha256)
            .bind(&a.trigger)
            .bind(&a.tool_name)
            .bind(a.turn_id.map(|t| t.to_db()))
            .bind(item)
            .bind(at)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            Ok(done.rows_affected() > 0)
        }
        .await;
        tx.finish(r).await
    }

    async fn list_activations(
        &self,
        session: &SessionId,
    ) -> PortResult<Vec<InstructionActivation>> {
        let mut c = self.read_conn().await?;
        let rows = sqlx::query(
            "SELECT session_id, path, kind, sha256, trigger_path, tool_name, turn_id, \
             activated_at_item, activated_at FROM instruction_activations \
             WHERE session_id = ? ORDER BY seq",
        )
        .bind(session.to_db())
        .fetch_all(&mut *c)
        .await
        .map_err(db)?;
        rows.iter().map(activation_from_row).collect()
    }
}
