//! Brands — the Simplixin equivalent of a Zernio profile.
use crate::{
    auth::AuthUser,
    error::{ApiError, ApiResult},
    service::{entitlement, tenancy},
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
pub struct BrandPayload {
    pub name: String,
    #[serde(default)]
    pub website: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub tone: Option<String>,
    #[serde(default)]
    pub primary_color: Option<String>,
    #[serde(default)]
    pub metadata: Value,
}

async fn can_have_more_brands(
    state: &AppState,
    user: &AuthUser,
    workspace_id: Uuid,
) -> ApiResult<bool> {
    let decision =
        entitlement::check(&state.pool, user.id, workspace_id, "multiple_brands").await?;
    Ok(decision
        .get("allowed")
        .and_then(Value::as_bool)
        .unwrap_or(false))
}

pub async fn list(State(state): State<AppState>, user: AuthUser) -> ApiResult<Json<Vec<Value>>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let rows: Vec<Value> = sqlx::query_scalar(
        r#"
        select to_jsonb(b.*) || jsonb_build_object(
          'account_count',
          (select count(*) from public.social_accounts a where a.brand_id = b.id)
        )
        from public.brands b
        where b.workspace_id = $1
        order by b.is_default desc, b.created_at
        "#,
    )
    .bind(workspace.workspace_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows))
}

pub async fn get_one(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let row: Option<Value> = sqlx::query_scalar(
        r#"
        select to_jsonb(b.*) || jsonb_build_object(
          'account_count',
          (select count(*) from public.social_accounts a where a.brand_id = b.id)
        )
        from public.brands b where b.id = $1 and b.workspace_id = $2
        "#,
    )
    .bind(id)
    .bind(workspace.workspace_id)
    .fetch_optional(&state.pool)
    .await?;
    row.map(Json)
        .ok_or_else(|| ApiError::not_found("Brand not found"))
}

pub async fn accounts(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<Value>>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let exists: bool = sqlx::query_scalar(
        "select exists(select 1 from public.brands where id = $1 and workspace_id = $2)",
    )
    .bind(id)
    .bind(workspace.workspace_id)
    .fetch_one(&state.pool)
    .await?;
    if !exists {
        return Err(ApiError::not_found("Brand not found"));
    }
    let rows: Vec<Value> = sqlx::query_scalar(
        r#"select to_jsonb(a.*) from public.social_accounts a
           where a.brand_id = $1 and a.workspace_id = $2 order by a.platform"#,
    )
    .bind(id)
    .bind(workspace.workspace_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows))
}

pub async fn create(
    State(state): State<AppState>,
    user: AuthUser,
    Json(payload): Json<BrandPayload>,
) -> ApiResult<(axum::http::StatusCode, Json<Value>)> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let count: i64 =
        sqlx::query_scalar("select count(*) from public.brands where workspace_id = $1")
            .bind(workspace.workspace_id)
            .fetch_one(&state.pool)
            .await?;
    if count > 0 && !can_have_more_brands(&state, &user, workspace.workspace_id).await? {
        return Err(ApiError::forbidden(
            "Multiple brands require a plan with the multiple_brands entitlement",
        )
        .with_details(json!({"existing_brands": count})));
    }
    if payload.name.trim().is_empty() || payload.name.len() > 200 {
        return Err(ApiError::validation("Invalid brand name"));
    }
    let row: Value = sqlx::query_scalar(
        r#"
        insert into public.brands
          (workspace_id, provider_code, name, website, description, tone, primary_color, metadata)
        values ($1, 'zernio', $2, $3, $4, $5, $6, $7)
        returning to_jsonb(brands)
        "#,
    )
    .bind(workspace.workspace_id)
    .bind(payload.name.trim())
    .bind(payload.website)
    .bind(payload.description)
    .bind(payload.tone)
    .bind(payload.primary_color)
    .bind(payload.metadata)
    .fetch_one(&state.pool)
    .await?;
    Ok((axum::http::StatusCode::CREATED, Json(row)))
}

pub async fn update(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Json(payload): Json<Value>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let row: Option<Value> = sqlx::query_scalar(
        r#"
        update public.brands set
          name = coalesce($3, name),
          website = coalesce($4, website),
          description = coalesce($5, description),
          tone = coalesce($6, tone),
          primary_color = coalesce($7, primary_color),
          metadata = case when $8::boolean then $9 else metadata end,
          updated_at = now()
        where id = $1 and workspace_id = $2
        returning to_jsonb(brands)
        "#,
    )
    .bind(id)
    .bind(workspace.workspace_id)
    .bind(payload.get("name").and_then(Value::as_str))
    .bind(payload.get("website").and_then(Value::as_str))
    .bind(payload.get("description").and_then(Value::as_str))
    .bind(payload.get("tone").and_then(Value::as_str))
    .bind(payload.get("primary_color").and_then(Value::as_str))
    .bind(payload.get("metadata").is_some())
    .bind(
        payload
            .get("metadata")
            .cloned()
            .unwrap_or_else(|| json!({})),
    )
    .fetch_optional(&state.pool)
    .await?;
    row.map(Json)
        .ok_or_else(|| ApiError::not_found("Brand not found"))
}

pub async fn delete(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<axum::http::StatusCode> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let count: i64 =
        sqlx::query_scalar("select count(*) from public.brands where workspace_id = $1")
            .bind(workspace.workspace_id)
            .fetch_one(&state.pool)
            .await?;
    if count <= 1 {
        return Err(ApiError::conflict("Cannot delete the last brand"));
    }
    let result = sqlx::query("delete from public.brands where id = $1 and workspace_id = $2")
        .bind(id)
        .bind(workspace.workspace_id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::not_found("Brand not found"));
    }
    Ok(axum::http::StatusCode::NO_CONTENT)
}

pub async fn sync(State(state): State<AppState>, user: AuthUser) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let result =
        crate::service::brands::sync_from_provider(&state, workspace.workspace_id, user.id).await?;
    Ok(Json(result))
}
