//! Entitlements are resolved from the database, never from code constants.
use crate::error::{ApiError, ApiResult};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

pub async fn check(
    pool: &PgPool,
    user_id: Uuid,
    workspace_id: Uuid,
    code: &str,
) -> ApiResult<Value> {
    let mut tx = pool.begin().await?;
    sqlx::query("select set_config('app.user_id', $1, true)")
        .bind(user_id.to_string())
        .execute(&mut *tx)
        .await?;
    let decision: Value = sqlx::query_scalar("select public.has_entitlement($1, $2)")
        .bind(workspace_id)
        .bind(code)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(decision)
}

pub async fn require(
    pool: &PgPool,
    user_id: Uuid,
    workspace_id: Uuid,
    code: &str,
) -> ApiResult<()> {
    let decision = check(pool, user_id, workspace_id, code).await?;
    if decision
        .get("allowed")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        Ok(())
    } else {
        Err(ApiError::forbidden(format!(
            "Feature '{code}' is not available for this workspace"
        ))
        .with_details(decision))
    }
}

pub async fn list(pool: &PgPool, user_id: Uuid, workspace_id: Uuid) -> ApiResult<Vec<Value>> {
    let mut tx = pool.begin().await?;
    sqlx::query("select set_config('app.user_id', $1, true)")
        .bind(user_id.to_string())
        .execute(&mut *tx)
        .await?;
    let rows = sqlx::query_as::<_, (String, Value, String)>(
        "select code, value, source from public.get_entitlements($1)",
    )
    .bind(workspace_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|(code, value, source)| serde_json::json!({"code": code, "value": value, "source": source}))
        .collect())
}
