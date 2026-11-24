//! Publishing workflow: idempotent direct publish with 429 → R2 fallback.
use crate::{
    auth::AuthUser,
    error::{ApiError, ApiResult},
    provider::{ProviderContext, PublishDestination, PublishRequest, PublishResult},
    service::{idempotency, outbox, tenancy},
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct PublishPayload {
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub destinations: Vec<PublishDestination>,
}

pub async fn publish(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Json(payload): Json<PublishPayload>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let post: (String, Uuid, Option<String>, Option<Value>) = sqlx::query_as(
        r#"select content, social_account_id, idempotency_key, media
           from public.social_posts where id = $1 and workspace_id = $2"#,
    )
    .bind(id)
    .bind(workspace.workspace_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("Post not found"))?;

    let account: (String, String, String) = sqlx::query_as(
        r#"select provider_code, external_account_id, platform
           from public.social_accounts where id = $1 and workspace_id = $2"#,
    )
    .bind(post.1)
    .bind(workspace.workspace_id)
    .fetch_one(&state.pool)
    .await?;
    let profile_id = sqlx::query_scalar::<_, String>(
        r#"select external_profile_id from public.social_connections
           where workspace_id = $1 and provider_code = $2 order by created_at desc limit 1"#,
    )
    .bind(workspace.workspace_id)
    .bind(&account.0)
    .fetch_optional(&state.pool)
    .await?;

    let key = payload
        .idempotency_key
        .or(post.2)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let scope = format!("publish:{}", workspace.workspace_id);
    let request_body = json!({"post_id": id, "key": &key});
    let hash = idempotency::request_hash(request_body.to_string().as_bytes());
    if !idempotency::claim(
        &state.pool,
        &scope,
        &key,
        Some(workspace.workspace_id),
        &hash,
    )
    .await?
    {
        if let Some(response) = idempotency::stored_response(&state.pool, &scope, &key).await? {
            return Ok(Json(response));
        }
        // A claim exists but has no stored response — it is still in flight.
        return Err(ApiError::conflict(
            "Publish is already in progress for this key",
        ));
    }

    let mut destinations = if payload.destinations.is_empty() {
        vec![PublishDestination {
            account_id: account.1.clone(),
            platform: Some(account.2.clone()),
            content_type: None,
            content: Some(post.0.clone()),
            metadata: json!({}),
        }]
    } else {
        payload.destinations
    };
    for destination in &mut destinations {
        if destination.platform.is_none() {
            destination.platform = Some(account.2.clone());
        }
    }
    let request = PublishRequest {
        post_id: Some(id),
        workspace_id: workspace.workspace_id,
        content: post.0,
        destinations,
        media_urls: post
            .3
            .and_then(|m| m.as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|m| m.get("url").and_then(Value::as_str).map(str::to_string))
            .collect(),
        scheduled_at: None,
        idempotency_key: key.clone(),
        metadata: json!({}),
    };
    let ctx = ProviderContext {
        provider_code_override: Some(account.0.clone()),
        workspace_id: workspace.workspace_id,
        profile_id,
        access_token: None,
    };
    let provider = state.providers.get(&account.0)?;
    let result: PublishResult = provider.publish(&ctx, &request).await?;

    let fallback = result
        .provider_metadata
        .get("fallback")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if fallback {
        let object_key = format!(
            "workspaces/{}/publish-fallback/{}.json",
            workspace.workspace_id, key
        );
        state
            .storage
            .put_object(
                &object_key,
                json!({
                    "post_id": id,
                    "workspace_id": workspace.workspace_id,
                    "request": request,
                    "idempotency_key": key,
                }),
            )
            .await?;
        sqlx::query(
            r#"insert into public.publish_fallbacks
                  (workspace_id, post_id, provider_code, object_key, idempotency_key, request_payload)
               values ($1, $2, $3, $4, $5, $6)
               on conflict (bucket, object_key) do nothing"#,
        )
        .bind(workspace.workspace_id)
        .bind(id)
        .bind(&account.0)
        .bind(&object_key)
        .bind(&key)
        .bind(json!({"post_id": id}))
        .execute(&state.pool)
        .await?;
        sqlx::query("update public.social_posts set status = 'scheduled', idempotency_key = $2 where id = $1")
            .bind(id)
            .bind(&key)
            .execute(&state.pool)
            .await?;
    } else {
        sqlx::query(
            r#"update public.social_posts
               set status = $2, external_post_id = $3, published_at = now(), idempotency_key = $4
               where id = $1"#,
        )
        .bind(id)
        .bind(&result.status)
        .bind(&result.external_post_id)
        .bind(&key)
        .execute(&state.pool)
        .await?;
    }
    let response = serde_json::to_value(&result).unwrap_or_default();
    idempotency::complete(&state.pool, &scope, &key, response.clone()).await?;
    outbox::publish(
        &state.pool,
        workspace.workspace_id,
        "post.platform.status.updated",
        json!({"post_id": id, "status": result.status, "fallback": fallback}),
    )
    .await?;
    Ok(Json(response))
}

pub async fn approve(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let row: Value = sqlx::query_scalar(
        r#"update public.social_posts set status = 'scheduled', updated_at = now()
           where id = $1 and workspace_id = $2 and status = 'pending_approval'
           returning to_jsonb(social_posts)"#,
    )
    .bind(id)
    .bind(workspace.workspace_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("Post not pending approval"))?;
    outbox::publish(
        &state.pool,
        workspace.workspace_id,
        "post.created",
        json!({"post_id": id}),
    )
    .await?;
    Ok(Json(row))
}

pub async fn reject(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let row: Value = sqlx::query_scalar(
        r#"update public.social_posts set status = 'draft', updated_at = now()
           where id = $1 and workspace_id = $2 and status = 'pending_approval'
           returning to_jsonb(social_posts)"#,
    )
    .bind(id)
    .bind(workspace.workspace_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("Post not pending approval"))?;
    Ok(Json(row))
}

pub async fn schedule(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Json(payload): Json<Value>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let scheduled_at = payload
        .get("scheduled_at")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad_request("scheduled_at is required"))?;
    let row: Value = sqlx::query_scalar(
        r#"update public.social_posts set status = 'scheduled', scheduled_at = $3::timestamptz, updated_at = now()
           where id = $1 and workspace_id = $2 returning to_jsonb(social_posts)"#,
    )
    .bind(id)
    .bind(workspace.workspace_id)
    .bind(scheduled_at)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("Post not found"))?;
    Ok(Json(row))
}

pub async fn events(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<Value>>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let rows: Vec<Value> = sqlx::query_scalar(
        r#"select to_jsonb(e.*) from public.social_post_events e
           where e.workspace_id = $1 and e.post_id = $2 order by e.created_at desc"#,
    )
    .bind(workspace.workspace_id)
    .bind(id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows))
}
