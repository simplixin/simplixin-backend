//! AI metadata, agent and knowledge endpoints.
//!
//! Every query is constrained by a workspace id derived from authenticated
//! membership. Table names are validated against a static whitelist before
//! being interpolated into SQL; client-supplied column names are never used.

use crate::{
    auth::AuthUser,
    error::{ApiError, ApiResult},
    service::{cost, entitlement, idempotency, tenancy},
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::HeaderMap,
    routing::{get, post},
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

const WORKSPACE_HEADER: &str = "x-simplixin-workspace";

const SCOPED_TABLES: &[&str] = &[
    "agents",
    "agent_versions",
    "agent_configs",
    "agent_sessions",
    "agent_messages",
    "agent_executions",
    "agent_tool_calls",
    "agent_approvals",
    "knowledge_sources",
    "knowledge_documents",
    "knowledge_chunks",
    "embedding_jobs",
    "workspace_memories",
    "ai_usage_records",
];

const GLOBAL_TABLES: &[&str] = &["ai_providers", "ai_models"];

const IMMUTABLE_COLUMNS: &[&str] = &["id", "workspace_id", "created_at", "updated_at"];
const SECRET_COLUMNS: &[&str] = &[
    "credential_ref",
    "api_key",
    "api_key_encrypted",
    "secret",
    "secret_ref",
    "config_encrypted",
];

/// All AI/knowledge routes, ready to be `.merge()`d into the API router.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/ai/providers",
            get(ai_providers_list).post(ai_providers_create),
        )
        .route("/v1/ai/models", get(ai_models_list).post(ai_models_create))
        .route("/v1/ai/usage", get(ai_usage_list))
        .route("/v1/agents", get(agents_list).post(agents_create))
        .route("/v1/agents/{id}", get(agents_get))
        .route("/v1/agents/{id}/sessions", post(agent_session_create))
        .route("/v1/agents/{id}/execute", post(agent_execute))
        .route("/v1/agents/executions/{id}", get(agent_execution_get))
        .route(
            "/v1/agents/approvals/{id}/{decision}",
            post(agent_approval_decide),
        )
        .route(
            "/v1/knowledge/sources",
            get(knowledge_sources_list).post(knowledge_sources_create),
        )
        .route(
            "/v1/knowledge/documents",
            get(knowledge_documents_list).post(knowledge_documents_create),
        )
        .route(
            "/v1/knowledge/documents/{id}/reindex",
            post(knowledge_document_reindex),
        )
        .route("/v1/knowledge/search", post(knowledge_search))
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn requested_workspace(headers: &HeaderMap, user: &AuthUser) -> Option<Uuid> {
    headers
        .get(WORKSPACE_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<Uuid>().ok())
        .or(user.workspace_id)
}

async fn workspace_for(state: &AppState, headers: &HeaderMap, user: &AuthUser) -> ApiResult<Uuid> {
    Ok(
        tenancy::resolve(&state.pool, user.id, requested_workspace(headers, user))
            .await?
            .workspace_id,
    )
}

fn validate_table(table: &str, allowed: &[&str]) -> ApiResult<()> {
    if allowed.contains(&table) {
        Ok(())
    } else {
        Err(ApiError::not_found("Unknown resource"))
    }
}

/// Never expose credential material through these metadata endpoints.
fn sanitize_row(table: &str, row: Value) -> Value {
    let Some(mut object) = row.as_object().cloned() else {
        return row;
    };
    for column in SECRET_COLUMNS {
        object.remove(*column);
    }
    if table == "ai_providers" {
        object.remove("config");
    }
    Value::Object(object)
}

/// Column names come from the catalog, not from the request body.
async fn table_columns(pool: &PgPool, table: &str) -> ApiResult<Vec<String>> {
    sqlx::query_scalar::<_, String>(
        "select column_name from information_schema.columns
         where table_schema = 'public' and table_name = $1 order by ordinal_position",
    )
    .bind(table)
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

fn bind_json<'q>(
    query: sqlx::query::QueryScalar<'q, sqlx::Postgres, Value, sqlx::postgres::PgArguments>,
    value: &Value,
) -> sqlx::query::QueryScalar<'q, sqlx::Postgres, Value, sqlx::postgres::PgArguments> {
    match value {
        Value::String(value) => query.bind(value.clone()),
        Value::Number(value) => query.bind(value.as_f64().unwrap_or_default()),
        Value::Bool(value) => query.bind(*value),
        Value::Null => query.bind(Option::<String>::None),
        other => query.bind(other.clone()),
    }
}

fn pagination(query: &HashMap<String, String>) -> (i64, i64) {
    let limit = query
        .get("limit")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(200)
        .clamp(1, 500);
    let offset = query
        .get("offset")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);
    (limit, offset)
}

async fn list_rows(
    pool: &PgPool,
    table: &str,
    workspace: Option<Uuid>,
    limit: i64,
    offset: i64,
) -> ApiResult<Vec<Value>> {
    let mut sql = format!("select to_jsonb(t.*) from public.{table} t");
    if workspace.is_some() {
        sql.push_str(" where t.workspace_id = $1");
    }
    let param = if workspace.is_some() { 2 } else { 1 };
    sql.push_str(&format!(
        " order by t.created_at desc limit ${param} offset ${}",
        param + 1
    ));

    let mut query = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql.as_str()));
    if let Some(workspace) = workspace {
        query = query.bind(workspace);
    }
    let rows = query.bind(limit).bind(offset).fetch_all(pool).await?;
    Ok(rows
        .into_iter()
        .map(|row| sanitize_row(table, row))
        .collect())
}

async fn get_row(
    pool: &PgPool,
    table: &str,
    id: Uuid,
    workspace: Option<Uuid>,
) -> ApiResult<Value> {
    let mut sql = format!("select to_jsonb(t.*) from public.{table} t where t.id = $1");
    if workspace.is_some() {
        sql.push_str(" and t.workspace_id = $2");
    }
    let mut query = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql.as_str())).bind(id);
    if let Some(workspace) = workspace {
        query = query.bind(workspace);
    }
    let row: Option<Value> = query.fetch_optional(pool).await?;
    row.map(|row| sanitize_row(table, row))
        .ok_or_else(|| ApiError::not_found("Resource not found"))
}

async fn create_row(
    pool: &PgPool,
    table: &str,
    workspace: Option<Uuid>,
    body: Map<String, Value>,
) -> ApiResult<Value> {
    let valid_columns = table_columns(pool, table).await?;
    let mut body = body;

    let mut keys: Vec<String> = body
        .keys()
        .filter(|key| {
            valid_columns.iter().any(|column| column == *key)
                && !IMMUTABLE_COLUMNS.contains(&key.as_str())
                && !SECRET_COLUMNS.contains(&key.as_str())
        })
        .cloned()
        .collect();
    keys.sort();
    if keys.is_empty() {
        return Err(ApiError::validation("No writable fields provided"));
    }
    if let Some(workspace) = workspace {
        body.insert("workspace_id".to_string(), json!(workspace));
        keys.push("workspace_id".to_string());
    }

    let columns = keys.join(", ");
    let placeholders = keys
        .iter()
        .enumerate()
        .map(|(index, key)| {
            if (key == "workspace_id" || key == "id" || key.ends_with("_id") || key == "created_by")
                && !key.contains("external")
            {
                format!("${}::uuid", index + 1)
            } else {
                format!("${}", index + 1)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "insert into public.{table} as t ({columns}) values ({placeholders}) returning to_jsonb(t.*)"
    );
    let mut query = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql.as_str()));
    for key in &keys {
        query = bind_json(query, &body[key]);
    }
    let row = query.fetch_one(pool).await?;
    Ok(sanitize_row(table, row))
}

async fn require_any_entitlement(
    state: &AppState,
    user_id: Uuid,
    workspace_id: Uuid,
    codes: &[&str],
) -> ApiResult<()> {
    let mut last_error: Option<ApiError> = None;
    for code in codes {
        match entitlement::require(&state.pool, user_id, workspace_id, code).await {
            Ok(()) => return Ok(()),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| ApiError::forbidden("No matching entitlement")))
}

// ---------------------------------------------------------------------------
// AI metadata (global tables, but only for authenticated workspace members)
// ---------------------------------------------------------------------------

pub async fn ai_providers_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    validate_table("ai_providers", GLOBAL_TABLES)?;
    workspace_for(&state, &headers, &user).await?;
    let (limit, offset) = pagination(&query);
    let rows = list_rows(&state.pool, "ai_providers", None, limit, offset).await?;
    Ok(Json(json!({"data": rows})))
}

pub async fn ai_providers_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Json(payload): Json<Value>,
) -> ApiResult<Json<Value>> {
    validate_table("ai_providers", GLOBAL_TABLES)?;
    workspace_for(&state, &headers, &user).await?;
    let body = payload
        .as_object()
        .cloned()
        .ok_or_else(|| ApiError::bad_request("Expected a JSON object"))?;
    Ok(Json(
        create_row(&state.pool, "ai_providers", None, body).await?,
    ))
}

pub async fn ai_models_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    validate_table("ai_models", GLOBAL_TABLES)?;
    workspace_for(&state, &headers, &user).await?;
    let (limit, offset) = pagination(&query);
    let rows = list_rows(&state.pool, "ai_models", None, limit, offset).await?;
    Ok(Json(json!({"data": rows})))
}

pub async fn ai_models_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Json(payload): Json<Value>,
) -> ApiResult<Json<Value>> {
    validate_table("ai_models", GLOBAL_TABLES)?;
    workspace_for(&state, &headers, &user).await?;
    let body = payload
        .as_object()
        .cloned()
        .ok_or_else(|| ApiError::bad_request("Expected a JSON object"))?;
    Ok(Json(
        create_row(&state.pool, "ai_models", None, body).await?,
    ))
}

pub async fn ai_usage_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    validate_table("ai_usage_records", SCOPED_TABLES)?;
    let workspace = workspace_for(&state, &headers, &user).await?;
    let (limit, offset) = pagination(&query);
    let rows = list_rows(
        &state.pool,
        "ai_usage_records",
        Some(workspace),
        limit,
        offset,
    )
    .await?;
    Ok(Json(json!({"data": rows})))
}

// ---------------------------------------------------------------------------
// Agents
// ---------------------------------------------------------------------------

pub async fn agents_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    validate_table("agents", SCOPED_TABLES)?;
    let workspace = workspace_for(&state, &headers, &user).await?;
    let (limit, offset) = pagination(&query);
    let rows = list_rows(&state.pool, "agents", Some(workspace), limit, offset).await?;
    Ok(Json(json!({"data": rows})))
}

pub async fn agents_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    validate_table("agents", SCOPED_TABLES)?;
    let workspace = workspace_for(&state, &headers, &user).await?;
    Ok(Json(
        get_row(&state.pool, "agents", id, Some(workspace)).await?,
    ))
}

pub async fn agents_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Json(payload): Json<Value>,
) -> ApiResult<Json<Value>> {
    validate_table("agents", SCOPED_TABLES)?;
    let workspace = workspace_for(&state, &headers, &user).await?;
    let body = payload
        .as_object()
        .cloned()
        .ok_or_else(|| ApiError::bad_request("Expected a JSON object"))?;
    Ok(Json(
        create_row(&state.pool, "agents", Some(workspace), body).await?,
    ))
}

pub async fn agent_session_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Json(payload): Json<Value>,
) -> ApiResult<Json<Value>> {
    validate_table("agent_sessions", SCOPED_TABLES)?;
    let workspace = workspace_for(&state, &headers, &user).await?;
    get_row(&state.pool, "agents", id, Some(workspace)).await?;

    let mut body = payload
        .as_object()
        .cloned()
        .ok_or_else(|| ApiError::bad_request("Expected a JSON object"))?;
    body.insert("agent_id".to_string(), json!(id));
    body.insert("user_id".to_string(), json!(user.id));
    let row = create_row(&state.pool, "agent_sessions", Some(workspace), body).await?;
    Ok(Json(row))
}

pub async fn agent_execute(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(id): Path<Uuid>,
    payload: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let workspace = workspace_for(&state, &headers, &user).await?;
    let agent = get_row(&state.pool, "agents", id, Some(workspace)).await?;
    require_any_entitlement(&state, user.id, workspace, &["ai_growth", "ai_assistant"]).await?;

    let body = payload
        .map(|Json(value)| value)
        .unwrap_or_else(|| json!({}));
    let prompt = body
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or("Describe what you need help with.")
        .trim()
        .to_string();
    if prompt.is_empty() || prompt.chars().count() > 8_000 {
        return Err(ApiError::validation("prompt must be 1..8000 characters"));
    }
    let trigger_type = body
        .get("trigger_type")
        .and_then(Value::as_str)
        .unwrap_or("manual");
    if !matches!(
        trigger_type,
        "manual" | "schedule" | "webhook" | "mcp" | "agent"
    ) {
        return Err(ApiError::validation("invalid trigger_type"));
    }
    let config = agent.get("config").cloned().unwrap_or_else(|| json!({}));
    let system = config
        .get("system_prompt")
        .and_then(Value::as_str)
        .unwrap_or("You are a helpful social media assistant. Be concise and practical.");

    let mut tx = tenancy::scoped_tx(&state.pool, user.id, Some(workspace)).await?;
    let execution_id: Uuid = sqlx::query_scalar(
        r#"insert into public.agent_executions
              (workspace_id, agent_id, trigger_type, status, started_at, metadata)
           values ($1, $2, $3::text, 'running', now(), $4)
           returning id"#,
    )
    .bind(workspace)
    .bind(id)
    .bind(trigger_type)
    .bind(json!({"provider": state.config.chat_provider, "model": state.config.chat_model}))
    .fetch_one(&mut *tx)
    .await?;

    let session_id: Uuid = match body
        .get("session_id")
        .and_then(Value::as_str)
        .and_then(|raw| raw.parse::<Uuid>().ok())
    {
        Some(candidate) => {
            let valid = sqlx::query_scalar::<_, bool>(
                "select exists(select 1 from public.agent_sessions where id = $1 and workspace_id = $2 and agent_id = $3)",
            )
            .bind(candidate)
            .bind(workspace)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
            if !valid {
                return Err(ApiError::not_found("Agent session not found"));
            }
            candidate
        }
        None => {
            sqlx::query_scalar::<_, Uuid>(
                r#"insert into public.agent_sessions (workspace_id, agent_id, user_id, title)
                   values ($1, $2, $3, $4) returning id"#,
            )
            .bind(workspace)
            .bind(id)
            .bind(user.id)
            .bind(format!("Run {}", &execution_id.to_string()[..8]))
            .fetch_one(&mut *tx)
            .await?
        }
    };

    sqlx::query(
        "insert into public.agent_messages (session_id, role, content) values ($1, 'user', $2)",
    )
    .bind(session_id)
    .bind(prompt.as_str())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let (answer, usage) = match crate::ai::rag::chat_completion(&state, system, &prompt).await {
        Ok(result) => result,
        Err(error) => {
            sqlx::query(
                "update public.agent_executions set status = 'failed', finished_at = now(), error = $2 where id = $1",
            )
            .bind(execution_id)
            .bind(json!({"message": error.body.error}))
            .execute(&state.pool)
            .await?;
            return Err(error);
        }
    };

    let mut tx = tenancy::scoped_tx(&state.pool, user.id, Some(workspace)).await?;
    sqlx::query(
        "insert into public.agent_messages (session_id, role, content, token_usage) values ($1, 'assistant', $2, $3)",
    )
    .bind(session_id)
    .bind(answer.as_str())
    .bind(&usage)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "update public.agent_executions set status = 'succeeded', session_id = $2, finished_at = now(), metadata = metadata || $3 where id = $1",
    )
    .bind(execution_id)
    .bind(session_id)
    .bind(json!({"answer_length": answer.chars().count(), "usage": usage}))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let total_tokens = usage
        .get("total_tokens")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    if total_tokens > 0.0
        && let Err(error) = cost::record(
            &state.pool,
            workspace,
            &state.config.chat_provider,
            "chat",
            total_tokens / 1000.0,
            "1k_tokens",
            Some(&execution_id.to_string()),
            json!({"agent_id": id, "session_id": session_id, "model": state.config.chat_model}),
            None,
            Some(user.id),
        )
        .await
    {
        tracing::warn!(?error, "agent cost event could not be recorded");
    }

    Ok(Json(json!({
        "execution_id": execution_id,
        "session_id": session_id,
        "status": "succeeded",
        "answer": answer,
        "provider": state.config.chat_provider,
        "model": state.config.chat_model,
    })))
}

pub async fn agent_execution_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    validate_table("agent_executions", SCOPED_TABLES)?;
    let workspace = workspace_for(&state, &headers, &user).await?;
    Ok(Json(
        get_row(&state.pool, "agent_executions", id, Some(workspace)).await?,
    ))
}

pub async fn agent_approval_decide(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path((id, decision)): Path<(Uuid, String)>,
) -> ApiResult<Json<Value>> {
    validate_table("agent_approvals", SCOPED_TABLES)?;
    let workspace = workspace_for(&state, &headers, &user).await?;
    let status = match decision.as_str() {
        "approve" => "approved",
        "reject" => "rejected",
        _ => {
            return Err(ApiError::bad_request(
                "Decision must be 'approve' or 'reject'",
            ));
        }
    };

    let current = get_row(&state.pool, "agent_approvals", id, Some(workspace)).await?;
    if current.get("status").and_then(Value::as_str) != Some("pending") {
        return Err(ApiError::conflict("Approval has already been decided"));
    }

    let row: Value = sqlx::query_scalar(
        "update public.agent_approvals as t
            set status = $3, approver_id = $4, decided_at = now(), updated_at = now()
          where t.id = $1 and t.workspace_id = $2 and t.status = 'pending'
          returning to_jsonb(t.*)",
    )
    .bind(id)
    .bind(workspace)
    .bind(status)
    .bind(user.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(sanitize_row("agent_approvals", row)))
}

// ---------------------------------------------------------------------------
// Knowledge
// ---------------------------------------------------------------------------

pub async fn knowledge_sources_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    validate_table("knowledge_sources", SCOPED_TABLES)?;
    let workspace = workspace_for(&state, &headers, &user).await?;
    let (limit, offset) = pagination(&query);
    let rows = list_rows(
        &state.pool,
        "knowledge_sources",
        Some(workspace),
        limit,
        offset,
    )
    .await?;
    Ok(Json(json!({"data": rows})))
}

pub async fn knowledge_sources_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Json(payload): Json<Value>,
) -> ApiResult<Json<Value>> {
    validate_table("knowledge_sources", SCOPED_TABLES)?;
    let workspace = workspace_for(&state, &headers, &user).await?;
    let body = payload
        .as_object()
        .cloned()
        .ok_or_else(|| ApiError::bad_request("Expected a JSON object"))?;
    Ok(Json(
        create_row(&state.pool, "knowledge_sources", Some(workspace), body).await?,
    ))
}

pub async fn knowledge_documents_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    validate_table("knowledge_documents", SCOPED_TABLES)?;
    let workspace = workspace_for(&state, &headers, &user).await?;
    let (limit, offset) = pagination(&query);
    let rows = list_rows(
        &state.pool,
        "knowledge_documents",
        Some(workspace),
        limit,
        offset,
    )
    .await?;
    Ok(Json(json!({"data": rows})))
}

pub async fn knowledge_documents_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Json(payload): Json<Value>,
) -> ApiResult<Json<Value>> {
    validate_table("knowledge_documents", SCOPED_TABLES)?;
    let workspace = workspace_for(&state, &headers, &user).await?;
    let body = payload
        .as_object()
        .cloned()
        .ok_or_else(|| ApiError::bad_request("Expected a JSON object"))?;
    Ok(Json(
        create_row(&state.pool, "knowledge_documents", Some(workspace), body).await?,
    ))
}

pub async fn knowledge_document_reindex(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    validate_table("knowledge_documents", SCOPED_TABLES)?;
    let workspace = workspace_for(&state, &headers, &user).await?;
    let document = get_row(&state.pool, "knowledge_documents", id, Some(workspace)).await?;

    let content_hash = document
        .get("content_hash")
        .and_then(Value::as_str)
        .unwrap_or("");
    let key_source = format!("reindex:{workspace}:{id}:{content_hash}");
    let idempotency_key = idempotency::request_hash(key_source.as_bytes());
    let job_id = crate::jobs::enqueue(
        &state.pool,
        workspace,
        "generate_embeddings",
        &idempotency_key,
        json!({
            "workspace_id": workspace,
            "document_id": id,
            "content_hash": content_hash,
            "trigger": "knowledge_document_reindex",
        }),
    )
    .await?;

    Ok(Json(json!({
        "job_id": job_id,
        "document_id": id,
        "status": "queued",
    })))
}

pub async fn knowledge_search(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Json(payload): Json<Value>,
) -> ApiResult<Json<Value>> {
    let workspace = workspace_for(&state, &headers, &user).await?;
    entitlement::require(&state.pool, user.id, workspace, "ai_assistant").await?;

    // Query embeddings are produced asynchronously, so the caller supplies the
    // vector. Accept a couple of common aliases for compatibility.
    let embedding = payload
        .get("embedding")
        .or_else(|| payload.get("query_embedding"))
        .or_else(|| payload.get("vector"))
        .and_then(Value::as_array)
        .ok_or_else(|| {
            ApiError::validation(
                "A query `embedding` vector is required; query embeddings are generated asynchronously",
            )
        })?;

    let expected = state.config.embedding_dimensions;
    if embedding.len() != expected {
        return Err(ApiError::validation(format!(
            "Query embedding must have {expected} dimensions, got {}",
            embedding.len()
        )));
    }
    let mut vector = Vec::with_capacity(embedding.len());
    for value in embedding {
        let number = value
            .as_f64()
            .ok_or_else(|| ApiError::validation("Embedding values must be numbers"))?;
        if !number.is_finite() {
            return Err(ApiError::validation("Embedding values must be finite"));
        }
        vector.push(number as f32);
    }

    let match_count = payload
        .get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(10)
        .clamp(1, 100) as i32;
    let source_types: Option<Vec<String>> = payload
        .get("source_types")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        });

    // The RPC is SECURITY DEFINER and checks membership via app.user_id, which
    // scoped_tx sets. It also filters every joined table by the workspace.
    let mut tx = tenancy::scoped_tx(&state.pool, user.id, Some(workspace)).await?;
    let rows: Vec<Value> = sqlx::query_scalar::<_, Value>(
        "select to_jsonb(t.*) from public.search_knowledge($1, $2::extensions.vector, $3, $4) t",
    )
    .bind(workspace)
    .bind(crate::ai::to_pg_vector(&vector))
    .bind(match_count)
    .bind(source_types)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;

    let count = rows.len();
    Ok(Json(json!({"results": rows, "count": count})))
}

// Keep the import used when a caller inspects raw status codes in tests.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitelists_reject_unknown_tables() {
        assert!(validate_table("agents", SCOPED_TABLES).is_ok());
        assert!(validate_table("users; drop table agents", SCOPED_TABLES).is_err());
        assert!(validate_table("ai_providers", GLOBAL_TABLES).is_ok());
    }
}
