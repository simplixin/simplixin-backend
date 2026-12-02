//! PDF ingestion and grounded question answering over workspace knowledge.
//!
//! Every query is constrained by a workspace id derived from authenticated
//! membership. Binary PDF data lives in R2; Postgres stores only metadata,
//! extracted text, chunks and embedding-job bookkeeping.

use crate::{
    auth::AuthUser,
    error::{ApiError, ApiResult},
    service::{entitlement, idempotency, tenancy},
    state::AppState,
};
use axum::{Json, Router, extract::State, http::HeaderMap, routing::post};
use base64::Engine;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Digest;
use uuid::Uuid;

const WORKSPACE_HEADER: &str = "x-simplixin-workspace";
const MAX_CHARS_PER_CHUNK: usize = 1_800;
const CHUNK_OVERLAP: usize = 200;
const MAX_PDF_BYTES: usize = 25 * 1024 * 1024;
const MAX_TITLE_CHARS: usize = 300;
const MAX_SOURCE_REF_CHARS: usize = 512;
const MAX_QUESTION_CHARS: usize = 4_000;
const SNIPPET_CHARS: usize = 400;

/// Routes are registered at the API root; the parent router merges
/// `rag::routes()` alongside the other `/v1` handlers.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/knowledge/pdf", post(pdf_ingest))
        .route("/v1/knowledge/ask", post(ask))
}

#[derive(Debug, Deserialize)]
pub struct PdfIngestRequest {
    pub source_name: String,
    #[serde(default)]
    pub object_key: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub content_base64: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AskRequest {
    pub question: String,
    #[serde(default)]
    pub source_types: Option<Vec<String>>,
    #[serde(default)]
    pub limit: Option<usize>,
}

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

/// Force an object key into this workspace's R2 prefix. A caller may echo the
/// fully-qualified key returned by presign; accept it only when it already
/// carries this workspace's prefix so cross-tenant keys are never read.
fn scoped_object_key(state: &AppState, workspace_id: Uuid, raw: &str) -> ApiResult<String> {
    let prefix = format!("workspaces/{workspace_id}/");
    let relative = raw.strip_prefix(prefix.as_str()).unwrap_or(raw);
    state.storage.workspace_object_key(workspace_id, relative)
}

async fn read_pdf_bytes(
    state: &AppState,
    payload: &PdfIngestRequest,
    workspace_id: Uuid,
) -> ApiResult<Vec<u8>> {
    if let Some(encoded) = payload.content_base64.as_deref() {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|err| ApiError::validation(format!("Invalid content_base64: {err}")))?;
        if bytes.is_empty() || bytes.len() > MAX_PDF_BYTES {
            return Err(ApiError::validation("PDF content is empty or too large"));
        }
        return Ok(bytes);
    }

    let raw_key = payload
        .object_key
        .as_deref()
        .ok_or_else(|| ApiError::validation("Provide content_base64 or object_key"))?;
    let key = scoped_object_key(state, workspace_id, raw_key)?;
    let presigned = state.storage.presign_download(&key, None).await?;
    let response = state.http.get(presigned.url).send().await.map_err(|err| {
        tracing::error!(error = %err, "PDF download from storage failed");
        ApiError::unavailable("Failed to download PDF from storage")
    })?;
    if !response.status().is_success() {
        return Err(ApiError::not_found("PDF object not found in storage"));
    }
    let bytes = response.bytes().await.map_err(|err| {
        tracing::error!(error = %err, "failed to read PDF object body");
        ApiError::unavailable("Failed to read PDF from storage")
    })?;
    if bytes.is_empty() || bytes.len() > MAX_PDF_BYTES {
        return Err(ApiError::validation("PDF content is empty or too large"));
    }
    Ok(bytes.to_vec())
}

/// Ingest an already-uploaded R2 PDF (or a base64 PDF), extract its real text,
/// persist source/document/chunk rows, and queue the embedding job. No text or
/// chunks are invented: a PDF with no extractable text is rejected.
pub async fn pdf_ingest(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Json(payload): Json<PdfIngestRequest>,
) -> ApiResult<Json<Value>> {
    let workspace_id = workspace_for(&state, &headers, &user).await?;
    let title: String = payload
        .source_name
        .trim()
        .chars()
        .take(MAX_TITLE_CHARS)
        .collect();
    if title.is_empty() {
        return Err(ApiError::validation("source_name is required"));
    }
    let source_ref: Option<String> = payload
        .object_key
        .as_deref()
        .map(|key| key.chars().take(MAX_SOURCE_REF_CHARS).collect());

    let bytes = read_pdf_bytes(&state, &payload, workspace_id).await?;
    let text = crate::ai::rag::extract_pdf_text(&bytes)?;
    let chunks = crate::ai::rag::chunk_text(&text, MAX_CHARS_PER_CHUNK, CHUNK_OVERLAP);
    if chunks.is_empty() {
        return Err(ApiError::validation(
            "PDF contained no extractable text to index",
        ));
    }
    let chunk_count = chunks.len();
    let content_hash = hex::encode(sha2::Sha256::digest(text.as_bytes()));
    let metadata = json!({
        "ingest": "pdf",
        "mime_type": payload.mime_type.as_deref().unwrap_or("application/pdf"),
        "object_key": source_ref,
    });

    let mut tx = tenancy::scoped_tx(&state.pool, user.id, Some(workspace_id)).await?;
    let source_id: Uuid = sqlx::query_scalar::<_, Uuid>(
        r#"
        insert into public.knowledge_sources
            (workspace_id, source_type, source_ref, title, metadata)
        values ($1, 'manual_document', $2, $3, $4)
        returning id
        "#,
    )
    .bind(workspace_id)
    .bind(source_ref.as_deref())
    .bind(title.as_str())
    .bind(metadata.clone())
    .fetch_one(&mut *tx)
    .await?;

    let document_id: Uuid = sqlx::query_scalar::<_, Uuid>(
        r#"
        insert into public.knowledge_documents
            (workspace_id, source_id, version, title, content, content_hash, metadata)
        values ($1, $2, 1, $3, $4, $5, $6)
        returning id
        "#,
    )
    .bind(workspace_id)
    .bind(source_id)
    .bind(title.as_str())
    .bind(text.as_str())
    .bind(content_hash.as_str())
    .bind(metadata.clone())
    .fetch_one(&mut *tx)
    .await?;

    for (index, chunk) in chunks.iter().enumerate() {
        let chunk_hash = hex::encode(sha2::Sha256::digest(chunk.as_bytes()));
        sqlx::query(
            r#"
            insert into public.knowledge_chunks
                (workspace_id, document_id, chunk_index, content, content_hash, metadata)
            values ($1, $2, $3, $4, $5, $6)
            "#,
        )
        .bind(workspace_id)
        .bind(document_id)
        .bind(index as i32)
        .bind(chunk.as_str())
        .bind(chunk_hash)
        .bind(metadata.clone())
        .execute(&mut *tx)
        .await?;
    }

    // The durable embedding_jobs row is the queue the RAG worker drains; the
    // job_runs entry is the idempotent ledger entry for the generic worker.
    let provider_code = state.config.embedding_provider.clone();
    let model_key = state.config.embedding_model.clone();
    sqlx::query(
        r#"
        insert into public.embedding_jobs (workspace_id, document_id, provider_code, model_key)
        values ($1, $2, $3, $4)
        "#,
    )
    .bind(workspace_id)
    .bind(document_id)
    .bind(provider_code.as_str())
    .bind(model_key.as_str())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let idempotency_key = idempotency::request_hash(
        format!("pdf-embeddings:{workspace_id}:{document_id}:{content_hash}").as_bytes(),
    );
    let job_id = crate::jobs::enqueue(
        &state.pool,
        workspace_id,
        "generate_embeddings",
        &idempotency_key,
        json!({
            "workspace_id": workspace_id,
            "document_id": document_id,
            "content_hash": content_hash,
            "trigger": "knowledge_pdf_ingest",
        }),
    )
    .await?;

    Ok(Json(json!({
        "document_id": document_id,
        "source_id": source_id,
        "chunks": chunk_count,
        "job_id": job_id,
        "status": "queued",
    })))
}

/// Embed the question at request time, search indexed chunks in a scoped
/// transaction, and answer using only the retrieved excerpts.
pub async fn ask(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Json(payload): Json<AskRequest>,
) -> ApiResult<Json<Value>> {
    let workspace_id = workspace_for(&state, &headers, &user).await?;
    entitlement::require(&state.pool, user.id, workspace_id, "ai_assistant").await?;

    let question = payload.question.trim();
    if question.is_empty() {
        return Err(ApiError::validation("question is required"));
    }
    if question.chars().count() > MAX_QUESTION_CHARS {
        return Err(ApiError::validation("question is too long"));
    }

    let vectors = crate::ai::rag::embed_texts(&state, &[question.to_string()]).await?;
    let vector = vectors
        .into_iter()
        .next()
        .ok_or_else(|| ApiError::unavailable("Embedding provider returned no vector"))?;
    let match_count = payload.limit.unwrap_or(10).clamp(1, 100) as i32;

    // The RPC is SECURITY DEFINER and checks membership via app.user_id, which
    // scoped_tx sets. It also filters every joined table by the workspace.
    let mut tx = tenancy::scoped_tx(&state.pool, user.id, Some(workspace_id)).await?;
    let rows: Vec<Value> = sqlx::query_scalar::<_, Value>(
        "select to_jsonb(t.*) from public.search_knowledge($1, $2::extensions.vector, $3, $4) t",
    )
    .bind(workspace_id)
    .bind(crate::ai::to_pg_vector(&vector))
    .bind(match_count)
    .bind(payload.source_types.clone())
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;

    let mut contexts = Vec::new();
    let mut sources = Vec::new();
    for row in rows {
        let Some(content) = row.get("content").and_then(Value::as_str) else {
            continue;
        };
        if content.trim().is_empty() {
            continue;
        }
        let snippet: String = content.chars().take(SNIPPET_CHARS).collect();
        sources.push(json!({
            "chunk_id": row.get("chunk_id"),
            "document_id": row.get("document_id"),
            "source_id": row.get("source_id"),
            "similarity": row.get("similarity"),
            "snippet": snippet,
        }));
        contexts.push(content.to_string());
    }

    let answer = crate::ai::rag::chat_answer(&state, question, &contexts).await?;
    Ok(Json(json!({"answer": answer, "sources": sources})))
}
