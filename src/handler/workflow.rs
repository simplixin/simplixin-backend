//! Workflow studio CRUD and run endpoints matching the React Flow contract.
use crate::{
    auth::AuthUser,
    error::{ApiError, ApiResult},
    service::{entitlement, tenancy},
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/workflows", get(list).post(create))
        .route(
            "/v1/workflows/{id}",
            get(get_one).patch(update).delete(delete),
        )
        .route("/v1/workflows/{id}/run", post(run))
        .route("/v1/workflows/{id}/executions", get(executions))
}

async fn workspace_for(
    state: &AppState,
    user: &AuthUser,
    query: &HashMap<String, String>,
) -> ApiResult<Uuid> {
    let requested = query
        .get("workspace")
        .and_then(|raw| raw.parse::<Uuid>().ok())
        .or(user.workspace_id);
    Ok(tenancy::resolve(&state.pool, user.id, requested)
        .await?
        .workspace_id)
}

fn validate_graph(body: &Value) -> ApiResult<(String, Value, Value)> {
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if name.is_empty() || name.chars().count() > 200 {
        return Err(ApiError::validation("name must be 1..200 characters"));
    }
    let empty = json!([]);
    let nodes = body.get("nodes").unwrap_or(&empty).clone();
    let edges = body.get("edges").unwrap_or(&empty).clone();
    if !nodes.is_array() || !edges.is_array() {
        return Err(ApiError::validation("nodes and edges must be arrays"));
    }
    Ok((name, nodes, edges))
}

pub async fn list(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Vec<Value>>> {
    let workspace = workspace_for(&state, &user, &query).await?;
    let rows: Vec<Value> = sqlx::query_scalar::<_, Value>(
        "select to_jsonb(w.*) from public.workflows w
         where w.workspace_id = $1 order by w.updated_at desc",
    )
    .bind(workspace)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows))
}

pub async fn create(
    State(state): State<AppState>,
    user: AuthUser,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id)
        .await?
        .workspace_id;
    entitlement::require(&state.pool, user.id, workspace, "workflows").await?;
    let (name, nodes, edges) = validate_graph(&body)?;
    let row: Value = sqlx::query_scalar::<_, Value>(
        r#"insert into public.workflows (workspace_id, name, nodes, edges, enabled, created_by)
           values ($1, $2, $3, $4, coalesce($5, false), $6)
           returning to_jsonb(public.workflows)"#,
    )
    .bind(workspace)
    .bind(name)
    .bind(&nodes)
    .bind(&edges)
    .bind(body.get("enabled").and_then(Value::as_bool))
    .bind(user.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(row))
}

pub async fn get_one(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let workspace = workspace_for(&state, &user, &query).await?;
    let row: Option<Value> = sqlx::query_scalar::<_, Value>(
        "select to_jsonb(w.*) from public.workflows w where w.id = $1 and w.workspace_id = $2",
    )
    .bind(id)
    .bind(workspace)
    .fetch_optional(&state.pool)
    .await?;
    row.map(Json)
        .ok_or_else(|| ApiError::not_found("Workflow not found"))
}

pub async fn update(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id)
        .await?
        .workspace_id;
    let exists: bool = sqlx::query_scalar(
        "select exists(select 1 from public.workflows where id = $1 and workspace_id = $2)",
    )
    .bind(id)
    .bind(workspace)
    .fetch_one(&state.pool)
    .await?;
    if !exists {
        return Err(ApiError::not_found("Workflow not found"));
    }
    let mut sets: Vec<String> = Vec::new();
    let mut binds: Vec<Value> = Vec::new();
    if let Some(name) = body.get("name").and_then(Value::as_str) {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 200 {
            return Err(ApiError::validation("name must be 1..200 characters"));
        }
        sets.push("name = $1".to_string());
        binds.push(Value::String(name.to_string()));
    }
    for key in ["nodes", "edges"] {
        if let Some(value) = body.get(key) {
            if !value.is_array() {
                return Err(ApiError::validation(format!("{key} must be an array")));
            }
            sets.push(format!("{key} = ${}", binds.len() + 1));
            binds.push(value.clone());
        }
    }
    if let Some(enabled) = body.get("enabled").and_then(Value::as_bool) {
        sets.push(format!("enabled = ${}", binds.len() + 1));
        binds.push(Value::Bool(enabled));
    }
    if sets.is_empty() {
        return Err(ApiError::bad_request("No fields to update"));
    }
    let sql = format!(
        "update public.workflows set {}, updated_at = now() where id = ${} and workspace_id = ${} returning to_jsonb(public.workflows)",
        sets.join(", "),
        binds.len() + 1,
        binds.len() + 2
    );
    let mut query = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql.as_str()));
    for bind in &binds {
        query = match bind {
            Value::String(text) => query.bind(text.clone()),
            Value::Bool(flag) => query.bind(*flag),
            other => query.bind(other.clone()),
        };
    }
    let row: Option<Value> = query
        .bind(id)
        .bind(workspace)
        .fetch_optional(&state.pool)
        .await?;
    row.map(Json)
        .ok_or_else(|| ApiError::not_found("Workflow not found"))
}

pub async fn delete(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<axum::http::StatusCode> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id)
        .await?
        .workspace_id;
    let result = sqlx::query("delete from public.workflows where id = $1 and workspace_id = $2")
        .bind(id)
        .bind(workspace)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::not_found("Workflow not found"));
    }
    Ok(axum::http::StatusCode::NO_CONTENT)
}

pub async fn run(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id)
        .await?
        .workspace_id;
    entitlement::require(&state.pool, user.id, workspace, "workflows").await?;
    let exists: bool = sqlx::query_scalar(
        "select exists(select 1 from public.workflows where id = $1 and workspace_id = $2)",
    )
    .bind(id)
    .bind(workspace)
    .fetch_one(&state.pool)
    .await?;
    if !exists {
        return Err(ApiError::not_found("Workflow not found"));
    }
    let input = body.get("input").cloned().unwrap_or_else(|| json!({}));
    let execution_id: Uuid = sqlx::query_scalar(
        r#"insert into public.workflow_executions
              (workspace_id, workflow_id, status, trigger_source, input, triggered_by)
           values ($1, $2, 'running', 'manual', $3, $4)
           returning id"#,
    )
    .bind(workspace)
    .bind(id)
    .bind(&input)
    .bind(user.id)
    .fetch_one(&state.pool)
    .await?;
    let idempotency_key = crate::service::idempotency::request_hash(
        format!("workflow-run:{execution_id}").as_bytes(),
    );
    let job_id = crate::jobs::enqueue(
        &state.pool,
        workspace,
        "run_workflow",
        &idempotency_key,
        json!({
            "workspace_id": workspace,
            "workflow_id": id,
            "execution_id": execution_id,
            "input": input,
        }),
    )
    .await?;
    Ok(Json(json!({
        "execution_id": execution_id,
        "job_id": job_id,
        "status": "queued",
    })))
}

pub async fn executions(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Vec<Value>>> {
    let workspace = workspace_for(&state, &user, &query).await?;
    let rows: Vec<Value> = sqlx::query_scalar::<_, Value>(
        r#"select to_jsonb(e.*) from public.workflow_executions e
           where e.workflow_id = $1 and e.workspace_id = $2
           order by e.started_at desc limit 100"#,
    )
    .bind(id)
    .bind(workspace)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows))
}
