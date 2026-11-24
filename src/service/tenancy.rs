//! Server-side workspace resolution. Client-supplied workspace ids are only
//! ever used to *select* among memberships, never as proof of membership.
use crate::error::{ApiError, ApiResult};
use serde::Serialize;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct WorkspaceAccess {
    pub workspace_id: Uuid,
    pub organization_id: Uuid,
    pub name: String,
    pub timezone: String,
    pub role: String,
}

impl WorkspaceAccess {
    pub fn admin(&self) -> bool {
        matches!(self.role.as_str(), "owner" | "admin")
    }
}

pub async fn assert_member(
    pool: &PgPool,
    user_id: Uuid,
    workspace_id: Uuid,
) -> ApiResult<WorkspaceAccess> {
    let access = sqlx::query_as::<_, WorkspaceAccess>(
        r#"
        select w.id as workspace_id, w.organization_id, w.name, w.timezone, m.role
        from public.workspaces w
        join public.workspace_members m on m.workspace_id = w.id
        where w.id = $1 and m.user_id = $2 and m.status = 'active'
        "#,
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| ApiError::not_found("Workspace not found"))?;
    Ok(access)
}

pub async fn resolve(
    pool: &PgPool,
    user_id: Uuid,
    requested: Option<Uuid>,
) -> ApiResult<WorkspaceAccess> {
    let workspace_id = match requested {
        Some(id) => id,
        None => sqlx::query_scalar::<_, Uuid>(
            "select workspace_id from public.workspace_members
             where user_id = $1 and status = 'active' order by created_at limit 1",
        )
        .bind(user_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| ApiError::not_found("No active workspace"))?,
    };
    assert_member(pool, user_id, workspace_id).await
}

/// Begin a transaction with RLS session variables set for this user/workspace.
pub async fn scoped_tx<'a>(
    pool: &'a PgPool,
    user_id: Uuid,
    workspace_id: Option<Uuid>,
) -> ApiResult<Transaction<'a, Postgres>> {
    let mut tx = pool.begin().await?;
    sqlx::query("select set_config('app.user_id', $1, true)")
        .bind(user_id.to_string())
        .execute(&mut *tx)
        .await?;
    sqlx::query("select set_config('app.workspace_id', $1, true)")
        .bind(workspace_id.map(|id| id.to_string()).unwrap_or_default())
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}
