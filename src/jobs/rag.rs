//! RAG-specific embedding worker.
//!
//! Postgres is the queue: queued `embedding_jobs` rows are claimed atomically
//! with `FOR UPDATE SKIP LOCKED`, their chunks are embedded in one provider
//! batch, and the resulting vectors are written to `public.embeddings`. Every
//! row carries its own workspace id, which is the only scoping key used here.

use crate::{
    error::{ApiError, ApiResult},
    state::AppState,
};
use serde_json::json;
use uuid::Uuid;

const CLAIM_LIMIT: i64 = 10;
const MAX_CHUNKS_PER_JOB: i64 = 50;

/// Process one bounded batch of queued PDF embedding jobs and return the
/// number of jobs completed. Failures are recorded on the job row and then
/// propagated so the generic worker's retry/backoff logic can decide what to
/// do next; one bad document never leaves a job stuck in `running`.
pub async fn process_pdf_embeddings(state: &AppState) -> ApiResult<u64> {
    let jobs: Vec<(Uuid, Uuid, Uuid, String, String)> = {
        let mut tx = state.pool.begin().await?;
        let claimed = sqlx::query_as::<_, (Uuid, Uuid, Uuid, String, String)>(
            r#"
            with claimed as (
                select id
                  from public.embedding_jobs
                 where status = 'queued'
                   and next_run_at <= now()
                 order by next_run_at
                 limit $1
                   for update skip locked
            )
            update public.embedding_jobs j
               set status = 'running',
                   attempts = j.attempts + 1,
                   updated_at = now()
              from claimed c
             where j.id = c.id
            returning j.id, j.workspace_id, j.document_id, j.provider_code, j.model_key
            "#,
        )
        .bind(CLAIM_LIMIT)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        claimed
    };

    let mut processed = 0_u64;
    for (job_id, workspace_id, document_id, provider_code, model_key) in jobs {
        let result = embed_job(state, workspace_id, document_id, &provider_code, &model_key).await;
        match result {
            Ok(()) => {
                sqlx::query(
                    r#"
                    update public.embedding_jobs
                       set status = 'succeeded', last_error = null, updated_at = now()
                     where id = $1 and workspace_id = $2
                    "#,
                )
                .bind(job_id)
                .bind(workspace_id)
                .execute(&state.pool)
                .await?;
                // The search RPC only returns indexed documents.
                sqlx::query(
                    "update public.knowledge_documents
                        set status = 'indexed', updated_at = now()
                      where id = $1 and workspace_id = $2",
                )
                .bind(document_id)
                .bind(workspace_id)
                .execute(&state.pool)
                .await?;
                processed += 1;
            }
            Err(err) => {
                tracing::error!(error = %err.body.error, %job_id, "PDF embedding job failed");
                let details = serde_json::to_value(&err)
                    .unwrap_or_else(|_| json!({"error": "embedding failed"}));
                let _ = sqlx::query(
                    r#"
                    update public.embedding_jobs
                       set status = 'failed', last_error = $2, updated_at = now()
                     where id = $1 and workspace_id = $3
                    "#,
                )
                .bind(job_id)
                .bind(details)
                .bind(workspace_id)
                .execute(&state.pool)
                .await;
                return Err(err);
            }
        }
    }
    Ok(processed)
}

async fn embed_job(
    state: &AppState,
    workspace_id: Uuid,
    document_id: Uuid,
    provider_code: &str,
    model_key: &str,
) -> ApiResult<()> {
    let chunks: Vec<(Uuid, String)> = sqlx::query_as(
        r#"
        select id, content
          from public.knowledge_chunks
         where workspace_id = $1 and document_id = $2
         order by chunk_index
         limit $3
        "#,
    )
    .bind(workspace_id)
    .bind(document_id)
    .bind(MAX_CHUNKS_PER_JOB)
    .fetch_all(&state.pool)
    .await?;
    if chunks.is_empty() {
        return Ok(());
    }

    let texts: Vec<String> = chunks.iter().map(|(_, content)| content.clone()).collect();
    let vectors = crate::ai::rag::embed_texts(state, &texts).await?;
    if vectors.len() != chunks.len() {
        return Err(ApiError::unavailable(format!(
            "Embedding provider returned {} vectors for {} chunks",
            vectors.len(),
            chunks.len()
        )));
    }

    let expected_dimensions = state.config.embedding_dimensions;
    if vectors
        .iter()
        .any(|vector| vector.len() != expected_dimensions)
    {
        return Err(ApiError::unavailable(format!(
            "Embedding provider returned a vector with unexpected dimensions (expected {expected_dimensions})"
        )));
    }
    let provider = if provider_code.trim().is_empty() {
        state.config.embedding_provider.as_str()
    } else {
        provider_code
    };
    let model = if model_key.trim().is_empty() {
        state.config.embedding_model.as_str()
    } else {
        model_key
    };

    for ((chunk_id, _), vector) in chunks.iter().zip(vectors.iter()) {
        sqlx::query(
            r#"
            insert into public.embeddings
                (chunk_id, workspace_id, provider_code, model_key, embedding)
            values ($1, $2, $3, $4, ($5::text)::extensions.vector)
            on conflict (chunk_id, provider_code, model_key) do nothing
            "#,
        )
        .bind(*chunk_id)
        .bind(workspace_id)
        .bind(provider)
        .bind(model)
        .bind(crate::ai::to_pg_vector(vector))
        .execute(&state.pool)
        .await?;
    }
    Ok(())
}
