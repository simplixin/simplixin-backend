//! R2 media endpoints. Postgres stores metadata only; the browser uploads
//! directly to R2 using presigned URLs.
use crate::{
    auth::AuthUser,
    error::{ApiError, ApiResult},
    service::tenancy,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct PresignPayload {
    pub action: String,
    pub object_key: String,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub upload_id: Option<String>,
    #[serde(default)]
    pub part_number: Option<i32>,
    #[serde(default)]
    pub expires_in_seconds: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct MultipartPayload {
    pub action: String,
    pub object_key: String,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub upload_id: Option<String>,
    #[serde(default)]
    pub parts: Vec<(i32, String)>,
}

#[derive(Debug, Deserialize)]
pub struct ImportPayload {
    pub url: String,
    #[serde(default)]
    pub object_key: Option<String>,
}

pub async fn presign(
    State(state): State<AppState>,
    user: AuthUser,
    Json(payload): Json<PresignPayload>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let key = state
        .storage
        .workspace_object_key(workspace.workspace_id, &payload.object_key)?;
    let result = match payload.action.as_str() {
        "upload" => serde_json::to_value(
            state
                .storage
                .presign_upload(
                    &key,
                    payload.content_type.as_deref(),
                    payload.expires_in_seconds,
                )
                .await?,
        )
        .unwrap_or_default(),
        "download" => serde_json::to_value(
            state
                .storage
                .presign_download(&key, payload.expires_in_seconds)
                .await?,
        )
        .unwrap_or_default(),
        "part" => {
            state
                .storage
                .presign_part(
                    &key,
                    payload
                        .upload_id
                        .as_deref()
                        .ok_or_else(|| ApiError::bad_request("upload_id is required"))?,
                    payload
                        .part_number
                        .ok_or_else(|| ApiError::bad_request("part_number is required"))?,
                    payload.expires_in_seconds,
                )
                .await?
        }
        other => {
            return Err(ApiError::bad_request(format!(
                "Unknown presign action: {other}"
            )));
        }
    };
    Ok(Json(result))
}

pub async fn multipart(
    State(state): State<AppState>,
    user: AuthUser,
    Json(payload): Json<MultipartPayload>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let key = state
        .storage
        .workspace_object_key(workspace.workspace_id, &payload.object_key)?;
    let result = match payload.action.as_str() {
        "start" => {
            state
                .storage
                .start_multipart(&key, payload.content_type.as_deref())
                .await?
        }
        "complete" => {
            state
                .storage
                .complete_multipart(
                    &key,
                    payload
                        .upload_id
                        .as_deref()
                        .ok_or_else(|| ApiError::bad_request("upload_id is required"))?,
                    payload.parts,
                )
                .await?;
            json!({"completed": true})
        }
        "abort" => {
            state
                .storage
                .abort_multipart(
                    &key,
                    payload
                        .upload_id
                        .as_deref()
                        .ok_or_else(|| ApiError::bad_request("upload_id is required"))?,
                )
                .await?;
            json!({"aborted": true})
        }
        other => {
            return Err(ApiError::bad_request(format!(
                "Unknown multipart action: {other}"
            )));
        }
    };
    Ok(Json(result))
}

pub async fn download_url(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let key: String = sqlx::query_scalar(
        "select object_key from public.media_assets where id = $1 and workspace_id = $2",
    )
    .bind(id)
    .bind(workspace.workspace_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("Media asset not found"))?;
    Ok(Json(
        serde_json::to_value(state.storage.presign_download(&key, None).await?).unwrap_or_default(),
    ))
}

pub async fn delete_asset(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<axum::http::StatusCode> {
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let key: String = sqlx::query_scalar(
        "select object_key from public.media_assets where id = $1 and workspace_id = $2",
    )
    .bind(id)
    .bind(workspace.workspace_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("Media asset not found"))?;
    state.storage.delete_object(&key).await?;
    sqlx::query("delete from public.media_assets where id = $1 and workspace_id = $2")
        .bind(id)
        .bind(workspace.workspace_id)
        .execute(&state.pool)
        .await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

/// SSRF guard: HTTPS only, no credentials, no loopback/private/link-local hosts.
fn assert_safe_import_url(raw: &str) -> ApiResult<url::Url> {
    let url = url::Url::parse(raw).map_err(|_| ApiError::bad_request("Invalid import URL"))?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err(ApiError::bad_request(
            "Only HTTPS URLs without credentials are allowed",
        ));
    }
    let blocked = |host: &str| -> bool {
        use std::net::IpAddr;
        if host == "localhost" || host.ends_with(".localhost") {
            return true;
        }
        match host.parse::<IpAddr>() {
            Ok(IpAddr::V4(ip)) => {
                ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified()
            }
            Ok(IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unspecified(),
            Err(_) => false,
        }
    };
    match url.host_str() {
        Some(host) if blocked(host) => Err(ApiError::bad_request(
            "Private network URLs are not allowed",
        )),
        Some(_) => Ok(url),
        None => Err(ApiError::bad_request("Invalid import URL")),
    }
}

pub async fn import_media(
    State(state): State<AppState>,
    user: AuthUser,
    Json(payload): Json<ImportPayload>,
) -> ApiResult<Json<Value>> {
    let url = assert_safe_import_url(&payload.url)?;
    let workspace = tenancy::resolve(&state.pool, user.id, user.workspace_id).await?;
    let mut tx = tenancy::scoped_tx(&state.pool, user.id, Some(workspace.workspace_id)).await?;
    let job_id: Uuid = sqlx::query_scalar(
        r#"insert into public.job_runs
              (workspace_id, definition_name, idempotency_key, payload, run_after)
           values ($1, 'sync_provider_status', $2, $3, now())
           on conflict (idempotency_key) do update set id = job_runs.id
           returning id"#,
    )
    .bind(workspace.workspace_id)
    .bind(format!(
        "media-import:{}:{}",
        workspace.workspace_id,
        uuid::Uuid::new_v4()
    ))
    .bind(json!({"kind": "import_media", "url": url.as_str(), "object_key": payload.object_key}))
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(
        json!({"queued": true, "job_id": job_id, "status": "queued"}),
    ))
}
