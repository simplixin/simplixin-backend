//! Provider-independent billing and entitlement endpoints.
use crate::{
    auth::AuthUser,
    error::{ApiError, ApiResult},
    service::{entitlement, idempotency, tenancy},
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct UsagePayload {
    pub meter: String,
    pub quantity: f64,
    pub idempotency_key: String,
    #[serde(default)]
    pub metadata: Value,
}

#[derive(Debug, Deserialize)]
pub struct ApiKeyPayload {
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct ManualSubscriptionPayload {
    pub plan_code: String,
}

#[derive(Debug, Serialize)]
pub struct ApiKeyCreated {
    pub id: Uuid,
    pub name: String,
    pub key: String,
    pub created_at: String,
}

fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

pub async fn plans(State(state): State<AppState>) -> ApiResult<Json<Vec<Value>>> {
    let rows: Vec<Value> = sqlx::query_scalar(
        "select to_jsonb(p.*) from public.plans p where p.is_active order by p.sort_order, p.code",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows))
}

pub async fn subscriptions(
    State(state): State<AppState>,
    user: AuthUser,
) -> ApiResult<Json<Vec<Value>>> {
    let rows: Vec<Value> = sqlx::query_scalar(
        r#"select to_jsonb(s.*) from public.subscriptions s
           where s.organization_id in (
             select organization_id from public.organization_members
             where user_id = $1 and status = 'active')
           order by s.created_at desc"#,
    )
    .bind(user.id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows))
}

pub async fn entitlements(State(state): State<AppState>, user: AuthUser) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let list = entitlement::list(&state.pool, user.id, workspace.workspace_id).await?;
    Ok(Json(json!({
        "workspace_id": workspace.workspace_id,
        "entitlements": list,
    })))
}

pub async fn record_usage(
    State(state): State<AppState>,
    user: AuthUser,
    Json(payload): Json<UsagePayload>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let scope = format!("usage:{}", workspace.workspace_id);
    let hash = idempotency::request_hash(
        format!(
            "{}:{}:{}",
            payload.meter, payload.quantity, payload.idempotency_key
        )
        .as_bytes(),
    );
    if !idempotency::claim(
        &state.pool,
        &scope,
        &payload.idempotency_key,
        Some(workspace.workspace_id),
        &hash,
    )
    .await?
    {
        return Ok(Json(json!({"recorded": false, "duplicate": true})));
    }
    let mut tx = tenancy::scoped_tx(&state.pool, user.id, Some(workspace.workspace_id)).await?;
    sqlx::query("select public.record_usage($1, $2, $3::numeric, $4, $5)")
        .bind(workspace.workspace_id)
        .bind(&payload.meter)
        .bind(payload.quantity)
        .bind(&payload.idempotency_key)
        .bind(payload.metadata)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    idempotency::complete(
        &state.pool,
        &scope,
        &payload.idempotency_key,
        json!({"recorded": true}),
    )
    .await?;
    Ok(Json(json!({"recorded": true})))
}

pub async fn invoices(
    State(state): State<AppState>,
    user: AuthUser,
) -> ApiResult<Json<Vec<Value>>> {
    let rows: Vec<Value> = sqlx::query_scalar(
        r#"select to_jsonb(i.*) from public.invoices i
           where i.organization_id in (
             select organization_id from public.organization_members
             where user_id = $1 and status = 'active')
           order by i.created_at desc"#,
    )
    .bind(user.id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows))
}

pub async fn payment_transactions(
    State(state): State<AppState>,
    user: AuthUser,
) -> ApiResult<Json<Vec<Value>>> {
    let rows: Vec<Value> = sqlx::query_scalar(
        r#"select to_jsonb(t.*) from public.payment_transactions t
           where t.organization_id in (
             select organization_id from public.organization_members
             where user_id = $1 and status = 'active')
           order by t.created_at desc"#,
    )
    .bind(user.id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows))
}

/// Activate a plan directly, without a payment provider. This is the
/// provider-independent "manual activation" path from roadmap §5.8 and is how
/// an agency workspace receives its pre-granted entitlements.
pub async fn manual_subscription(
    State(state): State<AppState>,
    user: AuthUser,
    Json(payload): Json<ManualSubscriptionPayload>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    if !workspace.admin() {
        return Err(ApiError::forbidden("Workspace admin role required"));
    }
    let plan_id: Option<Uuid> =
        sqlx::query_scalar("select id from public.plans where code = $1 and is_active")
            .bind(&payload.plan_code)
            .fetch_optional(&state.pool)
            .await?;
    let plan_id = plan_id.ok_or_else(|| ApiError::not_found("Unknown or inactive plan"))?;

    let mut tx = tenancy::scoped_tx(&state.pool, user.id, Some(workspace.workspace_id)).await?;
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"select id from public.subscriptions
           where organization_id = $1 and status in ('active', 'trialing')
           order by created_at desc limit 1"#,
    )
    .bind(workspace.organization_id)
    .fetch_optional(&mut *tx)
    .await?;
    let subscription_id = match existing {
        Some(id) => {
            sqlx::query(
                r#"update public.subscriptions
                   set plan_id = $2, status = 'active', current_period_start = now(),
                       current_period_end = now() + interval '1 year', metadata = '{}'::jsonb,
                       updated_at = now()
                   where id = $1"#,
            )
            .bind(id)
            .bind(plan_id)
            .execute(&mut *tx)
            .await?;
            id
        }
        None => {
            sqlx::query_scalar::<_, Uuid>(
                r#"insert into public.subscriptions
                     (organization_id, plan_id, status, current_period_start, current_period_end)
                   values ($1, $2, 'active', now(), now() + interval '1 year')
                   returning id"#,
            )
            .bind(workspace.organization_id)
            .bind(plan_id)
            .fetch_one(&mut *tx)
            .await?
        }
    };

    // Mirror the plan's feature rows into plan-level entitlement grants so
    // has_entitlement() resolves them while the subscription is active.
    sqlx::query(
        r#"
        insert into public.entitlement_grants (entitlement_id, plan_id, value, source)
        select e.id,
               pf.plan_id,
               case
                 when e.kind = 'boolean' and pf.value ? 'enabled' then pf.value -> 'enabled'
                 when e.kind = 'limit' and pf.value ? 'limit' then pf.value -> 'limit'
                 else pf.value
               end,
               'plan'
        from public.plan_features pf
        join public.entitlements e on e.code = pf.feature_key
        where pf.plan_id = $1
          and not exists (
            select 1 from public.entitlement_grants g
            where g.entitlement_id = e.id and g.plan_id = pf.plan_id
          )
        "#,
    )
    .bind(plan_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    Ok(Json(json!({
        "subscription_id": subscription_id,
        "plan_code": payload.plan_code,
        "status": "active",
    })))
}

pub async fn api_keys(
    State(state): State<AppState>,
    user: AuthUser,
) -> ApiResult<Json<Vec<Value>>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let rows: Vec<Value> = sqlx::query_scalar(
        r#"select jsonb_build_object('id', id, 'name', name, 'last_used_at', last_used_at,
              'expires_at', expires_at, 'revoked_at', revoked_at, 'created_at', created_at)
           from private.api_keys where workspace_id = $1 and revoked_at is null order by created_at desc"#,
    )
    .bind(workspace.workspace_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows))
}

pub async fn create_api_key(
    State(state): State<AppState>,
    user: AuthUser,
    Json(payload): Json<ApiKeyPayload>,
) -> ApiResult<Json<ApiKeyCreated>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    if !workspace.admin() {
        return Err(ApiError::forbidden("Workspace admin role required"));
    }
    let key = format!("sk_{}", Uuid::new_v4().to_string().replace('-', ""));
    let row: (Uuid, String) = sqlx::query_as(
        r#"insert into private.api_keys (workspace_id, user_id, name, key_hash)
           values ($1, $2, $3, $4) returning id, created_at::text"#,
    )
    .bind(workspace.workspace_id)
    .bind(user.id)
    .bind(payload.name)
    .bind(hash_token(&key))
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(ApiKeyCreated {
        id: row.0,
        name: String::new(),
        key,
        created_at: row.1,
    }))
}

pub async fn delete_api_key(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<axum::http::StatusCode> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    if !workspace.admin() {
        return Err(ApiError::forbidden("Workspace admin role required"));
    }
    let result = sqlx::query(
        "update private.api_keys set revoked_at = now() where id = $1 and workspace_id = $2",
    )
    .bind(id)
    .bind(workspace.workspace_id)
    .execute(&state.pool)
    .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::not_found("API key not found"));
    }
    Ok(axum::http::StatusCode::NO_CONTENT)
}
