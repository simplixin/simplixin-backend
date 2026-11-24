//! Stable idempotency keys for side-effecting operations.
use crate::error::{ApiError, ApiResult};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

pub fn request_hash(body: &[u8]) -> String {
    hex::encode(Sha256::digest(body))
}

/// Claim a key before performing a side effect. Returns true only for the
/// first caller; later callers must return the stored response instead.
pub async fn claim(
    pool: &PgPool,
    scope: &str,
    key: &str,
    workspace_id: Option<Uuid>,
    request_hash: &str,
) -> ApiResult<bool> {
    let result = sqlx::query(
        r#"insert into private.idempotency_keys (key, scope, workspace_id, request_hash)
           values ($1, $2, $3, $4) on conflict (key) do nothing"#,
    )
    .bind(key)
    .bind(scope)
    .bind(workspace_id)
    .bind(request_hash)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn complete(
    pool: &PgPool,
    scope: &str,
    key: &str,
    response: serde_json::Value,
) -> ApiResult<()> {
    sqlx::query(
        "update private.idempotency_keys set status = 'completed', response = $1, completed_at = now()
         where key = $2 and scope = $3",
    )
    .bind(response)
    .bind(key)
    .bind(scope)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn stored_response(
    pool: &PgPool,
    scope: &str,
    key: &str,
) -> ApiResult<Option<serde_json::Value>> {
    let row: Option<serde_json::Value> = sqlx::query_scalar(
        "select response from private.idempotency_keys where key = $1 and scope = $2",
    )
    .bind(key)
    .bind(scope)
    .fetch_optional(pool)
    .await?;
    match row {
        Some(value) if !value.is_null() => Ok(Some(value)),
        _ => Err(ApiError::conflict(
            "Idempotency key was already used with a different request",
        )),
    }
}
