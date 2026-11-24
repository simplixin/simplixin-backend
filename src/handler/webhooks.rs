//! Inbound webhooks (HMAC-verified, idempotent) and outbound actions.
use crate::{
    auth::AuthUser,
    error::{ApiError, ApiResult},
    service::tenancy,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State},
    http::HeaderMap,
};
use serde_json::{Value, json};
use sha2::Digest;
use uuid::Uuid;

pub async fn zernio(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<Value>> {
    let secret = state
        .config
        .zernio_webhook_secret
        .as_ref()
        .ok_or_else(|| ApiError::unavailable("ZERNIO_WEBHOOK_SECRET is not configured"))?;
    let signature = headers
        .get("x-zernio-signature")
        .or_else(|| headers.get("x-signature"))
        .and_then(|v| v.to_str().ok());
    let provider = state.providers.default_provider();
    let event = provider
        .verify_webhook(secret, &body, signature)
        .await?
        .ok_or_else(|| ApiError::bad_request("Unrecognized webhook payload"))?;
    if event.event_id.is_empty() {
        return Err(ApiError::bad_request("Webhook event id is required"));
    }
    let inserted = sqlx::query(
        r#"insert into public.provider_webhook_receipts
              (provider_code, event_id, event_type, workspace_id, payload_hash, metadata)
           values ($1, $2, $3, $4, $5, $6)
           on conflict (provider_code, event_id) do nothing"#,
    )
    .bind("zernio")
    .bind(&event.event_id)
    .bind(&event.event_type)
    .bind(event.workspace_id)
    .bind(hex::encode(sha2::Sha256::digest(&body)))
    .bind(json!({"occurred_at": event.occurred_at}))
    .execute(&state.pool)
    .await?;
    if inserted.rows_affected() == 0 {
        return Ok(Json(json!({"received": true, "duplicate": true})));
    }
    let external_post_id = event
        .payload
        .get("post_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let payload = event.payload;
    let mut tx = tenancy::scoped_tx(&state.pool, Uuid::nil(), event.workspace_id).await?;
    sqlx::query(
        r#"insert into public.social_post_events (workspace_id, post_id, event_type, provider_code, payload)
           select $1, p.id, $2, 'zernio', $3
           from public.social_posts p
           where p.workspace_id = $1 and p.external_post_id = $4 limit 1"#,
    )
    .bind(event.workspace_id.unwrap_or_default())
    .bind(&event.event_type)
    .bind(payload)
    .bind(external_post_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"received": true})))
}

pub async fn payment(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<Value>> {
    let signature = headers
        .get("x-webhook-signature")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| ApiError::unauthorized("Missing webhook signature"))?;
    let secret: Option<String> = sqlx::query_scalar(
        "select value from private.secrets where name = 'payment_webhook_secret'",
    )
    .fetch_optional(&state.pool)
    .await?;
    let secret =
        secret.ok_or_else(|| ApiError::unavailable("Payment webhook is not configured"))?;
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    use subtle::ConstantTimeEq;
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
        .map_err(|_| ApiError::internal("Invalid webhook secret"))?;
    mac.update(&body);
    let expected = hex::encode(mac.finalize().into_bytes());
    if expected.as_bytes().ct_eq(signature.as_bytes()).unwrap_u8() != 1 {
        return Err(ApiError::unauthorized("Invalid webhook signature"));
    }
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("Invalid webhook payload"))?;
    let event_id = payload
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad_request("Webhook event id is required"))?;
    let inserted = sqlx::query(
        r#"insert into public.provider_webhook_receipts
              (provider_code, event_id, event_type, payload_hash)
           values ('payment', $1, $2, $3)
           on conflict (provider_code, event_id) do nothing"#,
    )
    .bind(event_id)
    .bind(
        payload
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("unknown"),
    )
    .bind(hex::encode(sha2::Sha256::digest(&body)))
    .execute(&state.pool)
    .await?;
    Ok(Json(json!({
        "received": true,
        "duplicate": inserted.rows_affected() == 0,
        "queued": true,
    })))
}

pub async fn queue_action(
    State(state): State<AppState>,
    user: AuthUser,
    Path((id, action)): Path<(Uuid, String)>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let exists: bool = sqlx::query_scalar(
        "select exists(select 1 from public.webhooks where id = $1 and workspace_id = $2)",
    )
    .bind(id)
    .bind(workspace.workspace_id)
    .fetch_one(&state.pool)
    .await?;
    if !exists {
        return Err(ApiError::not_found("Webhook not found"));
    }
    let key = format!("webhook-action:{id}:{action}");
    let job_id: Uuid = sqlx::query_scalar(
        r#"insert into public.job_runs (workspace_id, definition_name, idempotency_key, payload)
           values ($1, 'dispatch_webhook', $2, $3)
           on conflict (idempotency_key) do update set id = job_runs.id
           returning id"#,
    )
    .bind(workspace.workspace_id)
    .bind(&key)
    .bind(json!({"kind": action, "webhook_id": id}))
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(
        json!({"queued": true, "status": "queued", "job_id": job_id}),
    ))
}
