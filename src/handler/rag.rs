//! Thin API-side proxy for the extracted Knowledge/RAG service.

use crate::{
    auth::AuthUser,
    error::ApiResult,
    service::{entitlement, rag_client, tenancy},
    state::AppState,
};
use axum::{Json, Router, extract::State, http::HeaderMap, routing::post};
use serde_json::Value;

pub use crate::service::rag_core::{AskRequest, PdfIngestRequest};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/knowledge/pdf", post(pdf_ingest))
        .route("/v1/knowledge/ask", post(ask))
}

fn requested_workspace(user: &AuthUser, headers: &HeaderMap) -> Option<uuid::Uuid> {
    headers
        .get("x-simplixin-workspace")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<uuid::Uuid>().ok())
        .or(user.workspace_id)
}

pub async fn pdf_ingest(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Json(payload): Json<PdfIngestRequest>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, requested_workspace(&user, &headers))
        .await?
        .workspace_id;
    entitlement::require(&state.pool, user.id, workspace, "ai_assistant").await?;
    Ok(Json(
        rag_client::ingest(&state, user.id, workspace, payload).await?,
    ))
}

pub async fn ask(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Json(payload): Json<AskRequest>,
) -> ApiResult<Json<Value>> {
    let workspace = tenancy::resolve(&state.pool, user.id, requested_workspace(&user, &headers))
        .await?
        .workspace_id;
    entitlement::require(&state.pool, user.id, workspace, "ai_assistant").await?;
    Ok(Json(
        rag_client::ask(&state, user.id, workspace, payload).await?,
    ))
}
