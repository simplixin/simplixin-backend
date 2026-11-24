//! Workspace-scoped CRUD over a whitelist of domain tables. Every query is
//! constrained by a membership-derived workspace id.
use crate::{
    auth::AuthUser,
    error::{ApiError, ApiResult},
    service::tenancy,
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    routing::get,
};
use serde_json::Value;
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct TableConfig {
    pub name: &'static str,
    pub workspace_scoped: bool,
}

impl TableConfig {
    pub fn scoped(name: &'static str) -> Self {
        Self {
            name,
            workspace_scoped: true,
        }
    }
}

const UUID_FILTER_COLUMNS: &[&str] = &["idea_stage_id", "social_account_id", "parent_post_id"];
const TEXT_ARRAY_COLUMNS: &[&str] = &["events"];

const FILTER_COLUMNS: &[&str] = &[
    "status",
    "platform",
    "provider_code",
    "idea_stage_id",
    "social_account_id",
    "parent_post_id",
    "kind",
    "type",
    "event_type",
    "code",
    "slug",
    "definition_name",
];

pub fn routes(config: TableConfig) -> Router<AppState> {
    Router::new()
        .route("/", get(list).post(create))
        .route("/{id}", get(get_one).patch(update).delete(delete))
        .layer(Extension(config))
}

fn bind_json<'q>(
    query: sqlx::query::QueryScalar<'q, sqlx::Postgres, Value, sqlx::postgres::PgArguments>,
    value: &Value,
) -> sqlx::query::QueryScalar<'q, sqlx::Postgres, Value, sqlx::postgres::PgArguments> {
    match value {
        Value::String(s) => query.bind(s.clone()),
        Value::Number(n) => query.bind(n.as_f64().unwrap_or_default()),
        Value::Bool(b) => query.bind(*b),
        Value::Null => query.bind(Option::<String>::None),
        other => query.bind(other.clone()),
    }
}

pub async fn list(
    State(state): State<AppState>,
    Extension(table): Extension<TableConfig>,
    user: AuthUser,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Vec<Value>>> {
    let requested = query
        .get("workspace")
        .and_then(|v| v.parse::<Uuid>().ok())
        .or(user.workspace_id);
    let workspace = if table.workspace_scoped {
        Some(
            tenancy::resolve(&state.pool, user.id, requested)
                .await?
                .workspace_id,
        )
    } else {
        None
    };
    let limit: i64 = query
        .get("limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(200)
        .clamp(1, 500);
    let offset: i64 = query
        .get("offset")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
        .max(0);

    let mut where_parts: Vec<String> = Vec::new();
    let mut binds: Vec<Value> = Vec::new();
    if let Some(id) = workspace {
        where_parts.push(format!("workspace_id = ${}::uuid", binds.len() + 1));
        binds.push(Value::String(id.to_string()));
    }
    let mut filters: Vec<(String, String)> = query
        .iter()
        .filter(|(key, _)| FILTER_COLUMNS.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    filters.sort_by(|a, b| a.0.cmp(&b.0));
    for (key, value) in filters {
        let cast = if UUID_FILTER_COLUMNS.contains(&key.as_str()) {
            "::uuid"
        } else {
            ""
        };
        where_parts.push(format!("{key} = ${}{cast}", binds.len() + 1));
        binds.push(Value::String(value));
    }
    let mut sql = format!("select to_jsonb(t.*) from public.{} t", table.name);
    if !where_parts.is_empty() {
        sql.push_str(&format!(" where {}", where_parts.join(" and ")));
    }
    sql.push_str(&format!(
        " order by t.created_at desc limit ${} offset ${}",
        binds.len() + 1,
        binds.len() + 2
    ));
    let mut q = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql.as_str()));
    for bind in &binds {
        q = bind_json(q, bind);
    }
    let rows = q.bind(limit).bind(offset).fetch_all(&state.pool).await?;
    Ok(Json(rows))
}

pub async fn get_one(
    State(state): State<AppState>,
    Extension(table): Extension<TableConfig>,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let requested = query
        .get("workspace")
        .and_then(|v| v.parse::<Uuid>().ok())
        .or(user.workspace_id);
    let row: Option<Value> = if table.workspace_scoped {
        let workspace = tenancy::resolve(&state.pool, user.id, requested).await?;
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "select to_jsonb(t.*) from public.{} t where t.id = $1 and t.workspace_id = $2",
            table.name
        )))
        .bind(id)
        .bind(workspace.workspace_id)
        .fetch_optional(&state.pool)
        .await?
    } else {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "select to_jsonb(t.*) from public.{} t where t.id = $1",
            table.name
        )))
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
    };
    row.map(Json)
        .ok_or_else(|| ApiError::not_found("Resource not found"))
}

pub async fn create(
    State(state): State<AppState>,
    Extension(table): Extension<TableConfig>,
    user: AuthUser,
    Json(payload): Json<Value>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    if !table.workspace_scoped {
        return Err(ApiError::not_implemented(
            "This table does not accept direct inserts",
        ));
    }
    let mut body = payload
        .as_object()
        .cloned()
        .ok_or_else(|| ApiError::bad_request("Expected a JSON object"))?;
    let requested = body
        .get("workspace_id")
        .and_then(Value::as_str)
        .and_then(|v| v.parse::<Uuid>().ok())
        .or(user.workspace_id);
    let workspace = tenancy::resolve(&state.pool, user.id, requested).await?;
    body.insert(
        "workspace_id".to_string(),
        Value::String(workspace.workspace_id.to_string()),
    );
    body.remove("id");
    let keys: Vec<String> = body.keys().cloned().collect();
    let columns = keys.join(", ");
    let placeholders = keys
        .iter()
        .enumerate()
        .map(|(i, key)| {
            if key == "workspace_id" {
                format!("${}::uuid", i + 1)
            } else if TEXT_ARRAY_COLUMNS.contains(&key.as_str()) {
                format!("${}::text[]", i + 1)
            } else {
                format!("${}", i + 1)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "insert into public.{} ({columns}) values ({placeholders}) returning to_jsonb({})",
        table.name, table.name
    );
    let mut query = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql.as_str()));
    for key in &keys {
        query = if TEXT_ARRAY_COLUMNS.contains(&key.as_str()) {
            let values: Vec<String> = body[key]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            query.bind(values)
        } else {
            bind_json(query, &body[key])
        };
    }
    let row = query.fetch_one(&state.pool).await?;
    Ok((StatusCode::CREATED, Json(row)))
}

pub async fn update(
    State(state): State<AppState>,
    Extension(table): Extension<TableConfig>,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Json(payload): Json<Value>,
) -> ApiResult<Json<Value>> {
    let mut body = payload
        .as_object()
        .cloned()
        .ok_or_else(|| ApiError::bad_request("Expected a JSON object"))?;
    body.remove("id");
    body.remove("workspace_id");
    if body.is_empty() {
        return Err(ApiError::bad_request("No fields to update"));
    }
    let keys: Vec<String> = body.keys().cloned().collect();
    let sets = keys
        .iter()
        .enumerate()
        .map(|(i, k)| format!("{k} = ${}", i + 1))
        .collect::<Vec<_>>()
        .join(", ");
    let workspace = if table.workspace_scoped {
        Some(
            tenancy::resolve(&state.pool, user.id, user.workspace_id)
                .await?
                .workspace_id,
        )
    } else {
        None
    };
    let mut sql = format!(
        "update public.{} set {sets}, updated_at = now() where id = ${}",
        table.name,
        keys.len() + 1
    );
    if workspace.is_some() {
        sql.push_str(&format!(" and workspace_id = ${}", keys.len() + 2));
    }
    sql.push_str(&format!(" returning to_jsonb({})", table.name));
    let mut query = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql.as_str()));
    for key in &keys {
        query = bind_json(query, &body[key]);
    }
    query = query.bind(id);
    if let Some(workspace_id) = workspace {
        query = query.bind(workspace_id);
    }
    let row: Option<Value> = query.fetch_optional(&state.pool).await?;
    row.map(Json)
        .ok_or_else(|| ApiError::not_found("Resource not found"))
}

pub async fn delete(
    State(state): State<AppState>,
    Extension(table): Extension<TableConfig>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let mut sql = format!("delete from public.{} where id = $1", table.name);
    let workspace = if table.workspace_scoped {
        Some(
            tenancy::resolve(&state.pool, user.id, user.workspace_id)
                .await?
                .workspace_id,
        )
    } else {
        None
    };
    if workspace.is_some() {
        sql.push_str(" and workspace_id = $2");
    }
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(id);
    if let Some(workspace_id) = workspace {
        query = query.bind(workspace_id);
    }
    let result = query.execute(&state.pool).await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::not_found("Resource not found"));
    }
    Ok(StatusCode::NO_CONTENT)
}
