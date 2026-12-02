//! Expense ledger endpoints. Every handler resolves the workspace from
//! authenticated membership before touching the ledger; no client-supplied
//! workspace id is trusted.

use crate::{
    auth::AuthUser,
    error::{ApiError, ApiResult},
    service::{cost, tenancy},
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{Query, State},
    http::HeaderMap,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

const WORKSPACE_HEADER: &str = "x-simplixin-workspace";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/cost/report", get(report))
        .route("/v1/cost/budget", get(budget))
        .route("/v1/cost/events", post(record_event))
}

#[derive(Debug, Deserialize)]
pub struct ReportQuery {
    pub from: Option<String>,
    pub to: Option<String>,
    #[serde(default = "default_group_by")]
    pub group_by: String,
}

fn default_group_by() -> String {
    "provider".to_string()
}

#[derive(Debug, Deserialize)]
pub struct BudgetQuery {
    pub limit_cents: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct CostEventPayload {
    pub provider: String,
    pub kind: String,
    pub quantity: f64,
    pub unit: String,
    #[serde(default)]
    pub reference_id: Option<String>,
    #[serde(default)]
    pub metadata: Value,
    #[serde(default)]
    pub brand_id: Option<Uuid>,
    #[serde(default)]
    pub user_id: Option<Uuid>,
}

fn requested_workspace(headers: &HeaderMap, user: &AuthUser) -> Option<Uuid> {
    headers
        .get(WORKSPACE_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<Uuid>().ok())
        .or(user.workspace_id)
}

fn parse_timestamp(value: Option<&str>, field: &str) -> ApiResult<Option<OffsetDateTime>> {
    match value {
        None => Ok(None),
        Some(raw) => OffsetDateTime::parse(raw, &Rfc3339)
            .map(Some)
            .map_err(|_| ApiError::bad_request(format!("{field} must be an RFC 3339 timestamp"))),
    }
}

pub async fn report(
    State(state): State<AppState>,
    user: AuthUser,
    headers: HeaderMap,
    Query(query): Query<ReportQuery>,
) -> ApiResult<Json<Value>> {
    let access =
        tenancy::resolve(&state.pool, user.id, requested_workspace(&headers, &user)).await?;
    let from = parse_timestamp(query.from.as_deref(), "from")?;
    let to = parse_timestamp(query.to.as_deref(), "to")?;
    let value = cost::report(&state.pool, access.workspace_id, from, to, &query.group_by).await?;
    Ok(Json(value))
}

pub async fn budget(
    State(state): State<AppState>,
    user: AuthUser,
    headers: HeaderMap,
    Query(query): Query<BudgetQuery>,
) -> ApiResult<Json<Value>> {
    let access =
        tenancy::resolve(&state.pool, user.id, requested_workspace(&headers, &user)).await?;
    let limit_cents = query
        .limit_cents
        .ok_or_else(|| ApiError::bad_request("limit_cents is required"))?;
    Ok(Json(
        cost::budget_status(&state.pool, access.workspace_id, limit_cents).await?,
    ))
}

/// Manual entry for workspace admins. Attribution ids are validated against
/// workspace membership/brand ownership so a client cannot charge another
/// tenant's brand or user.
pub async fn record_event(
    State(state): State<AppState>,
    user: AuthUser,
    headers: HeaderMap,
    Json(payload): Json<CostEventPayload>,
) -> ApiResult<Json<Value>> {
    let access =
        tenancy::resolve(&state.pool, user.id, requested_workspace(&headers, &user)).await?;
    if !access.admin() {
        return Err(ApiError::forbidden("Workspace admin role required"));
    }
    if let Some(brand_id) = payload.brand_id {
        let owned: bool = sqlx::query_scalar(
            "select exists (select 1 from public.brands
              where id = $1 and workspace_id = $2)",
        )
        .bind(brand_id)
        .bind(access.workspace_id)
        .fetch_one(&state.pool)
        .await?;
        if !owned {
            return Err(ApiError::not_found("Brand not found in this workspace"));
        }
    }
    if let Some(attributed) = payload.user_id {
        let member: bool = sqlx::query_scalar(
            "select exists (select 1 from public.workspace_members
              where user_id = $1 and workspace_id = $2 and status = 'active')",
        )
        .bind(attributed)
        .bind(access.workspace_id)
        .fetch_one(&state.pool)
        .await?;
        if !member {
            return Err(ApiError::not_found(
                "User is not a member of this workspace",
            ));
        }
    }

    let id = cost::record(
        &state.pool,
        access.workspace_id,
        &payload.provider,
        &payload.kind,
        payload.quantity,
        &payload.unit,
        payload.reference_id.as_deref(),
        payload.metadata,
        payload.brand_id,
        payload.user_id,
    )
    .await?;
    Ok(Json(json!({"id": id, "recorded": true})))
}
