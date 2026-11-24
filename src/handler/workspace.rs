//! Organization/workspace/membership and invitation endpoints.
use crate::{
    auth::AuthUser,
    email::{EmailMessage, templates::BareboneContext},
    error::{ApiError, ApiResult},
    service::tenancy,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct WorkspacePayload {
    pub name: String,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub timezone: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct InvitePayload {
    pub email: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub requires_approval: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct MemberPatch {
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub requires_approval: Option<bool>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct WorkspaceView {
    pub id: Uuid,
    pub organization_id: Uuid,
    pub name: String,
    pub slug: String,
    pub timezone: String,
    pub role: String,
}

fn workspaces_query(user_id: Uuid) -> &'static str {
    let _ = user_id;
    r#"select w.id, w.organization_id, w.name, w.slug, w.timezone, m.role
       from public.workspaces w join public.workspace_members m on m.workspace_id = w.id
       where m.user_id = $1 and m.status = 'active' order by w.created_at"#
}

pub async fn list(
    State(state): State<AppState>,
    user: AuthUser,
) -> ApiResult<Json<Vec<WorkspaceView>>> {
    let rows: Vec<WorkspaceView> = sqlx::query_as(workspaces_query(user.id))
        .bind(user.id)
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(rows))
}

pub async fn create(
    State(state): State<AppState>,
    user: AuthUser,
    Json(payload): Json<WorkspacePayload>,
) -> ApiResult<Json<WorkspaceView>> {
    let existing: i64 = sqlx::query_scalar(
        "select count(*) from public.workspace_members where user_id = $1 and status = 'active'",
    )
    .bind(user.id)
    .fetch_one(&state.pool)
    .await?;
    if existing > 0 {
        return Err(ApiError::conflict(
            "Each user has exactly one workspace; multiple brands are an agency feature",
        )
        .with_details(serde_json::json!({"code": "single_workspace_only"})));
    }
    if payload.name.trim().is_empty() || payload.name.len() > 120 {
        return Err(ApiError::validation("Invalid workspace name"));
    }
    let org_id: Uuid = sqlx::query_scalar(
        "select organization_id from public.workspace_members where user_id = $1 and status = 'active' order by created_at limit 1",
    )
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::bad_request("User has no organization"))?;
    let slug = payload
        .slug
        .unwrap_or_else(|| format!("workspace-{}", &Uuid::new_v4().to_string()[..8]));
    if !slug
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(ApiError::validation("Invalid workspace slug"));
    }
    let mut tx = tenancy::scoped_tx(&state.pool, user.id, None).await?;
    let id: Uuid = sqlx::query_scalar(
        r#"insert into public.workspaces (organization_id, name, slug, timezone)
           values ($1, $2, $3, $4) returning id"#,
    )
    .bind(org_id)
    .bind(payload.name.trim())
    .bind(slug)
    .bind(payload.timezone.unwrap_or_else(|| "UTC".to_string()))
    .fetch_one(&mut *tx)
    .await?;
    let view = WorkspaceView {
        id,
        organization_id: org_id,
        name: payload.name,
        slug: String::new(),
        timezone: "UTC".to_string(),
        role: "owner".to_string(),
    };
    tx.commit().await?;
    let final_view: WorkspaceView = sqlx::query_as(
        r#"select w.id, w.organization_id, w.name, w.slug, w.timezone, m.role
           from public.workspaces w join public.workspace_members m on m.workspace_id = w.id
           where w.id = $1 and m.user_id = $2"#,
    )
    .bind(id)
    .bind(user.id)
    .fetch_one(&state.pool)
    .await?;
    let _ = view;
    Ok(Json(final_view))
}

pub async fn get(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<WorkspaceView>> {
    let access = tenancy::assert_member(&state.pool, user.id, id).await?;
    Ok(Json(WorkspaceView {
        id: access.workspace_id,
        organization_id: access.organization_id,
        name: access.name,
        slug: String::new(),
        timezone: access.timezone,
        role: access.role,
    }))
}

pub async fn update(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Json(payload): Json<Value>,
) -> ApiResult<Json<Value>> {
    let access = tenancy::assert_member(&state.pool, user.id, id).await?;
    if !access.admin() {
        return Err(ApiError::forbidden("Workspace admin role required"));
    }
    let mut tx = tenancy::scoped_tx(&state.pool, user.id, Some(id)).await?;
    let row: Value = sqlx::query_scalar(
        r#"update public.workspaces
           set name = coalesce(($2->>'name'), name),
               timezone = coalesce(($2->>'timezone'), timezone),
               settings =Case when $2 ? 'settings' then $2->'settings' else settings end,
               updated_at = now()
           where id = $1 returning to_jsonb(workspaces)"#,
    )
    .bind(id)
    .bind(payload)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(row))
}

pub async fn delete(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<axum::http::StatusCode> {
    let access = tenancy::assert_member(&state.pool, user.id, id).await?;
    if access.role != "owner" {
        return Err(ApiError::forbidden("Workspace owner role required"));
    }
    let count: i64 = sqlx::query_scalar(
        "select count(*) from public.workspace_members where user_id = $1 and status = 'active'",
    )
    .bind(user.id)
    .fetch_one(&state.pool)
    .await?;
    if count <= 1 {
        return Err(ApiError::conflict("Cannot delete the last workspace"));
    }
    let mut tx = tenancy::scoped_tx(&state.pool, user.id, Some(id)).await?;
    sqlx::query("delete from public.workspaces where id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

pub async fn members(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<Value>>> {
    tenancy::assert_member(&state.pool, user.id, id).await?;
    let rows: Vec<Value> = sqlx::query_scalar(
        r#"select jsonb_build_object(
              'workspace_id', m.workspace_id, 'user_id', m.user_id, 'role', m.role,
              'status', m.status, 'requires_approval', m.requires_approval,
              'email', u.email, 'display_name', p.display_name)
           from public.workspace_members m
           join auth.users u on u.id = m.user_id
           left join public.profiles p on p.id = m.user_id
           where m.workspace_id = $1 order by m.created_at"#,
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows))
}

pub async fn invite(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Json(payload): Json<InvitePayload>,
) -> ApiResult<Json<Value>> {
    let access = tenancy::assert_member(&state.pool, user.id, id).await?;
    if !access.admin() {
        return Err(ApiError::forbidden("Workspace admin role required"));
    }
    let token =
        Uuid::new_v4().to_string().replace('-', "") + &Uuid::new_v4().to_string().replace('-', "");
    let hash = hex::encode(Sha256::digest(token.as_bytes()));
    let role = payload.role.unwrap_or_else(|| "member".to_string());
    if !matches!(role.as_str(), "owner" | "admin" | "member" | "restricted") {
        return Err(ApiError::validation("Invalid role"));
    }
    let row: Value = sqlx::query_scalar(
        r#"insert into public.invitations
              (organization_id, workspace_id, email, role, requires_approval, invited_by, token_hash, expires_at)
           values ($1, $2, $3, $4, $5, $6, $7, now() + interval '7 days')
           returning jsonb_build_object('id', id, 'email', email, 'role', role, 'expires_at', expires_at)"#,
    )
    .bind(access.organization_id)
    .bind(id)
    .bind(payload.email.to_lowercase())
    .bind(role)
    .bind(payload.requires_approval.unwrap_or(false))
    .bind(user.id)
    .bind(hash)
    .fetch_one(&state.pool)
    .await?;
    let invite_url = format!(
        "{}/invitations/{token}",
        state.config.app_base_url.trim_end_matches('/')
    );
    let subject = "You are invited to Simplixin";
    let name = payload.email.split('@').next().unwrap_or("there");
    let (html, text) = state.email.renderer().render(
        "invitation",
        &BareboneContext {
            subject,
            preview: subject,
            to: &payload.email,
            greeting: &format!("Hi {name},"),
            heading: "Join this workspace on Simplixin",
            message: "You have been invited to collaborate in a Simplixin workspace.",
            action_url: &invite_url,
            action_text: "Accept invitation",
            footer: "If you were not expecting this invitation, you can ignore this email.",
        },
    )?;
    state
        .email
        .send(EmailMessage {
            to: vec![payload.email],
            subject: subject.to_string(),
            html,
            text: Some(text),
            idempotency_key: Some(format!(
                "invite-{}",
                row.get("id").and_then(Value::as_str).unwrap_or_default()
            )),
            ..Default::default()
        })
        .await?;
    Ok(Json(row))
}

pub async fn cancel_invite(
    State(state): State<AppState>,
    user: AuthUser,
    Path((id, invite)): Path<(Uuid, Uuid)>,
) -> ApiResult<axum::http::StatusCode> {
    let access = tenancy::assert_member(&state.pool, user.id, id).await?;
    if !access.admin() {
        return Err(ApiError::forbidden("Workspace admin role required"));
    }
    let result = sqlx::query("delete from public.invitations where id = $1 and workspace_id = $2")
        .bind(invite)
        .bind(id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::not_found("Invitation not found"));
    }
    Ok(axum::http::StatusCode::NO_CONTENT)
}

pub async fn patch_member(
    State(state): State<AppState>,
    user: AuthUser,
    Path((id, member)): Path<(Uuid, Uuid)>,
    Json(payload): Json<MemberPatch>,
) -> ApiResult<Json<Value>> {
    let access = tenancy::assert_member(&state.pool, user.id, id).await?;
    if !access.admin() {
        return Err(ApiError::forbidden("Workspace admin role required"));
    }
    let row: Value = sqlx::query_scalar(
        r#"update public.workspace_members
           set role = coalesce($3, role),
               requires_approval = coalesce($4, requires_approval),
               updated_at = now()
           where workspace_id = $1 and user_id = $2
           returning jsonb_build_object('workspace_id', workspace_id, 'user_id', user_id, 'role', role)"#,
    )
    .bind(id)
    .bind(member)
    .bind(payload.role)
    .bind(payload.requires_approval)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("Member not found"))?;
    Ok(Json(row))
}

pub async fn remove_member(
    State(state): State<AppState>,
    user: AuthUser,
    Path((id, member)): Path<(Uuid, Uuid)>,
) -> ApiResult<axum::http::StatusCode> {
    let access = tenancy::assert_member(&state.pool, user.id, id).await?;
    if !access.admin() {
        return Err(ApiError::forbidden("Workspace admin role required"));
    }
    let mut tx = tenancy::scoped_tx(&state.pool, user.id, Some(id)).await?;
    sqlx::query("delete from public.workspace_members where workspace_id = $1 and user_id = $2")
        .bind(id)
        .bind(member)
        .execute(&mut *tx)
        .await?;
    sqlx::query("update private.refresh_sessions set revoked_at = now() where user_id = $1")
        .bind(member)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

pub async fn invitation_preview(
    State(state): State<AppState>,
    Path(token): Path<String>,
) -> ApiResult<Json<Value>> {
    let hash = hex::encode(Sha256::digest(token.as_bytes()));
    let row: Value = sqlx::query_scalar(
        r#"select jsonb_build_object('id', id, 'email', email, 'role', role,
              'organization_id', organization_id, 'workspace_id', workspace_id)
           from public.invitations
           where token_hash = $1 and accepted_at is null and declined_at is null and expires_at > now()"#,
    )
    .bind(hash)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("Invitation not found or expired"))?;
    Ok(Json(row))
}

pub async fn invitation_accept(
    State(state): State<AppState>,
    user: AuthUser,
    Path(token): Path<String>,
) -> ApiResult<Json<Value>> {
    let existing: i64 = sqlx::query_scalar(
        "select count(*) from public.workspace_members where user_id = $1 and status = 'active'",
    )
    .bind(user.id)
    .fetch_one(&state.pool)
    .await?;
    if existing > 0 {
        return Err(ApiError::conflict(
            "Each user has exactly one workspace; decline the current membership first",
        ));
    }
    let hash = hex::encode(Sha256::digest(token.as_bytes()));
    let invite: (Uuid, Option<Uuid>, Uuid, String, bool) = sqlx::query_as(
        r#"update public.invitations set accepted_at = now()
           where token_hash = $1 and accepted_at is null and declined_at is null and expires_at > now()
           returning organization_id, workspace_id, id, role, requires_approval"#,
    )
    .bind(hash)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("Invitation not found or expired"))?;
    sqlx::query(
        r#"insert into public.organization_members (organization_id, user_id, role, status, joined_at)
           values ($1, $2, 'member', 'active', now())
           on conflict (organization_id, user_id) do nothing"#,
    )
    .bind(invite.0)
    .bind(user.id)
    .execute(&state.pool)
    .await?;
    if let Some(workspace_id) = invite.1 {
        sqlx::query(
            r#"insert into public.workspace_members (workspace_id, user_id, role, requires_approval, status, joined_at)
               values ($1, $2, $3, $4, 'active', now())
               on conflict (workspace_id, user_id) do update set status = 'active', role = excluded.role"#,
        )
        .bind(workspace_id)
        .bind(user.id)
        .bind(invite.3)
        .bind(invite.4)
        .execute(&state.pool)
        .await?;
    }
    Ok(Json(
        serde_json::json!({"accepted": true, "invitation_id": invite.2}),
    ))
}

pub async fn invitation_decline(
    State(state): State<AppState>,
    Path(token): Path<String>,
) -> ApiResult<Json<Value>> {
    let hash = hex::encode(Sha256::digest(token.as_bytes()));
    let result = sqlx::query(
        "update public.invitations set declined_at = now() where token_hash = $1 and accepted_at is null",
    )
    .bind(hash)
    .execute(&state.pool)
    .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::not_found("Invitation not found"));
    }
    Ok(Json(serde_json::json!({"declined": true})))
}

pub async fn subscription(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    // Verify the caller is a member of an organization before exposing billing.
    let member: bool = sqlx::query_scalar(
        "select exists(select 1 from public.organization_members where organization_id = $1 and user_id = $2 and status = 'active')",
    )
    .bind(id)
    .bind(user.id)
    .fetch_one(&state.pool)
    .await?;
    if !member {
        return Err(ApiError::not_found("Organization not found"));
    }
    let row: Value = sqlx::query_scalar(
        r#"select coalesce((select to_jsonb(s) from public.subscriptions s
              where s.organization_id = $1 order by s.created_at desc limit 1), 'null'::jsonb)"#,
    )
    .bind(id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(row))
}
