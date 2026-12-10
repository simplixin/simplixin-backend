//! Realtime outbox. Handlers insert rows; the SSE layer streams them to
//! authorized workspace members.
use crate::error::ApiResult;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

pub async fn publish(
    pool: &PgPool,
    workspace_id: Uuid,
    event_type: &str,
    payload: Value,
) -> ApiResult<()> {
    sqlx::query(
        r#"insert into public.realtime_events (workspace_id, event_type, payload)
           values ($1, $2, $3)"#,
    )
    .bind(workspace_id)
    .bind(event_type)
    .bind(payload)
    .execute(pool)
    .await?;
    Ok(())
}
