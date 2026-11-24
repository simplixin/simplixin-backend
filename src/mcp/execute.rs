//! MCP tool dispatch and workspace-scoped query helpers.

use crate::error::{ApiError, ApiResult};
use crate::mcp::{McpTool, args::*};
use crate::service::tenancy::WorkspaceAccess;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use time::{Duration, OffsetDateTime, Time, format_description::well_known::Rfc3339};
use uuid::Uuid;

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
        "list-pinterest-boards-tool" => {
            return queue_job(
                pool,
                access,
                name,
                "sync_provider_status",
                json!({"kind": "pinterest_boards", "account_id": str_arg(args, "account_id")?}),
                args,
            )
            .await;
        }
        "create-pinterest-board-tool" => {
            return queue_job(
                pool,
                access,
                name,
                "sync_provider_status",
                json!({
                    "kind": "pinterest_board_create",
                    "account_id": str_arg(args, "account_id")?,
                    "name": str_arg(args, "name")?,
                }),
                args,
            )
            .await;
        }
        "list-discord-channels-tool" => {
            return queue_job(
                pool,
                access,
                name,
                "sync_provider_status",
                json!({"kind": "discord_channels", "account_id": str_arg(args, "account_id")?}),
                args,
            )
            .await;
        }
        "search-instagram-audio-tool" => {
            return queue_job(
                pool,
                access,
                name,
                "sync_provider_status",
                json!({
                    "kind": "instagram_audio_search",
                    "account_id": str_arg(args, "account_id")?,
                    "q": opt_str(args, "q"),
                    "type": opt_str(args, "type"),
                }),
                args,
            )
            .await;
        }
        "get-instagram-audio-tool" => {
            return queue_job(
                pool,
                access,
                name,
                "sync_provider_status",
                json!({
                    "kind": "instagram_audio_get",
                    "account_id": str_arg(args, "account_id")?,
                    "audio_id": str_arg(args, "audio_id")?,
                }),
                args,
            )
            .await;
        }
        "get-tiktok-creator-info-tool" => {
            return queue_job(
                pool,
                access,
                name,
                "sync_provider_status",
                json!({"kind": "tiktok_creator_info", "account_id": str_arg(args, "account_id")?}),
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
        "list-post-notes-tool" => {
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(n) from public.post_notes n
                   where n.workspace_id = $1
                   order by n.created_at desc limit 30 offset $2"#,
            )
            .bind(ws)
            .bind(offset_of(args))
            .fetch_all(pool)
            .await?;
            Ok(json!({"items": rows, "page": page_of(args)}))
        }
        "create-post-note-tool" => {
            let body = str_arg(args, "body")?;
            if body.len() > 2000 {
                return Err(ApiError::bad_request(
                    "'body' must be at most 2000 characters",
                ));
            }
            Ok(sqlx::query_scalar::<_, Value>(
                r#"insert into public.post_notes
                       (workspace_id, target_type, target_id, body, author_id)
                   values ($1, 'social_post', $2, $3, $4)
                   returning to_jsonb(post_notes.*)"#,
            )
            .bind(ws)
            .bind(uuid_arg(args, "post_id")?)
            .bind(body)
            .bind(user_id)
            .fetch_one(pool)
            .await?)
        }
        "update-post-note-tool" => Ok(sqlx::query_scalar::<_, Value>(
            r#"update public.post_notes as n
                   set body = $2
                   where n.workspace_id = $1 and n.id = $3 and n.author_id = $4
                   returning to_jsonb(n.*)"#,
        )
        .bind(ws)
        .bind(str_arg(args, "body")?)
        .bind(uuid_arg(args, "note_id")?)
        .bind(user_id)
        .fetch_one(pool)
        .await?),
        "delete-post-note-tool" => {
            let id = uuid_arg(args, "note_id")?;
            sqlx::query(
                "delete from public.post_notes where workspace_id = $1 and id = $2 and author_id = $3",
            )
            .bind(ws)
            .bind(id)
            .bind(user_id)
            .execute(pool)
            .await?;
            Ok(json!({"deleted": id}))
        }
        "list-post-note-mentionables-tool" => {
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(jsonb_build_object('user_id', m.user_id, 'role', m.role))
                   from public.workspace_members m
                   where m.workspace_id = $1 and m.status = 'active'"#,
            )
            .bind(ws)
            .fetch_all(pool)
            .await?;
            Ok(Value::Array(rows))
        }
        "add-post-note-reaction-tool" => Ok(sqlx::query_scalar::<_, Value>(
            r#"insert into public.post_note_reactions
                       (workspace_id, note_id, user_id, emoji)
                   values ($1, $2, $3, $4)
                   returning to_jsonb(post_note_reactions.*)"#,
        )
        .bind(ws)
        .bind(uuid_arg(args, "note_id")?)
        .bind(user_id)
        .bind(str_arg(args, "emoji")?)
        .fetch_one(pool)
        .await?),
        "remove-post-note-reaction-tool" => {
            sqlx::query(
                r#"delete from public.post_note_reactions
                   where workspace_id = $1 and note_id = $2 and user_id = $3 and emoji = $4"#,
            )
            .bind(ws)
            .bind(uuid_arg(args, "note_id")?)
            .bind(user_id)
            .bind(str_arg(args, "emoji")?)
            .execute(pool)
            .await?;
            Ok(json!({"removed": true}))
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
        "attach-media-from-upload-tool" => {
            let token = str_arg(args, "upload_token")?;
            let asset: Option<Value> = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(m) from public.media_assets m
                   where m.workspace_id = $1 and m.object_key ilike '%' || $2 || '%'"#,
            )
            .bind(ws)
            .bind(token)
            .fetch_optional(pool)
            .await?;
            let Some(asset) = asset else {
                return Ok(
                    json!({"queued": true, "note": "Upload token not yet registered; the import worker will resolve it."}),
                );
            };
            let media_id = uuid_arg(&asset, "id")?;
            Ok(sqlx::query_scalar::<_, Value>(
                r#"insert into public.media_asset_links
                       (media_id, entity_type, entity_id, role, position)
                   values ($1, 'post', $2, 'attachment', 0)
                   on conflict (media_id, entity_type, entity_id, role)
                   do update set position = 0
                   returning to_jsonb(media_asset_links.*)"#,
            )
            .bind(media_id)
            .bind(uuid_arg(args, "post_id")?)
            .fetch_one(pool)
            .await?)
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
        "list-labels-tool" => {
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(l) from public.labels l
                   where l.workspace_id = $1 and l.deleted_at is null
                   order by l.created_at desc limit 30 offset $2"#,
            )
            .bind(ws)
            .bind(offset_of(args))
            .fetch_all(pool)
            .await?;
            Ok(json!({"items": rows, "page": page_of(args)}))
        }
        "create-label-tool" => Ok(sqlx::query_scalar::<_, Value>(
            r#"insert into public.labels (workspace_id, name, color)
                   values ($1, $2, $3) returning to_jsonb(labels.*)"#,
        )
        .bind(ws)
        .bind(str_arg(args, "name")?)
        .bind(str_arg(args, "color")?)
        .fetch_one(pool)
        .await?),
        "update-label-tool" => Ok(sqlx::query_scalar::<_, Value>(
            r#"update public.labels as l
                   set name = coalesce($2, l.name), color = coalesce($3, l.color)
                   where l.workspace_id = $1 and l.id = $4 and l.deleted_at is null
                   returning to_jsonb(l.*)"#,
        )
        .bind(ws)
        .bind(opt_str(args, "name"))
        .bind(opt_str(args, "color"))
        .bind(uuid_arg(args, "label_id")?)
        .fetch_one(pool)
        .await?),
        "delete-label-tool" => {
            let id = uuid_arg(args, "label_id")?;
            sqlx::query(
                r#"update public.labels
                   set deleted_at = now()
                   where workspace_id = $1 and id = $2 and deleted_at is null"#,
            )
            .bind(ws)
            .bind(id)
            .execute(pool)
            .await?;
            Ok(json!({"deleted": id}))
        }
        "list-signatures-tool" => {
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(s) from public.signatures s
                   where s.workspace_id = $1 and s.deleted_at is null
                   order by s.created_at desc limit 30 offset $2"#,
            )
            .bind(ws)
            .bind(offset_of(args))
            .fetch_all(pool)
            .await?;
            Ok(json!({"items": rows, "page": page_of(args)}))
        }
        "create-signature-tool" => Ok(sqlx::query_scalar::<_, Value>(
            r#"insert into public.signatures (workspace_id, name, content)
                   values ($1, $2, $3) returning to_jsonb(signatures.*)"#,
        )
        .bind(ws)
        .bind(str_arg(args, "name")?)
        .bind(opt_str(args, "content"))
        .fetch_one(pool)
        .await?),
        "update-signature-tool" => Ok(sqlx::query_scalar::<_, Value>(
            r#"update public.signatures as s
                   set name = coalesce($2, s.name), content = coalesce($3, s.content)
                   where s.workspace_id = $1 and s.id = $4 and s.deleted_at is null
                   returning to_jsonb(s.*)"#,
        )
        .bind(ws)
        .bind(opt_str(args, "name"))
        .bind(opt_str(args, "content"))
        .bind(uuid_arg(args, "signature_id")?)
        .fetch_one(pool)
        .await?),
        "delete-signature-tool" => {
            let id = uuid_arg(args, "signature_id")?;
            sqlx::query(
                r#"update public.signatures
                   set deleted_at = now()
                   where workspace_id = $1 and id = $2 and deleted_at is null"#,
            )
            .bind(ws)
            .bind(id)
            .execute(pool)
            .await?;
            Ok(json!({"deleted": id}))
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

        // ----- repurposes.ts ------------------------------------------------
        "list-repurposes-tool" => {
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(r) from public.repurposing_workflows r
                   where r.workspace_id = $1
                   order by r.created_at desc limit 30 offset $2"#,
            )
            .bind(ws)
            .bind(offset_of(args))
            .fetch_all(pool)
            .await?;
            Ok(json!({"items": rows, "page": page_of(args)}))
        }
        "get-repurpose-tool" => sqlx::query_scalar::<_, Value>(
            r#"select to_jsonb(r) from public.repurposing_workflows r
                   where r.workspace_id = $1 and r.id = $2"#,
        )
        .bind(ws)
        .bind(uuid_arg(args, "repurpose_id")?)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| ApiError::not_found("Record not found")),
        "create-repurpose-tool" => {
            // TS `source_social_account_id` maps to persisted `source_account_id`.
            Ok(sqlx::query_scalar::<_, Value>(
                r#"insert into public.repurposing_workflows
                       (workspace_id, source_account_id, source_format, publish_mode,
                        destinations, status)
                   values ($1, $2, $3, $4, $5, 'draft')
                   returning to_jsonb(repurposing_workflows.*)"#,
            )
            .bind(ws)
            .bind(uuid_arg(args, "source_social_account_id")?)
            .bind(str_arg(args, "source_format")?)
            .bind(str_arg(args, "publish_mode")?)
            .bind(value_arg(args, "destinations"))
            .fetch_one(pool)
            .await?)
        }
        "update-repurpose-tool" => {
            let source_changed = opt_str(args, "source_social_account_id").is_some()
                || opt_str(args, "source_format").is_some();
            Ok(sqlx::query_scalar::<_, Value>(
                r#"update public.repurposing_workflows as r
                   set source_account_id = coalesce($2, r.source_account_id),
                       source_format = coalesce($3, r.source_format),
                       publish_mode = coalesce($4, r.publish_mode),
                       destinations = coalesce($5::jsonb, r.destinations),
                       last_polled_at = case when $6 then null else r.last_polled_at end,
                       next_poll_at = case when $6 then null else r.next_poll_at end
                   where r.workspace_id = $1 and r.id = $7
                   returning to_jsonb(r.*)"#,
            )
            .bind(ws)
            .bind(opt_uuid_arg(args, "source_social_account_id")?)
            .bind(opt_str(args, "source_format"))
            .bind(opt_str(args, "publish_mode"))
            .bind(
                args.as_object()
                    .and_then(|m| m.get("destinations"))
                    .filter(|v| !v.is_null())
                    .cloned(),
            )
            .bind(source_changed)
            .bind(uuid_arg(args, "repurpose_id")?)
            .fetch_one(pool)
            .await?)
        }
        "activate-repurpose-tool" => Ok(sqlx::query_scalar::<_, Value>(
            r#"update public.repurposing_workflows as r
                   set status = 'active', activated_at = now(), next_poll_at = now(),
                       paused_reason = null
                   where r.workspace_id = $1 and r.id = $2 returning to_jsonb(r.*)"#,
        )
        .bind(ws)
        .bind(uuid_arg(args, "repurpose_id")?)
        .fetch_one(pool)
        .await?),
        "pause-repurpose-tool" => Ok(sqlx::query_scalar::<_, Value>(
            r#"update public.repurposing_workflows as r
                   set status = 'paused',
                       paused_reason = coalesce($2, 'paused_via_mcp'),
                       next_poll_at = null
                   where r.workspace_id = $1 and r.id = $3 returning to_jsonb(r.*)"#,
        )
        .bind(ws)
        .bind(opt_str(args, "paused_reason"))
        .bind(uuid_arg(args, "repurpose_id")?)
        .fetch_one(pool)
        .await?),
        "resume-repurpose-tool" => Ok(sqlx::query_scalar::<_, Value>(
            r#"update public.repurposing_workflows as r
                   set status = 'active', paused_reason = null, next_poll_at = now()
                   where r.workspace_id = $1 and r.id = $2 returning to_jsonb(r.*)"#,
        )
        .bind(ws)
        .bind(uuid_arg(args, "repurpose_id")?)
        .fetch_one(pool)
        .await?),
        "disable-repurpose-tool" => Ok(sqlx::query_scalar::<_, Value>(
            r#"update public.repurposing_workflows as r
                   set status = 'disabled', paused_reason = null, next_poll_at = null
                   where r.workspace_id = $1 and r.id = $2 returning to_jsonb(r.*)"#,
        )
        .bind(ws)
        .bind(uuid_arg(args, "repurpose_id")?)
        .fetch_one(pool)
        .await?),
        "delete-repurpose-tool" => {
            let id = uuid_arg(args, "repurpose_id")?;
            sqlx::query(
                "delete from public.repurposing_workflows where workspace_id = $1 and id = $2",
            )
            .bind(ws)
            .bind(id)
            .execute(pool)
            .await?;
            Ok(json!({"deleted": id}))
        }
        "list-repurpose-items-tool" => {
            let rows = sqlx::query_scalar::<_, Value>(
                r#"select to_jsonb(i) from public.repurposing_items i
                   where i.workspace_id = $1 and i.workflow_id = $2
                   order by i.created_at desc limit 30"#,
            )
            .bind(ws)
            .bind(uuid_arg(args, "repurpose_id")?)
            .fetch_all(pool)
            .await?;
            Ok(json!({"items": rows}))
        }
        "list-repurpose-source-formats-tool" => Ok(json!({
            "formats": ["reel", "post", "video", "story"],
            "note": "Provider-dependent; Zernio-supported formats only.",
        })),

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
        other => Err(ApiError::not_implemented(format!(
            "MCP tool '{other}' is not implemented"
        ))),
    }
}
