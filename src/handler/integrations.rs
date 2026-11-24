//! Provider catalog, connections, and provider-independent analytics reads.
use crate::{
    auth::AuthUser,
    error::{ApiError, ApiResult},
    service::tenancy,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, Query, State},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct ConnectQuery {
    pub redirect_url: Option<String>,
}

pub async fn providers(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let provider = state.providers.default_provider();
    let capabilities = provider.capabilities().await;
    Ok(Json(json!({
        "providers": [{
            "code": provider.code(),
            "display_name": provider.display_name(),
            "capabilities": capabilities,
        }]
    })))
}

pub async fn connections(
    State(state): State<AppState>,
    user: AuthUser,
) -> ApiResult<Json<Vec<Value>>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let rows: Vec<Value> = sqlx::query_scalar(
        "select to_jsonb(c.*) from public.social_connections c where c.workspace_id = $1 order by c.created_at desc",
    )
    .bind(workspace.workspace_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows))
}

pub async fn connect(
    State(state): State<AppState>,
    user: AuthUser,
    Path(platform): Path<String>,
    Query(query): Query<ConnectQuery>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let ctx = crate::provider::ProviderContext {
        provider_code_override: None,
        workspace_id: workspace.workspace_id,
        profile_id: None,
        access_token: None,
    };
    let redirect = query.redirect_url.unwrap_or_else(|| {
        format!(
            "{}/connect/{platform}/finish",
            state.config.app_base_url.trim_end_matches('/')
        )
    });
    let url = state
        .providers
        .default_provider()
        .get_connect_url(&ctx, &platform, &redirect)
        .await?;
    Ok(Json(json!({"redirect_url": url})))
}

pub async fn disconnect(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<axum::http::StatusCode> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let mut tx = tenancy::scoped_tx(&state.pool, user.id, Some(workspace.workspace_id)).await?;
    let result = sqlx::query(
        "update public.social_connections set status = 'disconnected', updated_at = now() where id = $1 and workspace_id = $2",
    )
    .bind(id)
    .bind(workspace.workspace_id)
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::not_found("Connection not found"));
    }
    sqlx::query(
        "update public.social_accounts set status = 'disconnected', updated_at = now() where connection_id = $1",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

/// Provider-specific lookups and syncs are external side effects: enqueue a
/// durable job and return an explicit queued result (never fabricated data).
pub async fn provider_action(
    State(state): State<AppState>,
    user: AuthUser,
    Path((id, action)): Path<(Uuid, String)>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let exists: bool = sqlx::query_scalar(
        "select exists(select 1 from public.social_accounts where id = $1 and workspace_id = $2)",
    )
    .bind(id)
    .bind(workspace.workspace_id)
    .fetch_one(&state.pool)
    .await?;
    if !exists {
        return Err(ApiError::not_found("Social account not found"));
    }
    let key = format!("provider-action:{id}:{action}");
    let job_id: Uuid = sqlx::query_scalar(
        r#"insert into public.job_runs
              (workspace_id, definition_name, idempotency_key, payload)
           values ($1, 'sync_provider_status', $2, $3)
           on conflict (idempotency_key) do update set id = job_runs.id
           returning id"#,
    )
    .bind(workspace.workspace_id)
    .bind(&key)
    .bind(json!({"kind": action, "social_account_id": id}))
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(
        json!({"queued": true, "status": "queued", "job_id": job_id}),
    ))
}

pub async fn analytics_report(
    State(state): State<AppState>,
    user: AuthUser,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let row: Value = sqlx::query_scalar(
        r#"select jsonb_build_object(
              'total_posts', (select count(*) from public.social_posts where workspace_id = $1),
              'published_posts', (select count(*) from public.social_posts where workspace_id = $1 and status = 'published'),
              'scheduled_posts', (select count(*) from public.social_posts where workspace_id = $1 and status = 'scheduled'),
              'stale_account_count', (select count(*) from public.social_accounts where workspace_id = $1 and status <> 'active'),
              'source', 'stored_data')
           as report"#,
    )
    .bind(workspace.workspace_id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(row))
}

pub async fn analytics_publication(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let row: Value = sqlx::query_scalar(
        r#"select coalesce(jsonb_agg(to_jsonb(e.*)), '[]'::jsonb) as events
           from public.social_post_events e
           where e.workspace_id = $1 and e.post_id = $2"#,
    )
    .bind(workspace.workspace_id)
    .bind(id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(row))
}
