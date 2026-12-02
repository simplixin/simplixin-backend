//! Comment-to-DM / keyword automation configuration and audit logs.
//!
//! Every query is scoped through `tenancy::resolve` and carries
//! `workspace_id` in its predicate. Client ids never grant access by
//! themselves: referenced accounts and brands must belong to the resolved
//! workspace before they can be written into a rule.

use crate::{
    auth::AuthUser,
    error::{ApiError, ApiResult},
    service::tenancy,
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::get,
};
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

const TRIGGER_TYPES: &[&str] = &["comment_keyword", "comment_any", "dm_keyword"];
const MATCH_TYPES: &[&str] = &["contains", "exact"];
const MAX_TEXT_LEN: usize = 4_000;

/// All automation routes, ready to be `.merge()`d into the API router.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/automation/rules", get(list_rules).post(create_rule))
        .route(
            "/v1/automation/rules/{id}",
            get(get_rule).patch(update_rule).delete(delete_rule),
        )
        .route("/v1/automation/logs", get(list_logs))
        .route(
            "/v1/automation/settings/{account_id}",
            get(get_settings)
                .put(upsert_settings)
                .patch(upsert_settings),
        )
}

fn required_uuid(body: &Value, field: &str) -> ApiResult<Uuid> {
    body.get(field)
        .and_then(Value::as_str)
        .and_then(|raw| raw.parse().ok())
        .ok_or_else(|| ApiError::validation(format!("`{field}` must be a UUID")))
}

fn optional_uuid(body: &Value, field: &str) -> ApiResult<Option<Uuid>> {
    match body.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .and_then(|raw| raw.parse().ok())
            .map(Some)
            .ok_or_else(|| ApiError::validation(format!("`{field}` must be a UUID"))),
    }
}

fn optional_text(body: &Value, field: &str) -> ApiResult<Option<String>> {
    match body.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .map(|raw| Some(raw.trim().to_string()))
            .ok_or_else(|| ApiError::validation(format!("`{field}` must be text"))),
    }
}

fn optional_int(body: &Value, field: &str, min: i64, max: i64) -> ApiResult<Option<i64>> {
    match body.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let number = value
                .as_i64()
                .ok_or_else(|| ApiError::validation(format!("`{field}` must be an integer")))?;
            if number < min || number > max {
                return Err(ApiError::validation(format!(
                    "`{field}` must be between {min} and {max}"
                )));
            }
            Ok(Some(number))
        }
    }
}

fn optional_bool(body: &Value, field: &str) -> ApiResult<Option<bool>> {
    match body.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_bool()
            .map(Some)
            .ok_or_else(|| ApiError::validation(format!("`{field}` must be a boolean"))),
    }
}

fn validate_trigger(trigger: &str) -> ApiResult<()> {
    if TRIGGER_TYPES.contains(&trigger) {
        Ok(())
    } else {
        Err(ApiError::validation(format!(
            "`trigger_type` must be one of {}",
            TRIGGER_TYPES.join(", ")
        )))
    }
}

fn validate_match_type(match_type: &str) -> ApiResult<()> {
    if MATCH_TYPES.contains(&match_type) {
        Ok(())
    } else {
        Err(ApiError::validation(
            "`match_type` must be contains or exact",
        ))
    }
}

/// Keyword rules need a non-empty keyword; `comment_any` must not carry one.
fn validate_keyword(trigger: &str, keyword: Option<&str>) -> ApiResult<()> {
    match (trigger, keyword) {
        ("comment_any", Some(_)) => Err(ApiError::validation(
            "`comment_any` rules must not set a keyword",
        )),
        ("comment_keyword" | "dm_keyword", Some(word)) if word.trim().is_empty() => {
            Err(ApiError::validation("`keyword` must not be empty"))
        }
        ("comment_keyword" | "dm_keyword", None) => Err(ApiError::validation(
            "`keyword` is required for keyword rules",
        )),
        _ => Ok(()),
    }
}

fn validate_reply_text(text: &str) -> ApiResult<()> {
    if text.is_empty() || text.chars().count() > MAX_TEXT_LEN {
        Err(ApiError::validation(format!(
            "`reply_dm_text` must be 1..{MAX_TEXT_LEN} characters"
        )))
    } else {
        Ok(())
    }
}

async fn account_in_workspace(
    pool: &PgPool,
    account_id: Uuid,
    workspace_id: Uuid,
) -> ApiResult<bool> {
    sqlx::query_scalar(
        "select exists(select 1 from public.social_accounts
           where id = $1 and workspace_id = $2)",
    )
    .bind(account_id)
    .bind(workspace_id)
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}

async fn brand_in_workspace(pool: &PgPool, brand_id: Uuid, workspace_id: Uuid) -> ApiResult<bool> {
    sqlx::query_scalar(
        "select exists(select 1 from public.brands
           where id = $1 and workspace_id = $2)",
    )
    .bind(brand_id)
    .bind(workspace_id)
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}

pub async fn list_rules(
    State(state): State<AppState>,
    user: AuthUser,
) -> ApiResult<Json<Vec<Value>>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let rows: Vec<Value> = sqlx::query_scalar(
        r#"
        select to_jsonb(r.*) from public.automation_rules r
        where r.workspace_id = $1
        order by r.priority, r.created_at
        "#,
    )
    .bind(workspace.workspace_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows))
}

pub async fn get_rule(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let row: Option<Value> = sqlx::query_scalar(
        r#"select to_jsonb(r.*) from public.automation_rules r
           where r.id = $1 and r.workspace_id = $2"#,
    )
    .bind(id)
    .bind(workspace.workspace_id)
    .fetch_optional(&state.pool)
    .await?;
    row.map(Json)
        .ok_or_else(|| ApiError::not_found("Automation rule not found"))
}

pub async fn create_rule(
    State(state): State<AppState>,
    user: AuthUser,
    Json(payload): Json<Value>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let account_id = required_uuid(&payload, "account_id")?;
    let brand_id = required_uuid(&payload, "brand_id")?;
    if !account_in_workspace(&state.pool, account_id, workspace.workspace_id).await? {
        return Err(ApiError::not_found(
            "Social account not found in this workspace",
        ));
    }
    if !brand_in_workspace(&state.pool, brand_id, workspace.workspace_id).await? {
        return Err(ApiError::not_found("Brand not found in this workspace"));
    }

    let trigger =
        optional_text(&payload, "trigger_type")?.unwrap_or_else(|| "comment_keyword".to_string());
    validate_trigger(&trigger)?;
    let keyword = optional_text(&payload, "keyword")?;
    validate_keyword(&trigger, keyword.as_deref())?;
    let match_type =
        optional_text(&payload, "match_type")?.unwrap_or_else(|| "contains".to_string());
    validate_match_type(&match_type)?;
    let reply_text = required_text(&payload, "reply_dm_text")?;
    validate_reply_text(&reply_text)?;
    let link = optional_text(&payload, "reply_dm_link")?;
    let cooldown = optional_int(&payload, "cooldown_hours", 0, 10_000)?.unwrap_or(24);
    let priority = optional_int(&payload, "priority", -1_000_000, 1_000_000)?.unwrap_or(100);
    let is_active = optional_bool(&payload, "is_active")?.unwrap_or(true);

    let row: Value = sqlx::query_scalar(
        r#"
        insert into public.automation_rules
          (workspace_id, account_id, brand_id, trigger_type, keyword, match_type,
           reply_dm_text, reply_dm_link, cooldown_hours, priority, is_active)
        values ($1, $2, $3, $4::text::automation_trigger_type, $5, $6,
                $7, $8, $9, $10, $11)
        returning to_jsonb(automation_rules)
        "#,
    )
    .bind(workspace.workspace_id)
    .bind(account_id)
    .bind(brand_id)
    .bind(&trigger)
    .bind(keyword)
    .bind(&match_type)
    .bind(&reply_text)
    .bind(link)
    .bind(cooldown as i32)
    .bind(priority as i32)
    .bind(is_active)
    .fetch_one(&state.pool)
    .await?;
    Ok((StatusCode::CREATED, Json(row)))
}

pub async fn update_rule(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Json(payload): Json<Value>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let existing: Value = sqlx::query_scalar(
        r#"select to_jsonb(r.*) from public.automation_rules r
           where r.id = $1 and r.workspace_id = $2"#,
    )
    .bind(id)
    .bind(workspace.workspace_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("Automation rule not found"))?;

    let account_id = optional_uuid(&payload, "account_id")?;
    if let Some(account_id) = account_id
        && !account_in_workspace(&state.pool, account_id, workspace.workspace_id).await?
    {
        return Err(ApiError::not_found(
            "Social account not found in this workspace",
        ));
    }
    let brand_id = optional_uuid(&payload, "brand_id")?;
    if let Some(brand_id) = brand_id
        && !brand_in_workspace(&state.pool, brand_id, workspace.workspace_id).await?
    {
        return Err(ApiError::not_found("Brand not found in this workspace"));
    }

    let trigger = optional_text(&payload, "trigger_type")?.unwrap_or_else(|| {
        existing
            .get("trigger_type")
            .and_then(Value::as_str)
            .unwrap_or("comment_keyword")
            .to_string()
    });
    validate_trigger(&trigger)?;
    let keyword = if payload.get("keyword").is_some() {
        optional_text(&payload, "keyword")?
    } else {
        existing
            .get("keyword")
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    validate_keyword(&trigger, keyword.as_deref())?;

    let match_type = optional_text(&payload, "match_type")?.unwrap_or_else(|| {
        existing
            .get("match_type")
            .and_then(Value::as_str)
            .unwrap_or("contains")
            .to_string()
    });
    validate_match_type(&match_type)?;
    let reply_text = optional_text(&payload, "reply_dm_text")?.unwrap_or_else(|| {
        existing
            .get("reply_dm_text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    });
    validate_reply_text(&reply_text)?;

    let has_keyword = payload.get("keyword").is_some();
    let has_link = payload.get("reply_dm_link").is_some();
    let link = optional_text(&payload, "reply_dm_link")?;

    let row: Option<Value> = sqlx::query_scalar(
        r#"
        update public.automation_rules set
          account_id = coalesce($3, account_id),
          brand_id = coalesce($4, brand_id),
          trigger_type = coalesce($5::text::automation_trigger_type, trigger_type),
          keyword = case when $6::boolean then $7 else keyword end,
          match_type = coalesce($8, match_type),
          reply_dm_text = coalesce($9, reply_dm_text),
          reply_dm_link = case when $10::boolean then $11 else reply_dm_link end,
          cooldown_hours = coalesce($12, cooldown_hours),
          priority = coalesce($13, priority),
          is_active = coalesce($14, is_active),
          updated_at = now()
        where id = $1 and workspace_id = $2
        returning to_jsonb(automation_rules)
        "#,
    )
    .bind(id)
    .bind(workspace.workspace_id)
    .bind(account_id)
    .bind(brand_id)
    .bind(&trigger)
    .bind(has_keyword)
    .bind(keyword)
    .bind(&match_type)
    .bind(Some(reply_text))
    .bind(has_link)
    .bind(link)
    .bind(optional_int(&payload, "cooldown_hours", 0, 10_000)?.map(|value| value as i32))
    .bind(optional_int(&payload, "priority", -1_000_000, 1_000_000)?.map(|value| value as i32))
    .bind(optional_bool(&payload, "is_active")?)
    .fetch_optional(&state.pool)
    .await?;
    row.map(Json)
        .ok_or_else(|| ApiError::not_found("Automation rule not found"))
}

pub async fn delete_rule(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let result =
        sqlx::query("delete from public.automation_rules where id = $1 and workspace_id = $2")
            .bind(id)
            .bind(workspace.workspace_id)
            .execute(&state.pool)
            .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::not_found("Automation rule not found"));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
pub struct LogQuery {
    pub account_id: Option<Uuid>,
    pub rule_id: Option<Uuid>,
    pub status: Option<String>,
    pub limit: Option<i64>,
}

pub async fn list_logs(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<LogQuery>,
) -> ApiResult<Json<Vec<Value>>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let rows: Vec<Value> = sqlx::query_scalar(
        r#"
        select to_jsonb(l.*) from public.automation_logs l
        where l.workspace_id = $1
          and ($2::uuid is null or l.account_id = $2)
          and ($3::uuid is null or l.rule_id = $3)
          and ($4::text is null or l.status::text = $4)
        order by l.created_at desc
        limit $5
        "#,
    )
    .bind(workspace.workspace_id)
    .bind(query.account_id)
    .bind(query.rule_id)
    .bind(query.status)
    .bind(limit)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows))
}

pub async fn get_settings(
    State(state): State<AppState>,
    user: AuthUser,
    Path(account_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let row: Option<Value> = sqlx::query_scalar(
        r#"select to_jsonb(s.*) from public.automation_settings s
           where s.account_id = $1 and s.workspace_id = $2"#,
    )
    .bind(account_id)
    .bind(workspace.workspace_id)
    .fetch_optional(&state.pool)
    .await?;
    row.map(Json)
        .ok_or_else(|| ApiError::not_found("Automation settings not found"))
}

pub async fn upsert_settings(
    State(state): State<AppState>,
    user: AuthUser,
    Path(account_id): Path<Uuid>,
    Json(payload): Json<Value>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    if !account_in_workspace(&state.pool, account_id, workspace.workspace_id).await? {
        return Err(ApiError::not_found(
            "Social account not found in this workspace",
        ));
    }
    let is_enabled = optional_bool(&payload, "is_enabled")?.unwrap_or(true);
    let cooldown = optional_int(&payload, "default_cooldown_hours", 0, 10_000)?.unwrap_or(24);
    let daily_limit = optional_int(&payload, "daily_dm_limit", 0, 1_000_000)?.unwrap_or(1_000);

    let row: Value = sqlx::query_scalar(
        r#"
        insert into public.automation_settings
          (account_id, workspace_id, is_enabled, default_cooldown_hours, daily_dm_limit)
        values ($1, $2, $3, $4, $5)
        on conflict (account_id) do update set
          is_enabled = excluded.is_enabled,
          default_cooldown_hours = excluded.default_cooldown_hours,
          daily_dm_limit = excluded.daily_dm_limit,
          updated_at = now()
        returning to_jsonb(automation_settings)
        "#,
    )
    .bind(account_id)
    .bind(workspace.workspace_id)
    .bind(is_enabled)
    .bind(cooldown as i32)
    .bind(daily_limit as i32)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(row))
}

/// Non-empty required text field with a precise error message.
fn required_text(body: &Value, field: &str) -> ApiResult<String> {
    body.get(field)
        .and_then(Value::as_str)
        .map(|raw| raw.trim().to_string())
        .ok_or_else(|| ApiError::validation(format!("`{field}` is required")))
}
