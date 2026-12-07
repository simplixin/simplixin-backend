//! Internal client for the extracted Knowledge/RAG service.
use crate::{
    error::{ApiError, ApiResult},
    service::rag_core::{AskRequest, PdfIngestRequest},
    state::AppState,
};
use serde_json::{Value, json};
use uuid::Uuid;

fn endpoint(state: &AppState, path: &str) -> String {
    format!(
        "{}{path}",
        state.config.rag_service_url.trim_end_matches('/')
    )
}

fn token(state: &AppState) -> ApiResult<String> {
    state
        .config
        .internal_service_token
        .clone()
        .ok_or_else(|| ApiError::unavailable("INTERNAL_SERVICE_TOKEN is not configured"))
}

async fn post(state: &AppState, path: &str, body: Value) -> ApiResult<Value> {
    let response = state
        .http
        .post(endpoint(state, path))
        .header("x-internal-token", token(state)?)
        .json(&body)
        .send()
        .await
        .map_err(|error| ApiError::unavailable(format!("RAG service unreachable: {error:?}")))?;
    let status = response.status();
    let raw = response.text().await.unwrap_or_default();
    let payload: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({"error": raw}));
    if status.is_success() {
        return Ok(payload);
    }
    let message = payload
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("RAG service request failed")
        .to_string();
    let code = payload
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("rag_service_error")
        .to_string();
    Err(ApiError::new(status, code, message))
}

pub async fn ingest(
    state: &AppState,
    user_id: Uuid,
    workspace_id: Uuid,
    payload: PdfIngestRequest,
) -> ApiResult<Value> {
    let body = serde_json::to_value(payload)
        .map_err(|error| ApiError::bad_request(format!("invalid ingest payload: {error}")))?;
    let mut envelope = body.as_object().cloned().unwrap_or_default();
    envelope.insert("user_id".into(), json!(user_id));
    envelope.insert("workspace_id".into(), json!(workspace_id));
    post(state, "/internal/knowledge/ingest", Value::Object(envelope)).await
}

pub async fn ask(
    state: &AppState,
    user_id: Uuid,
    workspace_id: Uuid,
    payload: AskRequest,
) -> ApiResult<Value> {
    let body = serde_json::to_value(payload)
        .map_err(|error| ApiError::bad_request(format!("invalid ask payload: {error}")))?;
    let mut envelope = body.as_object().cloned().unwrap_or_default();
    envelope.insert("user_id".into(), json!(user_id));
    envelope.insert("workspace_id".into(), json!(workspace_id));
    post(state, "/internal/knowledge/ask", Value::Object(envelope)).await
}
