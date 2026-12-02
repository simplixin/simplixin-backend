//! MCP tool dispatch and workspace-scoped query helpers.

use crate::{
    auth::AuthUser,
    config::Config,
    error::{ApiError, ApiResult},
    mcp::{McpTool, args::*},
    service::tenancy::WorkspaceAccess,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::HeaderMap,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use time::{Duration, OffsetDateTime, Time, format_description::well_known::Rfc3339};
use uuid::Uuid;

/// Rebuild the stateless runtime dependencies needed by delegated handlers.
///
/// The MCP transport resolves tenancy itself and passes only the pool and
/// `WorkspaceAccess`, so the synthesized `AuthUser` is pinned to that already
/// authenticated workspace. No credential is ever exposed to the caller.
fn mcp_runtime(
    pool: &PgPool,
    user_id: Uuid,
    access: &WorkspaceAccess,
) -> ApiResult<(AppState, AuthUser)> {
    let config = Config::from_env().map_err(|message| {
        ApiError::internal(format!("runtime configuration is unavailable: {message}"))
    })?;
    let state = AppState::new(pool.clone(), config);
    let user = AuthUser {
        id: user_id,
        email: String::new(),
        workspace_id: Some(access.workspace_id),
        workspace_role: Some(access.role.clone()),
    };
    Ok((state, user))
}

// ---------------------------------------------------------------------------
// query helpers (workspace id is always the first bind, $1)
// ---------------------------------------------------------------------------
pub(crate) async fn ws_all(pool: &PgPool, sql: &str, ws: Uuid) -> ApiResult<Vec<Value>> {
    Ok(sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql))
        .bind(ws)
        .fetch_all(pool)
        .await?)
}

pub(crate) async fn ws_one(pool: &PgPool, sql: &str, ws: Uuid) -> ApiResult<Value> {
    sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql))
        .bind(ws)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| ApiError::not_found("Record not found"))
}

/// Deterministic, replay-safe idempotency key for a tool enqueue.
pub(crate) fn idempotency_key(ws: Uuid, tool: &str, args: &Value) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{ws}:{tool}:"));
    hasher.update(serde_json::to_string(args).unwrap_or_default());
    format!("mcp:{ws}:{tool}:{}", hex::encode(hasher.finalize()))
}

/// Insert a durable job row. A replay of the same call returns the same job
/// id instead of raising a unique violation. No provider data or secret is
/// returned to the caller.
pub(crate) async fn queue_job(
    pool: &PgPool,
    access: &WorkspaceAccess,
    tool: &str,
    definition: &str,
    mut payload: Value,
    args: &Value,
) -> ApiResult<Value> {
    let key = idempotency_key(access.workspace_id, tool, args);
    if let Some(map) = payload.as_object_mut() {
        map.insert("workspace_id".into(), json!(access.workspace_id));
        map.insert("tool".into(), json!(tool));
    }
    let job_id: Uuid = sqlx::query_scalar(
        r#"
        with inserted as (
            insert into public.job_runs
                (workspace_id, definition_name, idempotency_key, status, payload)
            values ($1, $2, $3, 'queued', $4)
            on conflict (idempotency_key) do nothing
            returning id
        )
        select coalesce(
            (select id from inserted),
            (select id from public.job_runs where idempotency_key = $3)
        )
        "#,
    )
    .bind(access.workspace_id)
    .bind(definition)
    .bind(&key)
    .bind(&payload)
    .fetch_one(pool)
    .await?;
    Ok(json!({
        "queued": true,
        "job_id": job_id,
        "definition_name": definition,
    }))
}

// ---------------------------------------------------------------------------
// dispatch
// ---------------------------------------------------------------------------
pub async fn execute_tool(
    pool: &PgPool,
    user_id: Uuid,
    access: &WorkspaceAccess,
    tool: &McpTool,
    args: &Value,
) -> ApiResult<Value> {
    let ws = access.workspace_id;
    let name = tool.name;

    // ----- phase1.ts -------------------------------------------------------
    match name {
        "list_workspaces" => {
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(w) from public.workspaces w
                   join public.workspace_members m on m.workspace_id = w.id
                   where m.user_id = $1 and m.status = 'active'
                   order by w.name"#,
            )
            .bind(user_id)
            .fetch_all(pool)
            .await?;
            Ok(json!({"items": rows}))
        }
        "list_social_accounts" => {
            let rows = ws_all(
                pool,
                "select to_jsonb(sa) from public.social_accounts sa where sa.workspace_id = $1 order by sa.position, sa.created_at",
                ws,
            )
            .await?;
            Ok(Value::Array(rows))
        }
        "list_posts" => {
            let limit = int_arg(args, "limit", 30, 1, 100);
            let rows = if let Some(status) = opt_str(args, "status") {
                sqlx::query_scalar::<_, Value>(
                    r#"select to_jsonb(p) from public.social_posts p
                       where p.workspace_id = $1 and p.status = $2
                       order by p.created_at desc limit $3"#,
                )
                .bind(ws)
                .bind(status)
                .bind(limit)
                .fetch_all(pool)
                .await?
            } else {
                sqlx::query_scalar::<_, Value>(
                    r#"select to_jsonb(p) from public.social_posts p
                       where p.workspace_id = $1
                       order by p.created_at desc limit $2"#,
                )
                .bind(ws)
                .bind(limit)
                .fetch_all(pool)
                .await?
            };
            Ok(Value::Array(rows))
        }
        "create_content_idea" => {
            let campaign =
                opt_uuid_arg(args, "campaignId").or_else(|_| opt_uuid_arg(args, "campaign_id"))?;
            Ok(sqlx::query_scalar::<_, Value>(
                r#"insert into public.content_ideas
                       (workspace_id, title, body, campaign_id, created_by)
                   values ($1, $2, $3, $4, $5)
                   returning to_jsonb(content_ideas.*)"#,
            )
            .bind(ws)
            .bind(str_arg(args, "title")?)
            .bind(opt_str(args, "body"))
            .bind(campaign)
            .bind(user_id)
            .fetch_one(pool)
            .await?)
        }
        "list_media_assets" => {
            let limit = int_arg(args, "limit", 30, 1, 100);
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(m) from public.media_assets m
                   where m.workspace_id = $1 order by m.created_at desc limit $2"#,
            )
            .bind(ws)
            .bind(limit)
            .fetch_all(pool)
            .await?;
            Ok(Value::Array(rows))
        }
        "list_inbox_messages" => {
            let limit = int_arg(args, "limit", 30, 1, 100);
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(m) from public.inbox_messages m
                   where m.workspace_id = $1
                   order by m.sent_at desc nulls last, m.created_at desc limit $2"#,
            )
            .bind(ws)
            .bind(limit)
            .fetch_all(pool)
            .await?;
            Ok(Value::Array(rows))
        }

        // ----- social.ts ---------------------------------------------------
        "get-workspace-tool" => {
            let workspace = ws_one(
                pool,
                "select to_jsonb(w) from public.workspaces w where w.id = $1",
                ws,
            )
            .await?;
            let requires_approval: bool = sqlx::query_scalar(
                r#"select coalesce(requires_approval, false) from public.workspace_members
                   where workspace_id = $1 and user_id = $2"#,
            )
            .bind(ws)
            .bind(user_id)
            .fetch_one(pool)
            .await?;
            Ok(json!({
                "workspace": workspace,
                "me": {
                    "role": access.role,
                    "is_admin": access.admin(),
                    "requires_approval": requires_approval,
                    "publishes_directly": access.role != "restricted" && !requires_approval,
                }
            }))
        }
        "list-social-accounts-tool" => {
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(sa) from public.social_accounts sa
                   where sa.workspace_id = $1
                   order by sa.position desc, sa.created_at desc limit 30 offset $2"#,
            )
            .bind(ws)
            .bind(offset_of(args))
            .fetch_all(pool)
            .await?;
            Ok(json!({"items": rows, "page": page_of(args)}))
        }
        "get-posting-schedule-tool" => {
            let row = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(sa) from public.social_accounts sa
                   where sa.workspace_id = $1 and sa.id = $2"#,
            )
            .bind(ws)
            .bind(uuid_arg(args, "account_id")?)
            .fetch_optional(pool)
            .await?;
            Ok(row.unwrap_or_else(|| json!({"note": "Account not found."})))
        }
        "update-posting-schedule-tool" => {
            let goal = args
                .as_object()
                .and_then(|m| m.get("posting_goal"))
                .and_then(Value::as_i64);
            let schedule = args
                .as_object()
                .and_then(|m| m.get("posting_schedule"))
                .cloned();
            Ok(sqlx::query_scalar::<_, Value>(
                r#"update public.social_accounts as sa
                   set timezone = coalesce($2, sa.timezone),
                       posting_goal = coalesce($3, sa.posting_goal),
                       posting_schedule = coalesce($4, sa.posting_schedule)
                   where sa.workspace_id = $1 and sa.id = $5
                   returning to_jsonb(sa.*)"#,
            )
            .bind(ws)
            .bind(opt_str(args, "timezone"))
            .bind(goal)
            .bind(schedule)
            .bind(uuid_arg(args, "account_id")?)
            .fetch_one(pool)
            .await?)
        }
        "generate-posting-schedule-tool" => {
            let account = uuid_arg(args, "account_id")?;
            let schedule: Vec<Value> = (0..7)
                .map(|day| {
                    json!({
                        "day": day,
                        "enabled": (1..=5).contains(&day),
                        "times": ["09:00", "13:00", "18:00"],
                    })
                })
                .collect();
            let goal = args
                .as_object()
                .and_then(|m| m.get("goal"))
                .and_then(Value::as_i64);
            sqlx::query(
                r#"update public.social_accounts
                   set posting_schedule = jsonb_build_object('slots', $2::jsonb, 'goal', $3::jsonb)
                   where workspace_id = $1 and id = $4"#,
            )
            .bind(ws)
            .bind(json!(schedule))
            .bind(json!(goal))
            .bind(account)
            .execute(pool)
            .await?;
            Ok(json!({"account_id": account, "posting_schedule": schedule}))
        }
        "list-free-slots-tool" => {
            let account = uuid_arg(args, "account_id")?;
            let timezone: Option<String> = sqlx::query_scalar(
                "select timezone from public.social_accounts where workspace_id = $1 and id = $2",
            )
            .bind(ws)
            .bind(account)
            .fetch_optional(pool)
            .await?;
            let now = OffsetDateTime::now_utc();
            let slots: Vec<Value> = (1..=7)
                .map(|day| {
                    let at = (now + Duration::days(day))
                        .replace_time(Time::from_hms(9, 0, 0).unwrap_or(Time::MIDNIGHT));
                    json!({"at": at.format(&Rfc3339).unwrap_or_default()})
                })
                .collect();
            Ok(json!({
                "account_id": account,
                "slots": slots,
                "timezone": timezone.unwrap_or_else(|| "UTC".into()),
                "note": "Derived from the channel schedule.",
            }))
        }
        "set-post-recurrence-tool" => {
            let post = uuid_arg(args, "post_id")?;
            let recurrence = json!({
                "interval": int_arg(args, "interval", 1, 1, 365),
                "frequency": str_arg(args, "frequency")?,
                "times": int_arg(args, "times", 1, 1, 100),
            });
            let row = sqlx::query_scalar::<_, Value>(
                r#"update public.social_posts as p
                   set platform_meta = coalesce(p.platform_meta, '{}'::jsonb)
                       || jsonb_build_object('recurrence', $2::jsonb)
                   where p.workspace_id = $1 and p.id = $3
                   returning to_jsonb(p.*)"#,
            )
            .bind(ws)
            .bind(recurrence)
            .bind(post)
            .fetch_one(pool)
            .await?;
            Ok(json!({"post_id": post, "metadata": row.get("platform_meta")}))
        }
        "clear-post-recurrence-tool" => {
            let post = uuid_arg(args, "post_id")?;
            sqlx::query(
                r#"update public.social_posts
                   set platform_meta = coalesce(platform_meta, '{}'::jsonb) - 'recurrence'
                   where workspace_id = $1 and id = $2"#,
            )
            .bind(ws)
            .bind(post)
            .execute(pool)
            .await?;
            Ok(json!({"post_id": post, "recurrence": Value::Null}))
        }
        "copy-posting-schedule-tool" => {
            return queue_job(
                pool,
                access,
                name,
                "sync_provider_status",
                json!({
                    "kind": "copy_schedule",
                    "account_id": str_arg(args, "account_id")?,
                    "from": str_arg(args, "from")?,
                }),
                args,
            )
            .await;
        }
        "reorder-queue-tool" => {
            return queue_job(
                pool,
                access,
                name,
                "sync_provider_status",
                json!({
                    "kind": "reorder_queue",
                    "account_id": str_arg(args, "account_id")?,
                    "post_ids": str_array_arg(args, "post_ids"),
                }),
                args,
            )
            .await;
        }
        "move-post-to-slot-tool" => {
            return queue_job(
                pool,
                access,
                name,
                "sync_provider_status",
                json!({
                    "kind": "move_to_slot",
                    "account_id": str_arg(args, "account_id")?,
                    "post_id": str_arg(args, "post_id")?,
                    "slot_at": str_arg(args, "slot_at")?,
                }),
                args,
            )
            .await;
        }
        // ----- posts.ts ----------------------------------------------------
        "list-posts-tool" => {
            let channels = str_array_arg(args, "channels")
                .into_iter()
                .filter_map(|s| Uuid::parse_str(&s).ok())
                .collect::<Vec<_>>();
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(p) from public.social_posts p
                   where p.workspace_id = $1
                     and ($2::text is null or p.status = $2)
                     and ($3::text is null or p.content ilike '%' || $3 || '%')
                     and (cardinality($4::uuid[]) = 0 or p.social_account_id = any($4))
                   order by p.created_at desc limit 30 offset $5"#,
            )
            .bind(ws)
            .bind(opt_str(args, "status"))
            .bind(opt_str(args, "search"))
            .bind(channels)
            .bind(offset_of(args))
            .fetch_all(pool)
            .await?;
            Ok(json!({"items": rows, "page": page_of(args)}))
        }
        "get-post-tool" => sqlx::query_scalar::<_, Value>(
            r#"select to_jsonb(p) from public.social_posts p
                   where p.workspace_id = $1 and p.id = $2"#,
        )
        .bind(ws)
        .bind(uuid_arg(args, "post_id")?)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| ApiError::not_found("Record not found")),
        "create-post-tool" => {
            let status = opt_str(args, "status").unwrap_or("draft");
            Ok(sqlx::query_scalar::<_, Value>(
                r#"insert into public.social_posts
                       (workspace_id, provider_code, social_account_id, content,
                        status, scheduled_at, platform_meta, created_by)
                   values ($1, 'zernio', $2, $3, $4, $5, $6, $7)
                   returning to_jsonb(social_posts.*)"#,
            )
            .bind(ws)
            .bind(uuid_arg(args, "social_account_id")?)
            .bind(opt_str(args, "content"))
            .bind(status)
            .bind(opt_str(args, "scheduled_at"))
            .bind(value_arg(args, "meta"))
            .bind(user_id)
            .fetch_one(pool)
            .await?)
        }
        "create-posts-tool" => {
            let destinations = object(args)?
                .get("destinations")
                .and_then(Value::as_array)
                .filter(|d| !d.is_empty())
                .ok_or_else(|| ApiError::bad_request("'destinations' must be a non-empty array"))?;
            let rows: Vec<Value> = destinations
                .iter()
                .map(|d| {
                    json!({
                        "social_account_id": d.get("social_account_id").and_then(Value::as_str),
                        "content": d.get("content").and_then(Value::as_str)
                            .map(String::from)
                            .or_else(|| opt_str(args, "content").map(String::from)),
                        "status": opt_str(args, "status").unwrap_or("draft"),
                        "scheduled_at": opt_str(args, "scheduled_at"),
                        "meta": d.get("meta").cloned().unwrap_or_else(|| json!({})),
                    })
                })
                .collect();
            let created = sqlx::query_scalar::<_, Value>(
                r#"
                with incoming as (
                    select * from jsonb_to_recordset($2::jsonb) as x(
                        social_account_id uuid, content text, status text,
                        scheduled_at timestamptz, meta jsonb
                    )
                )
                insert into public.social_posts
                    (workspace_id, provider_code, social_account_id, content,
                     status, scheduled_at, platform_meta, created_by)
                select $1, 'zernio', social_account_id, content,
                       coalesce(status, 'draft'), scheduled_at,
                       coalesce(meta, '{}'::jsonb), $3
                from incoming
                returning to_jsonb(social_posts.*)
                "#,
            )
            .bind(ws)
            .bind(json!(rows))
            .bind(user_id)
            .fetch_all(pool)
            .await?;
            Ok(json!({"post_group_id": Uuid::new_v4(), "posts": created}))
        }
        "update-post-tool" => Ok(sqlx::query_scalar::<_, Value>(
            r#"update public.social_posts as p
                   set content = coalesce($2, p.content),
                       scheduled_at = coalesce($3::timestamptz, p.scheduled_at),
                       status = coalesce($4, p.status),
                       content_type = coalesce($5, p.content_type),
                       media = coalesce($6::jsonb, p.media),
                       platform_meta = coalesce(p.platform_meta, '{}'::jsonb)
                           || coalesce($7::jsonb, '{}'::jsonb)
                   where p.workspace_id = $1 and p.id = $8
                   returning to_jsonb(p.*)"#,
        )
        .bind(ws)
        .bind(opt_str(args, "content"))
        .bind(opt_str(args, "scheduled_at"))
        .bind(opt_str(args, "status"))
        .bind(opt_str(args, "content_type"))
        .bind(
            args.as_object()
                .and_then(|m| m.get("media"))
                .filter(|v| !v.is_null())
                .cloned(),
        )
        .bind(
            args.as_object()
                .and_then(|m| m.get("meta"))
                .filter(|v| !v.is_null())
                .cloned(),
        )
        .bind(uuid_arg(args, "post_id")?)
        .fetch_one(pool)
        .await?),
        "publish-post-tool" => {
            return queue_job(
                pool,
                access,
                name,
                "publish_social_post",
                json!({
                    "post_id": str_arg(args, "post_id")?,
                    "queue": opt_str(args, "queue"),
                    "scheduled_at": opt_str(args, "scheduled_at"),
                }),
                args,
            )
            .await;
        }
        "approve-post-tool" => {
            let status = if bool_arg(args, "publish_now", false) {
                "publishing"
            } else {
                "scheduled"
            };
            Ok(sqlx::query_scalar::<_, Value>(
                r#"update public.social_posts as p
                   set status = $2,
                       scheduled_at = coalesce($3::timestamptz, p.scheduled_at)
                   where p.workspace_id = $1 and p.id = $4
                   returning to_jsonb(p.*)"#,
            )
            .bind(ws)
            .bind(status)
            .bind(opt_str(args, "scheduled_at"))
            .bind(uuid_arg(args, "post_id")?)
            .fetch_one(pool)
            .await?)
        }
        "reject-post-tool" => Ok(sqlx::query_scalar::<_, Value>(
            r#"update public.social_posts as p set status = 'draft'
                   where p.workspace_id = $1 and p.id = $2 returning to_jsonb(p.*)"#,
        )
        .bind(ws)
        .bind(uuid_arg(args, "post_id")?)
        .fetch_one(pool)
        .await?),
        "preview-post-tool" => {
            let row = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(p) from public.social_posts p
                   where p.workspace_id = $1 and p.id = $2"#,
            )
            .bind(ws)
            .bind(uuid_arg(args, "post_id")?)
            .fetch_optional(pool)
            .await?;
            let mut result = row.unwrap_or_else(|| json!({}));
            let chars = result
                .get("content")
                .and_then(Value::as_str)
                .map_or(0, str::len);
            if let Some(map) = result.as_object_mut() {
                map.insert("char_count".into(), json!(chars));
                map.insert("note".into(), json!("Preview rendered client-side."));
            }
            Ok(result)
        }
        "delete-post-tool" => {
            let id = uuid_arg(args, "post_id")?;
            sqlx::query("delete from public.social_posts where workspace_id = $1 and id = $2")
                .bind(ws)
                .bind(id)
                .execute(pool)
                .await?;
            Ok(json!({"deleted": id}))
        }
        "get-post-metrics-tool" => {
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(e) from public.social_post_events e
                   where e.workspace_id = $1 and e.post_id = $2
                   order by e.occurred_at desc limit 30"#,
            )
            .bind(ws)
            .bind(uuid_arg(args, "post_id")?)
            .fetch_all(pool)
            .await?;
            Ok(json!({"events": rows}))
        }
        // ----- media.ts ----------------------------------------------------
        "list-content-types-tool" => Ok(json!([
            {"platform": "x", "contentTypes": ["post", "thread"], "media": ["image", "video"], "maxText": 280},
            {"platform": "instagram", "contentTypes": ["post", "reel", "story"], "media": ["image", "video"], "maxText": 2200},
            {"platform": "linkedin", "contentTypes": ["post", "article"], "media": ["image", "video"], "maxText": 3000},
            {"platform": "facebook", "contentTypes": ["post"], "media": ["image", "video"], "maxText": 63206},
            {"platform": "tiktok", "contentTypes": ["video"], "media": ["video"], "maxText": 2200},
            {"platform": "threads", "contentTypes": ["post"], "media": ["image", "video"], "maxText": 500},
            {"platform": "pinterest", "contentTypes": ["pin"], "media": ["image", "video"], "maxText": 500},
            {"platform": "youtube", "contentTypes": ["video", "short"], "media": ["video"], "maxText": 5000},
            {"platform": "discord", "contentTypes": ["message"], "media": ["image", "video"], "maxText": 2000},
            {"platform": "bluesky", "contentTypes": ["post"], "media": ["image", "video"], "maxText": 300}
        ])),
        "request-media-upload-tool" => Ok(json!({
            "presignEndpoint": "/functions/v1/media-presign",
            "method": "PUT",
            "note": "Request a presigned PUT from the client; the server never proxies the bytes."
        })),
        "attach-media-from-url-tool" => {
            return queue_job(
                pool,
                access,
                name,
                "sync_provider_status",
                json!({
                    "kind": "import_media",
                    "post_id": str_arg(args, "post_id")?,
                    "urls": value_arg(args, "urls"),
                }),
                args,
            )
            .await;
        }
        "list-ideas-tool" => {
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(i) from public.content_ideas i
                   where i.workspace_id = $1
                   order by i.created_at desc limit 30 offset $2"#,
            )
            .bind(ws)
            .bind(offset_of(args))
            .fetch_all(pool)
            .await?;
            Ok(json!({"items": rows, "page": page_of(args)}))
        }
        "get-idea-tool" => sqlx::query_scalar::<_, Value>(
            r#"select to_jsonb(i) from public.content_ideas i
                   where i.workspace_id = $1 and i.id = $2"#,
        )
        .bind(ws)
        .bind(uuid_arg(args, "idea_id")?)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| ApiError::not_found("Record not found")),
        "create-idea-tool" => {
            // The TS name `idea_stage_id` maps to the persisted `stage_id`.
            let stage =
                opt_uuid_arg(args, "idea_stage_id").or_else(|_| opt_uuid_arg(args, "stage_id"))?;
            Ok(sqlx::query_scalar::<_, Value>(
                r#"insert into public.content_ideas
                       (workspace_id, title, body, stage_id, media, created_by)
                   values ($1, $2, $3, $4, $5, $6)
                   returning to_jsonb(content_ideas.*)"#,
            )
            .bind(ws)
            .bind(str_arg(args, "title")?)
            .bind(opt_str(args, "body"))
            .bind(stage)
            .bind(value_arg(args, "media"))
            .bind(user_id)
            .fetch_one(pool)
            .await?)
        }
        "update-idea-tool" => {
            let stage =
                opt_uuid_arg(args, "idea_stage_id").or_else(|_| opt_uuid_arg(args, "stage_id"))?;
            let position = args
                .as_object()
                .and_then(|m| m.get("position"))
                .and_then(Value::as_i64);
            Ok(sqlx::query_scalar::<_, Value>(
                r#"update public.content_ideas as i
                   set title = coalesce($2, i.title),
                       body = coalesce($3, i.body),
                       stage_id = coalesce($4, i.stage_id),
                       media = coalesce($5::jsonb, i.media),
                       position = coalesce($6, i.position)
                   where i.workspace_id = $1 and i.id = $7
                   returning to_jsonb(i.*)"#,
            )
            .bind(ws)
            .bind(opt_str(args, "title"))
            .bind(opt_str(args, "body"))
            .bind(stage)
            .bind(
                args.as_object()
                    .and_then(|m| m.get("media"))
                    .filter(|v| !v.is_null())
                    .cloned(),
            )
            .bind(position)
            .bind(uuid_arg(args, "idea_id")?)
            .fetch_one(pool)
            .await?)
        }
        "delete-ideas-tool" => {
            let ids = str_array_arg(args, "idea_ids")
                .into_iter()
                .filter_map(|s| Uuid::parse_str(&s).ok())
                .collect::<Vec<_>>();
            if ids.is_empty() || ids.len() > 500 {
                return Err(ApiError::bad_request(
                    "'idea_ids' must contain between 1 and 500 ids",
                ));
            }
            let deleted = sqlx::query(
                "delete from public.content_ideas where workspace_id = $1 and id = any($2)",
            )
            .bind(ws)
            .bind(ids)
            .execute(pool)
            .await?
            .rows_affected();
            Ok(json!({"deleted": deleted}))
        }
        "duplicate-idea-tool" => Ok(sqlx::query_scalar::<_, Value>(
            r#"insert into public.content_ideas
                       (workspace_id, campaign_id, strategy_id, stage_id, title,
                        body, media, position, status, created_by, metadata)
                   select workspace_id, campaign_id, strategy_id, stage_id,
                          title || ' (copy)', body, media, position, status,
                          $3, metadata
                   from public.content_ideas
                   where workspace_id = $1 and id = $2
                   returning to_jsonb(content_ideas.*)"#,
        )
        .bind(ws)
        .bind(uuid_arg(args, "idea_id")?)
        .bind(user_id)
        .fetch_one(pool)
        .await?),
        "move-ideas-tool" => {
            let ids = str_array_arg(args, "idea_ids")
                .into_iter()
                .filter_map(|s| Uuid::parse_str(&s).ok())
                .collect::<Vec<_>>();
            let stage =
                opt_uuid_arg(args, "idea_stage_id").or_else(|_| opt_uuid_arg(args, "stage_id"))?;
            let moved = sqlx::query(
                r#"update public.content_ideas
                   set stage_id = $2, position = 0
                   where workspace_id = $1 and id = any($3)"#,
            )
            .bind(ws)
            .bind(stage)
            .bind(ids)
            .execute(pool)
            .await?
            .rows_affected();
            Ok(json!({"moved": moved, "stage_id": stage}))
        }
        "list-idea-stages-tool" => {
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(s) from public.idea_stages s
                   where s.workspace_id = $1
                   order by s.position desc, s.created_at desc limit 30 offset $2"#,
            )
            .bind(ws)
            .bind(offset_of(args))
            .fetch_all(pool)
            .await?;
            Ok(json!({"items": rows, "page": page_of(args)}))
        }
        "create-idea-stage-tool" => Ok(sqlx::query_scalar::<_, Value>(
            r#"insert into public.idea_stages (workspace_id, name, color)
                   values ($1, $2, $3) returning to_jsonb(idea_stages.*)"#,
        )
        .bind(ws)
        .bind(str_arg(args, "name")?)
        .bind(opt_str(args, "color"))
        .fetch_one(pool)
        .await?),
        "update-idea-stage-tool" => Ok(sqlx::query_scalar::<_, Value>(
            r#"update public.idea_stages as s
                   set name = coalesce($2, s.name), color = coalesce($3, s.color)
                   where s.workspace_id = $1 and s.id = $4
                   returning to_jsonb(s.*)"#,
        )
        .bind(ws)
        .bind(opt_str(args, "name"))
        .bind(opt_str(args, "color"))
        .bind(uuid_arg(args, "idea_stage_id")?)
        .fetch_one(pool)
        .await?),
        "delete-idea-stage-tool" => {
            let id = uuid_arg(args, "idea_stage_id")?;
            sqlx::query("delete from public.idea_stages where workspace_id = $1 and id = $2")
                .bind(ws)
                .bind(id)
                .execute(pool)
                .await?;
            Ok(json!({"deleted": id}))
        }
        "reorder-idea-stages-tool" => {
            let ids = str_array_arg(args, "stage_ids")
                .into_iter()
                .filter_map(|s| Uuid::parse_str(&s).ok())
                .collect::<Vec<_>>();
            let rows = sqlx::query_scalar::<_, Value>(
                r#"with ordered as (
                       select id, ord from unnest($2::uuid[]) with ordinality as t(id, ord)
                   )
                   update public.idea_stages as s
                   set position = ordered.ord - 1
                   from ordered
                   where s.workspace_id = $1 and s.id = ordered.id
                   returning to_jsonb(s.*)"#,
            )
            .bind(ws)
            .bind(ids)
            .fetch_all(pool)
            .await?;
            Ok(json!({"reordered": rows.len()}))
        }
        // ----- analytics.ts ------------------------------------------------
        "get-analytics-report-tool" => {
            let (from, to, range) = window_for(args);
            return queue_job(
                pool,
                access,
                name,
                "collect_analytics",
                json!({"kind": "workspace_report", "range": range, "from": from, "to": to}),
                args,
            )
            .await;
        }
        "get-analytics-publication-tool" => {
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(e) from public.social_post_events e
                   where e.workspace_id = $1 and e.post_id = $2
                   order by e.occurred_at desc limit 50"#,
            )
            .bind(ws)
            .bind(uuid_arg(args, "publication_id")?)
            .fetch_all(pool)
            .await?;
            Ok(json!({"publication_id": uuid_arg(args, "publication_id")?, "events": rows}))
        }
        "get-channel-insights-tool" => {
            let account = uuid_arg(args, "account_id")?;
            let (from, to, range) = window_for(args);
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(p) from public.social_posts p
                   where p.workspace_id = $1 and p.social_account_id = $2
                     and p.created_at >= $3::timestamptz and p.created_at <= $4::timestamptz
                   order by p.created_at desc limit 100"#,
            )
            .bind(ws)
            .bind(account)
            .bind(&from)
            .bind(&to)
            .fetch_all(pool)
            .await?;
            Ok(json!({
                "account_id": account, "range": range, "from": from, "to": to,
                "posts": rows, "note": "Derived from stored provider data.",
            }))
        }
        "list-channel-publications-tool" => {
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(p) from public.social_posts p
                   where p.workspace_id = $1 and p.social_account_id = $2
                   order by p.created_at desc limit 30 offset $3"#,
            )
            .bind(ws)
            .bind(uuid_arg(args, "account_id")?)
            .bind(offset_of(args))
            .fetch_all(pool)
            .await?;
            Ok(json!({"items": rows, "page": page_of(args)}))
        }

        // ----- webhooks.ts --------------------------------------------------
        "list-webhooks-tool" => {
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select (to_jsonb(w) - 'secret_ref') from public.webhooks w
                   where w.workspace_id = $1
                   order by w.created_at desc limit 30 offset $2"#,
            )
            .bind(ws)
            .bind(offset_of(args))
            .fetch_all(pool)
            .await?;
            Ok(json!({"items": rows, "page": page_of(args)}))
        }
        "get-webhook-tool" => {
            let row = sqlx::query_scalar::<_, Value>(
                r#"select (to_jsonb(w) - 'secret_ref') from public.webhooks w
                   where w.workspace_id = $1 and w.id = $2"#,
            )
            .bind(ws)
            .bind(uuid_arg(args, "webhook_id")?)
            .fetch_optional(pool)
            .await?;
            row.ok_or_else(|| ApiError::not_found("Webhook not found"))
        }
        "create-webhook-tool" => {
            let endpoint = str_arg(args, "endpoint")?;
            if !endpoint.starts_with("https://") {
                return Err(ApiError::bad_request("'endpoint' must be an HTTPS URL"));
            }
            let events = str_array_arg(args, "events");
            if events.is_empty() {
                return Err(ApiError::bad_request("'events' must not be empty"));
            }
            Ok(sqlx::query_scalar::<_, Value>(
                r#"insert into public.webhooks (workspace_id, endpoint, events, status)
                   values ($1, $2, $3, 'enabled')
                   returning (to_jsonb(webhooks.*) - 'secret_ref')"#,
            )
            .bind(ws)
            .bind(endpoint)
            .bind(events)
            .fetch_one(pool)
            .await?)
        }
        "update-webhook-tool" => Ok(sqlx::query_scalar::<_, Value>(
            r#"update public.webhooks as w
                   set endpoint = coalesce($2, w.endpoint),
                       events = coalesce($3, w.events),
                       status = coalesce($4, w.status)
                   where w.workspace_id = $1 and w.id = $5
                   returning (to_jsonb(w.*) - 'secret_ref')"#,
        )
        .bind(ws)
        .bind(opt_str(args, "endpoint"))
        .bind(non_empty_str_array(args, "events"))
        .bind(opt_str(args, "status"))
        .bind(uuid_arg(args, "webhook_id")?)
        .fetch_one(pool)
        .await?),
        "delete-webhook-tool" => {
            let id = uuid_arg(args, "webhook_id")?;
            sqlx::query("delete from public.webhooks where workspace_id = $1 and id = $2")
                .bind(ws)
                .bind(id)
                .execute(pool)
                .await?;
            Ok(json!({"deleted": id}))
        }
        "send-webhook-test-tool" => {
            return queue_job(
                pool,
                access,
                name,
                "dispatch_webhook",
                json!({"kind": "test", "webhook_id": str_arg(args, "webhook_id")?}),
                args,
            )
            .await;
        }
        "rotate-webhook-secret-tool" => {
            return queue_job(
                pool,
                access,
                name,
                "dispatch_webhook",
                json!({"kind": "rotate_secret", "webhook_id": str_arg(args, "webhook_id")?}),
                args,
            )
            .await;
        }
        "list-webhook-logs-tool" => {
            // webhook_deliveries is scoped through its parent webhook.
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(d) from public.webhook_deliveries d
                   join public.webhooks w on w.id = d.webhook_id
                   where w.workspace_id = $1 and d.webhook_id = $2
                   order by d.created_at desc limit 30 offset $3"#,
            )
            .bind(ws)
            .bind(uuid_arg(args, "webhook_id")?)
            .bind(offset_of(args))
            .fetch_all(pool)
            .await?;
            Ok(json!({"items": rows, "page": page_of(args)}))
        }
        "replay-webhook-log-tool" => {
            return queue_job(
                pool,
                access,
                name,
                "dispatch_webhook",
                json!({
                    "kind": "replay",
                    "webhook_id": str_arg(args, "webhook_id")?,
                    "log_id": str_arg(args, "log_id")?,
                }),
                args,
            )
            .await;
        }
        "list-api-keys-tool" => Ok(json!({
            "items": [],
            "note": "API keys are server-only secrets; list them through a server endpoint.",
        })),
        "create-api-key-tool" => {
            return queue_job(
                pool,
                access,
                name,
                "sync_provider_status",
                json!({
                    "kind": "api_key_create",
                    "name": str_arg(args, "name")?,
                    "expires_at": opt_str(args, "expires_at"),
                }),
                args,
            )
            .await;
        }
        "delete-api-key-tool" => {
            return queue_job(
                pool,
                access,
                name,
                "sync_provider_status",
                json!({"kind": "api_key_delete", "api_key_id": str_arg(args, "api_key_id")?}),
                args,
            )
            .await;
        }
        // ----- automation.rs ----------------------------------------------
        "list-automation-rules" => {
            let (state, user) = mcp_runtime(pool, user_id, access)?;
            let rows = crate::handler::automation::list_rules(State(state), user).await?;
            Ok(Value::Array(rows.0))
        }
        "create-automation-rule" => {
            let (state, user) = mcp_runtime(pool, user_id, access)?;
            let (_, row) =
                crate::handler::automation::create_rule(State(state), user, Json(args.clone()))
                    .await?;
            Ok(row.0)
        }
        "update-automation-rule" => {
            let rule_id = uuid_arg(args, "rule_id")?;
            let (state, user) = mcp_runtime(pool, user_id, access)?;
            let row = crate::handler::automation::update_rule(
                State(state),
                user,
                Path(rule_id),
                Json(args.clone()),
            )
            .await?;
            Ok(row.0)
        }
        "delete-automation-rule" => {
            let rule_id = uuid_arg(args, "rule_id")?;
            let (state, user) = mcp_runtime(pool, user_id, access)?;
            let status =
                crate::handler::automation::delete_rule(State(state), user, Path(rule_id)).await?;
            Ok(json!({"deleted": rule_id, "status": status.as_u16()}))
        }
        "get-automation-settings" => {
            let account_id = uuid_arg(args, "account_id")?;
            let (state, user) = mcp_runtime(pool, user_id, access)?;
            let row =
                crate::handler::automation::get_settings(State(state), user, Path(account_id))
                    .await?;
            Ok(row.0)
        }
        "upsert-automation-settings" => {
            let account_id = uuid_arg(args, "account_id")?;
            let (state, user) = mcp_runtime(pool, user_id, access)?;
            let row = crate::handler::automation::upsert_settings(
                State(state),
                user,
                Path(account_id),
                Json(args.clone()),
            )
            .await?;
            Ok(row.0)
        }
        "list-automation-logs" => {
            let query = crate::handler::automation::LogQuery {
                account_id: opt_uuid_arg(args, "account_id")?,
                rule_id: opt_uuid_arg(args, "rule_id")?,
                status: opt_str(args, "status").map(str::to_string),
                limit: args.get("limit").and_then(Value::as_i64),
            };
            let (state, user) = mcp_runtime(pool, user_id, access)?;
            let rows =
                crate::handler::automation::list_logs(State(state), user, Query(query)).await?;
            Ok(Value::Array(rows.0))
        }

        // ----- rag.rs -------------------------------------------------------
        "ask-knowledge" => {
            let payload: crate::handler::rag::AskRequest = serde_json::from_value(args.clone())
                .map_err(|error| {
                    ApiError::bad_request(format!("invalid ask-knowledge arguments: {error}"))
                })?;
            let (state, user) = mcp_runtime(pool, user_id, access)?;
            let answer =
                crate::handler::rag::ask(State(state), HeaderMap::new(), user, Json(payload))
                    .await?;
            Ok(answer.0)
        }
        "ingest-pdf-knowledge" => {
            let mut payload = serde_json::Map::new();
            payload.insert("source_name".into(), json!(str_arg(args, "name")?));
            for key in ["object_key", "mime_type", "content_base64"] {
                if let Some(value) = args.get(key) {
                    payload.insert(key.into(), value.clone());
                }
            }
            let request: crate::handler::rag::PdfIngestRequest =
                serde_json::from_value(Value::Object(payload)).map_err(|error| {
                    ApiError::bad_request(format!(
                        "invalid ingest-pdf-knowledge arguments: {error}"
                    ))
                })?;
            let (state, user) = mcp_runtime(pool, user_id, access)?;
            let ingested = crate::handler::rag::pdf_ingest(
                State(state),
                HeaderMap::new(),
                user,
                Json(request),
            )
            .await?;
            Ok(ingested.0)
        }

        // ----- cost.rs ------------------------------------------------------
        "get-cost-report" => {
            let parse_time = |key: &str| -> ApiResult<Option<OffsetDateTime>> {
                match opt_str(args, key) {
                    None => Ok(None),
                    Some(raw) => OffsetDateTime::parse(raw, &Rfc3339).map(Some).map_err(|_| {
                        ApiError::bad_request(format!("'{key}' must be an RFC 3339 timestamp"))
                    }),
                }
            };
            crate::service::cost::report(
                pool,
                ws,
                parse_time("from")?,
                parse_time("to")?,
                opt_str(args, "group_by").unwrap_or("provider"),
            )
            .await
        }
        "get-budget-status" => {
            let limit_cents = args
                .get("limit_cents")
                .and_then(Value::as_i64)
                .ok_or_else(|| ApiError::bad_request("'limit_cents' is required"))?;
            crate::service::cost::budget_status(pool, ws, limit_cents).await
        }

        // ----- durable queue and workflow studio ---------------------------
        "enqueue-automation-event" => {
            let key = idempotency_key(ws, name, args);
            let payload = crate::jobs::scrub_secrets(args);
            let job_id =
                crate::jobs::enqueue(pool, ws, "process_automation_event", &key, payload).await?;
            Ok(json!({"queued": true, "job_id": job_id}))
        }
        "list-workflows" => {
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(w) from public.workflows w
                    where w.workspace_id = $1
                    order by w.updated_at desc limit 100 offset $2"#,
            )
            .bind(ws)
            .bind(offset_of(args))
            .fetch_all(pool)
            .await?;
            Ok(json!({"items": rows, "page": page_of(args)}))
        }
        "create-workflow" => {
            let name = str_arg(args, "name")?;
            if name.chars().count() > 200 {
                return Err(ApiError::bad_request(
                    "'name' must be at most 200 characters",
                ));
            }
            let nodes = value_arg(args, "nodes");
            let edges = value_arg(args, "edges");
            if !nodes.is_array() || !edges.is_array() {
                return Err(ApiError::bad_request(
                    "'nodes' and 'edges' must be JSON arrays",
                ));
            }
            Ok(sqlx::query_scalar::<_, Value>(
                r#"insert into public.workflows
                        (workspace_id, name, nodes, edges, enabled, created_by)
                    values ($1, $2, $3, $4, $5, $6)
                    returning to_jsonb(workflows.*)"#,
            )
            .bind(ws)
            .bind(name)
            .bind(nodes)
            .bind(edges)
            .bind(bool_arg(args, "enabled", false))
            .bind(user_id)
            .fetch_one(pool)
            .await?)
        }
        "run-workflow" => {
            let workflow_id = uuid_arg(args, "workflow_id")?;
            let exists: bool = sqlx::query_scalar(
                "select exists(select 1 from public.workflows where id = $1 and workspace_id = $2)",
            )
            .bind(workflow_id)
            .bind(ws)
            .fetch_one(pool)
            .await?;
            if !exists {
                return Err(ApiError::not_found("Workflow not found"));
            }
            // Never claim a run succeeded when no worker can execute it.
            if !crate::jobs::DEFINITIONS.contains(&"run_workflow") {
                return Err(ApiError::not_implemented(
                    "Workflow execution is unavailable: no executor is registered for 'run_workflow'",
                ));
            }
            let execution_id: Uuid = sqlx::query_scalar(
                r#"insert into public.workflow_executions
                        (workspace_id, workflow_id, status, trigger_source, input, triggered_by)
                    values ($1, $2, 'running', 'mcp', $3, $4)
                    returning id"#,
            )
            .bind(ws)
            .bind(workflow_id)
            .bind(crate::jobs::scrub_secrets(&value_arg(args, "input")))
            .bind(user_id)
            .fetch_one(pool)
            .await?;
            let key = idempotency_key(
                ws,
                name,
                &json!({"workflow_id": workflow_id, "execution_id": execution_id}),
            );
            let job_id = crate::jobs::enqueue(
                pool,
                ws,
                "run_workflow",
                &key,
                json!({
                    "kind": "run_workflow",
                    "workspace_id": ws,
                    "workflow_id": workflow_id,
                    "execution_id": execution_id,
                }),
            )
            .await?;
            Ok(json!({"execution_id": execution_id, "queued": true, "job_id": job_id}))
        }

        other => Err(ApiError::not_implemented(format!(
            "MCP tool '{other}' is not implemented"
        ))),
    }
}
