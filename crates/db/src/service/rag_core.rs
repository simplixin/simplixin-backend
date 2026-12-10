//! Shared RAG implementation used by the RAG service binary.
//! The API service must proxy to that service instead of calling these directly.

use crate::{
    error::{ApiError, ApiResult},
    service::{idempotency, tenancy},
    state::AppState,
};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const MAX_CHARS_PER_CHUNK: usize = 1_800;
const CHUNK_OVERLAP: usize = 200;
const MAX_PDF_BYTES: usize = 25 * 1024 * 1024;
const MAX_TITLE_CHARS: usize = 300;
const MAX_SOURCE_REF_CHARS: usize = 512;
const MAX_QUESTION_CHARS: usize = 4_000;
const SNIPPET_CHARS: usize = 400;

#[derive(Debug, Deserialize, Serialize)]
pub struct PdfIngestRequest {
    pub source_name: String,
    #[serde(default)]
    pub object_key: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub content_base64: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct AskRequest {
    pub question: String,
    #[serde(default)]
    pub source_types: Option<Vec<String>>,
    #[serde(default)]
    pub limit: Option<usize>,
}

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
            .map_err(|error| ApiError::validation(format!("Invalid content_base64: {error}")))?;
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
    let response = state
        .http
        .get(presigned.url)
        .send()
        .await
        .map_err(|error| ApiError::unavailable(format!("Failed to download PDF: {error}")))?;
    if !response.status().is_success() {
        return Err(ApiError::not_found("PDF object not found in storage"));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| ApiError::unavailable(format!("Failed to read PDF: {error}")))?;
    if bytes.is_empty() || bytes.len() > MAX_PDF_BYTES {
        return Err(ApiError::validation("PDF content is empty or too large"));
    }
    Ok(bytes.to_vec())
}

pub async fn ingest_pdf(
    state: &AppState,
    user_id: Uuid,
    workspace_id: Uuid,
    payload: PdfIngestRequest,
) -> ApiResult<Value> {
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

    let bytes = read_pdf_bytes(state, &payload, workspace_id).await?;
    let text = crate::ai::rag::extract_pdf_text(&bytes)?;
    let chunks = crate::ai::rag::chunk_text(&text, MAX_CHARS_PER_CHUNK, CHUNK_OVERLAP);
    if chunks.is_empty() {
        return Err(ApiError::validation(
            "PDF contained no extractable text to index",
        ));
    }
    let chunk_count = chunks.len();
    let content_hash = hex::encode(Sha256::digest(text.as_bytes()));
    let metadata = json!({
        "ingest": "pdf",
        "mime_type": payload.mime_type.as_deref().unwrap_or("application/pdf"),
        "object_key": source_ref,
    });

    let mut tx = tenancy::scoped_tx(&state.pool, user_id, Some(workspace_id)).await?;
    let source_id: Uuid = sqlx::query_scalar(
        "insert into public.knowledge_sources (workspace_id, source_type, source_ref, title, metadata)
         values ($1, 'manual_document', $2, $3, $4) returning id",
    )
    .bind(workspace_id)
    .bind(source_ref.as_deref())
    .bind(title.as_str())
    .bind(&metadata)
    .fetch_one(&mut *tx)
    .await?;
    let document_id: Uuid = sqlx::query_scalar(
        "insert into public.knowledge_documents (workspace_id, source_id, version, title, content_hash, metadata)
         values ($1, $2, 1, $3, $4, $5) returning id",
    )
    .bind(workspace_id)
    .bind(source_id)
    .bind(title.as_str())
    .bind(content_hash.as_str())
    .bind(&metadata)
    .fetch_one(&mut *tx)
    .await?;
    for (index, chunk) in chunks.iter().enumerate() {
        let chunk_hash = hex::encode(Sha256::digest(chunk.as_bytes()));
        sqlx::query(
            "insert into public.knowledge_chunks
               (workspace_id, document_id, chunk_index, content, content_hash, metadata)
             values ($1, $2, $3, $4, $5, $6)",
        )
        .bind(workspace_id)
        .bind(document_id)
        .bind(index as i32)
        .bind(chunk.as_str())
        .bind(chunk_hash)
        .bind(&metadata)
        .execute(&mut *tx)
        .await?;
    }
    let provider_code = state.config.embedding_provider.clone();
    let model_key = state.config.embedding_model.clone();
    sqlx::query(
        "insert into public.embedding_jobs (workspace_id, document_id, provider_code, model_key)
         values ($1, $2, $3, $4)",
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
        json!({"workspace_id": workspace_id, "document_id": document_id, "trigger": "knowledge_pdf_ingest"}),
    )
    .await?;
    Ok(json!({
        "document_id": document_id,
        "source_id": source_id,
        "chunks": chunk_count,
        "job_id": job_id,
        "status": "queued",
    }))
}

pub async fn ask_question(
    state: &AppState,
    user_id: Uuid,
    workspace_id: Uuid,
    payload: AskRequest,
) -> ApiResult<Value> {
    let question = payload.question.trim();
    if question.is_empty() {
        return Err(ApiError::validation("question is required"));
    }
    if question.chars().count() > MAX_QUESTION_CHARS {
        return Err(ApiError::validation("question is too long"));
    }
    let vectors = crate::ai::rag::embed_texts(state, &[question.to_string()]).await?;
    let vector = vectors
        .into_iter()
        .next()
        .ok_or_else(|| ApiError::unavailable("Embedding provider returned no vector"))?;
    let match_count = payload.limit.unwrap_or(10).clamp(1, 100) as i32;

    let mut tx = tenancy::scoped_tx(&state.pool, user_id, Some(workspace_id)).await?;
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
    let answer = crate::ai::rag::chat_answer(state, question, &contexts).await?;
    Ok(json!({"answer": answer, "sources": sources}))
}
