//! Page-data envelope matching the frontend's `usePageResource` contract.
use crate::{
    auth::AuthUser,
    error::{ApiError, ApiResult},
    service::tenancy,
    state::AppState,
};
use axum::{
    Json,
    extract::{Query, State},
};
use serde_json::{Value, json};
use std::collections::HashMap;

fn table_for_path(path: &str) -> Option<&'static str> {
    let has = |needle: &str| path.contains(needle);
    if has("/labels") {
        Some("labels")
    } else if has("/signatures") {
        Some("signatures")
    } else if has("/webhooks") {
        Some("webhooks")
    } else if has("/channels") {
        Some("social_accounts")
    } else if has("/ideas") {
        Some("content_ideas")
    } else if has("/feeds") {
        Some("rss_feeds")
    } else if has("/templates") {
        Some("content_templates")
    } else if has("/posts") {
        Some("social_posts")
    } else if has("/repurposes") {
        Some("repurposing_workflows")
    } else if has("/profile") || has("/preferences") {
        Some("profiles")
    } else if has("/members") {
        Some("workspace_members")
    } else if has("/workspaces") {
        Some("workspaces")
    } else if has("/media") {
        Some("media_assets")
    } else {
        None
    }
}

pub async fn page(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let path = query
        .get("path")
        .cloned()
        .ok_or_else(|| ApiError::bad_request("path is required"))?;
    let table = table_for_path(&path);
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id)
        .await
        .ok();
    let mut items: Vec<Value> = Vec::new();
    if let (Some(table), Some(access)) = (table, &workspace) {
        items = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "select to_jsonb(t.*) from public.{table} t where t.workspace_id = $1 order by t.created_at desc limit 100"
        )))
        .bind(access.workspace_id)
        .fetch_all(&state.pool)
        .await?;
    }
    let props = json!({
        "hasData": !items.is_empty(),
        "items": items,
        "workspaceId": workspace.as_ref().map(|w| w.workspace_id),
        "displayTimezone": workspace.as_ref().map(|w| w.timezone.clone()).unwrap_or_else(|| "UTC".to_string()),
        "filters": {"labels": [], "untagged": false, "channels": []},
    });
    Ok(Json(json!({
        "props": props,
        "component": "supabase",
        "url": path,
        "version": null,
    })))
}
