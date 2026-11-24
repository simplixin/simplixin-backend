//! Per-definition job handlers. Every function receives the workspace id from
//! the claimed run, never from client input.

use super::fallback::fallback_settings;
use super::*;
use crate::{
    provider::{PublishRequest, SocialProvider},
    state::AppState,
};
use axum::http::StatusCode;

pub(crate) async fn publish_social_post(
    state: &AppState,
    workspace_id: Uuid,
    payload: &Value,
    key: &str,
) -> ApiResult<Value> {
    let body = payload_object(payload)?;
    let mut request: PublishRequest = serde_json::from_value(payload.clone())
        .map_err(|err| ApiError::bad_request(format!("Invalid publish payload: {err}")))?;
    let post_id = request
        .post_id
        .ok_or_else(|| ApiError::bad_request("publish_social_post requires post_id"))?;
    if request.workspace_id != workspace_id {
        return Err(ApiError::forbidden(
            "Publish payload workspace does not match the job workspace",
        ));
    }
    // The job ledger is the authority for the idempotency key.
    request.idempotency_key = key.to_string();

    let ctx = provider_context(workspace_id, body);
    let provider = state.providers.default_provider();
    let result = SocialProvider::publish(provider, &ctx, &request).await?;

    if is_rate_limit_deferral(&result) {
        defer_publish(
            state,
            workspace_id,
            post_id,
            &request,
            &result.provider_metadata,
        )
        .await
    } else {
        record_publish_result(state, workspace_id, post_id, &result).await?;
        serde_json::to_value(&result)
            .map_err(|err| ApiError::internal(format!("Failed to serialize publish result: {err}")))
    }
}

async fn defer_publish(
    state: &AppState,
    workspace_id: Uuid,
    post_id: Uuid,
    request: &PublishRequest,
    metadata: &Value,
) -> ApiResult<Value> {
    if !state.storage.configured() {
        return Err(ApiError::unavailable(
            "Provider rate limited the publish and R2 storage is not configured",
        ));
    }
    let provider_code = SocialProvider::code(state.providers.default_provider()).to_string();
    let bucket = state
        .config
        .r2_bucket
        .clone()
        .unwrap_or_else(|| DEFAULT_FALLBACK_BUCKET.to_string());
    let digest = crate::service::idempotency::request_hash(request.idempotency_key.as_bytes());
    let object_key = state
        .storage
        .workspace_object_key(workspace_id, &format!("publish-fallbacks/{digest}.json"))?;

    let stored_request = scrub_secrets(&serde_json::to_value(request).map_err(|err| {
        ApiError::internal(format!("Failed to serialize publish request: {err}"))
    })?);
    state
        .storage
        .put_object(&object_key, stored_request.clone())
        .await?;

    let settings = fallback_settings(state, &provider_code).await;
    let retry_after = metadata
        .get("retry_after_seconds")
        .and_then(Value::as_u64)
        .map(|seconds| seconds as i64)
        .unwrap_or(settings.backoff_seconds)
        .clamp(30, MAX_FALLBACK_BACKOFF_SECONDS);

    let fallback_id: Uuid = sqlx::query_scalar::<_, Uuid>(
        r#"
        with inserted as (
            insert into public.publish_fallbacks
                (workspace_id, post_id, provider_code, object_key, bucket,
                 idempotency_key, request_payload, retry_after_seconds, next_attempt_at)
            values ($1, $2, $3, $4, $5, $6, $7, $8,
                    now() + ($8 || ' seconds')::interval)
            on conflict (bucket, object_key) do nothing
            returning id
        )
        select id from inserted
        union all
        select id from public.publish_fallbacks where bucket = $5 and object_key = $4
        limit 1
        "#,
    )
    .bind(workspace_id)
    .bind(post_id)
    .bind(&provider_code)
    .bind(&object_key)
    .bind(&bucket)
    .bind(&request.idempotency_key)
    .bind(stored_request.clone())
    .bind(retry_after)
    .fetch_one(&state.pool)
    .await?;

    Ok(json!({
        "deferred": true,
        "fallback_id": fallback_id,
        "retry_after_seconds": retry_after,
    }))
}

pub(crate) async fn record_publish_result(
    state: &AppState,
    workspace_id: Uuid,
    post_id: Uuid,
    result: &PublishResult,
) -> ApiResult<()> {
    let status = if result.status == "scheduled" {
        "scheduled"
    } else {
        "published"
    };
    let affected = sqlx::query(
        r#"update public.social_posts
              set status = $3,
                  external_post_id = $4,
                  published_at = case when $3 = 'published' then now() else published_at end,
                  error = null
            where id = $1 and workspace_id = $2"#,
    )
    .bind(post_id)
    .bind(workspace_id)
    .bind(status)
    .bind(result.external_post_id.clone())
    .execute(&state.pool)
    .await?
    .rows_affected();
    if affected == 0 {
        return Err(ApiError::not_found(
            "Social post not found in the job workspace",
        ));
    }
    Ok(())
}

pub(crate) async fn sync_provider_status(
    state: &AppState,
    workspace_id: Uuid,
    payload: &Value,
) -> ApiResult<Value> {
    let body = payload_object(payload)?;
    let post_filter = optional_uuid(body, "post_id");
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        r#"select id, external_post_id
             from public.social_posts
            where workspace_id = $1
              and external_post_id is not null
              and status in ('publishing', 'scheduled')
              and ($2::uuid is null or id = $2)
            order by created_at desc
            limit 100"#,
    )
    .bind(workspace_id)
    .bind(post_filter)
    .fetch_all(&state.pool)
    .await?;
    let checked = rows.len();
    if checked == 0 {
        return Ok(json!({"checked": 0, "updated": 0, "source": "provider"}));
    }

    let ctx = provider_context(workspace_id, body);
    let from = body.get("from").and_then(Value::as_str);
    let to = body.get("to").and_then(Value::as_str);
    let remote =
        SocialProvider::list_posts(state.providers.default_provider(), &ctx, from, to).await?;

    let mut updated = 0_i64;
    for (id, external_id) in rows {
        let entry = remote.iter().find(|value| {
            value.get("id").and_then(Value::as_str) == Some(external_id.as_str())
                || value.get("externalId").and_then(Value::as_str) == Some(external_id.as_str())
        });
        let Some(entry) = entry else { continue };
        let status = match entry.get("status").and_then(Value::as_str) {
            Some("published" | "sent" | "completed" | "delivered") => Some("published"),
            Some("scheduled" | "pending") => Some("scheduled"),
            Some("failed" | "error" | "rejected") => Some("failed"),
            _ => None,
        };
        let Some(status) = status else { continue };
        updated += sqlx::query(
            "update public.social_posts set status = $3 where id = $1 and workspace_id = $2",
        )
        .bind(id)
        .bind(workspace_id)
        .bind(status)
        .execute(&state.pool)
        .await?
        .rows_affected() as i64;
    }
    Ok(json!({"checked": checked, "updated": updated, "source": "provider"}))
}

/// Analytics are derived only from events we already stored. No provider call
/// and no invented metrics.
pub(crate) async fn collect_analytics(
    state: &AppState,
    workspace_id: Uuid,
    payload: &Value,
) -> ApiResult<Value> {
    let body = payload_object(payload)?;
    let post_id = optional_uuid(body, "post_id");
    let rows: Vec<(String, i64)> = sqlx::query_as(
        r#"select event_type, count(*)::bigint
             from public.social_post_events
            where workspace_id = $1
              and ($2::uuid is null or post_id = $2)
            group by event_type
            order by event_type"#,
    )
    .bind(workspace_id)
    .bind(post_id)
    .fetch_all(&state.pool)
    .await?;
    let mut counts = Map::new();
    for (event_type, count) in rows {
        counts.insert(event_type, json!(count));
    }
    Ok(json!({
        "source": "social_post_events",
        "workspace_id": workspace_id,
        "post_id": post_id,
        "event_counts": counts,
    }))
}

pub(crate) async fn fetch_rss_feed(
    state: &AppState,
    workspace_id: Uuid,
    payload: &Value,
) -> ApiResult<Value> {
    let body = payload_object(payload)?;
    let feed_filter = optional_uuid(body, "feed_id");
    let poll_seconds = body
        .get("poll_seconds")
        .and_then(Value::as_u64)
        .unwrap_or(3_600)
        .clamp(300, MAX_FALLBACK_BACKOFF_SECONDS as u64) as i64;

    let feeds: Vec<(Uuid, String)> = sqlx::query_as(
        r#"select id, url
             from public.rss_feeds
            where workspace_id = $1
              and ($2::uuid is null or id = $2)
              and (next_fetch_at is null or next_fetch_at <= now())
            order by next_fetch_at nulls first
            limit 20"#,
    )
    .bind(workspace_id)
    .bind(feed_filter)
    .fetch_all(&state.pool)
    .await?;

    let mut succeeded = 0_i64;
    let mut failed = 0_i64;
    for (feed_id, url) in feeds {
        let outcome = match state.http.get(url.as_str()).send().await {
            Ok(response) => {
                let status = response.status();
                let _ = response.bytes().await;
                if status.is_success() {
                    Ok(())
                } else {
                    Err(format!("HTTP {}", status.as_u16()))
                }
            }
            Err(err) => Err(format!("request failed: {err}")),
        };
        match outcome {
            Ok(()) => {
                succeeded += 1;
                sqlx::query(
                    r#"update public.rss_feeds
                          set last_fetched_at = now(),
                              last_succeeded_at = now(),
                              consecutive_failures = 0,
                              last_error = null,
                              next_fetch_at = now() + ($3 || ' seconds')::interval
                        where id = $1 and workspace_id = $2"#,
                )
                .bind(feed_id)
                .bind(workspace_id)
                .bind(poll_seconds)
                .execute(&state.pool)
                .await?;
            }
            Err(message) => {
                failed += 1;
                sqlx::query(
                    r#"update public.rss_feeds
                          set last_fetched_at = now(),
                              consecutive_failures = consecutive_failures + 1,
                              last_error = $3,
                              next_fetch_at = now() + ($4 || ' seconds')::interval
                        where id = $1 and workspace_id = $2"#,
                )
                .bind(feed_id)
                .bind(workspace_id)
                .bind(message)
                .bind(poll_seconds)
                .execute(&state.pool)
                .await?;
            }
        }
    }
    Ok(json!({
        "feeds_checked": succeeded + failed,
        "feeds_succeeded": succeeded,
        "feeds_failed": failed,
        "feed_items_created": 0,
        "note": "item extraction requires an RSS/Atom parser and is not implemented yet",
    }))
}

pub(crate) async fn poll_repurposing(
    state: &AppState,
    workspace_id: Uuid,
    payload: &Value,
) -> ApiResult<Value> {
    let body = payload_object(payload)?;
    let poll_seconds = body
        .get("poll_seconds")
        .and_then(Value::as_u64)
        .unwrap_or(3_600)
        .clamp(300, MAX_FALLBACK_BACKOFF_SECONDS as u64) as i64;
    let workflows: Vec<Uuid> = sqlx::query_scalar::<_, Uuid>(
        r#"select id
             from public.repurposing_workflows
            where workspace_id = $1
              and status = 'active'
              and (next_poll_at is null or next_poll_at <= now())
            order by next_poll_at nulls first
            limit 20"#,
    )
    .bind(workspace_id)
    .fetch_all(&state.pool)
    .await?;
    let polled = workflows.len();
    for workflow_id in workflows {
        sqlx::query(
            r#"update public.repurposing_workflows
                  set last_polled_at = now(),
                      next_poll_at = now() + ($3 || ' seconds')::interval,
                      last_error = null
                where id = $1 and workspace_id = $2"#,
        )
        .bind(workflow_id)
        .bind(workspace_id)
        .bind(poll_seconds)
        .execute(&state.pool)
        .await?;
    }
    Ok(json!({
        "workflows_polled": polled,
        "items_created": 0,
        "note": "repurposing generation is not implemented in the Rust worker yet",
    }))
}

pub(crate) async fn generate_embeddings(state: &AppState, workspace_id: Uuid) -> ApiResult<Value> {
    let api_key = state
        .config
        .embedding_api_key
        .as_ref()
        .ok_or_else(|| ApiError::unavailable("Embedding API key is not configured"))?;
    let provider = state.config.embedding_provider.clone();
    let model = state.config.embedding_model.clone();
    let dimensions = state.config.embedding_dimensions;
    if dimensions == 0 {
        return Err(ApiError::internal("Embedding dimensions must be positive"));
    }

    let jobs: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"select id, document_id
             from public.embedding_jobs
            where workspace_id = $1
              and status = 'queued'
              and next_run_at <= now()
            order by next_run_at
            limit 10"#,
    )
    .bind(workspace_id)
    .fetch_all(&state.pool)
    .await?;

    let mut documents = 0_i64;
    for (job_id, document_id) in jobs {
        let chunks: Vec<(Uuid, String)> = sqlx::query_as(
            r#"select id, content
                 from public.knowledge_chunks
                where workspace_id = $1 and document_id = $2
                order by chunk_index
                limit 50"#,
        )
        .bind(workspace_id)
        .bind(document_id)
        .fetch_all(&state.pool)
        .await?;

        for (chunk_id, content) in chunks {
            let response = state
                .http
                .post(format!(
                    "{}/embeddings",
                    state.config.embedding_base_url.trim_end_matches('/')
                ))
                .bearer_auth(api_key)
                .json(&json!({"model": &model, "input": &content}))
                .send()
                .await
                .map_err(|err| ApiError::unavailable(format!("Embedding request failed: {err}")))?;
            if !response.status().is_success() {
                return Err(ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "embedding_provider_error",
                    format!(
                        "Embedding provider returned HTTP {}",
                        response.status().as_u16()
                    ),
                ));
            }
            let body: Value = response
                .json()
                .await
                .map_err(|err| ApiError::internal(format!("Invalid embedding response: {err}")))?;
            let numbers: Vec<f64> = body
                .get("data")
                .and_then(Value::as_array)
                .and_then(|items| items.first())
                .and_then(|item| item.get("embedding"))
                .and_then(Value::as_array)
                .map(|values| values.iter().filter_map(Value::as_f64).collect())
                .unwrap_or_default();
            if numbers.len() != dimensions {
                return Err(ApiError::internal(format!(
                    "Embedding provider returned {} dimensions, expected {dimensions}",
                    numbers.len()
                )));
            }
            let vector = format!(
                "[{}]",
                numbers
                    .iter()
                    .map(|value| value.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            );
            sqlx::query(
                r#"insert into public.embeddings
                       (chunk_id, document_id, workspace_id, provider_code, model_key,
                        dimensions, embedding)
                   values ($1, $2, $3, $4, $5, $6, ($7::text)::extensions.vector)
                   on conflict (chunk_id, provider_code, model_key) do nothing"#,
            )
            .bind(chunk_id)
            .bind(document_id)
            .bind(workspace_id)
            .bind(provider.clone())
            .bind(model.clone())
            .bind(dimensions as i32)
            .bind(vector)
            .execute(&state.pool)
            .await?;
        }
        sqlx::query(
            "update public.embedding_jobs set status = 'succeeded' where id = $1 and workspace_id = $2",
        )
        .bind(job_id)
        .bind(workspace_id)
        .execute(&state.pool)
        .await?;
        documents += 1;
    }
    Ok(json!({"documents_embedded": documents, "source": "embedding_jobs"}))
}

fn sign_webhook(secret: &str, body: &[u8]) -> Option<String> {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(body);
    Some(format!(
        "sha256={}",
        hex::encode(mac.finalize().into_bytes())
    ))
}

pub(crate) async fn dispatch_webhook(
    state: &AppState,
    workspace_id: Uuid,
    payload: &Value,
) -> ApiResult<Value> {
    let body = payload_object(payload)?;
    let delivery_id = optional_uuid(body, "delivery_id")
        .ok_or_else(|| ApiError::bad_request("dispatch_webhook requires delivery_id"))?;
    let record: Option<(Uuid, String, Option<String>, String, Value)> = sqlx::query_as(
        r#"select w.id, w.endpoint, w.secret_ref, d.event_type, d.payload
             from public.webhook_deliveries d
             join public.webhooks w on w.id = d.webhook_id
            where d.id = $1 and w.workspace_id = $2"#,
    )
    .bind(delivery_id)
    .bind(workspace_id)
    .fetch_optional(&state.pool)
    .await?;
    let (webhook_id, endpoint, secret_ref, event_type, delivery_payload) = record
        .ok_or_else(|| ApiError::not_found("Webhook delivery not found in this workspace"))?;

    let raw = serde_json::to_vec(&delivery_payload)
        .map_err(|err| ApiError::internal(format!("Failed to serialize webhook payload: {err}")))?;
    let mut request = state
        .http
        .post(endpoint.as_str())
        .header("content-type", "application/json")
        .header("x-simplixin-event", event_type.as_str())
        .header("x-simplixin-delivery", delivery_id.to_string());
    // `secret_ref` is a backend-only reference name. Resolve it from the
    // process environment; never read it from a client or log its value.
    if let Some(secret_ref) = secret_ref.as_deref()
        && let Ok(secret) = std::env::var(secret_ref)
        && let Some(signature) = sign_webhook(&secret, &raw)
    {
        request = request.header("x-simplixin-signature", signature);
    }
    let response = request
        .body(raw)
        .send()
        .await
        .map_err(|err| ApiError::unavailable(format!("Webhook delivery failed: {err}")))?;
    let status = response.status();
    let response_body: String = response.text().await.unwrap_or_default();
    let truncated: String = response_body.chars().take(4_000).collect();
    let delivered = status.is_success();

    sqlx::query(
        r#"update public.webhook_deliveries
              set attempts = attempts + 1,
                  response_status = $2,
                  response_body = $3,
                  delivered_at = case when $4 then now() else delivered_at end,
                  failed_at = case when $4 then null else now() end
            where id = $1"#,
    )
    .bind(delivery_id)
    .bind(status.as_u16() as i32)
    .bind(truncated)
    .bind(delivered)
    .execute(&state.pool)
    .await?;
    sqlx::query(
        r#"update public.webhooks
              set last_sent_at = now(),
                  consecutive_failures = case
                      when $2 then 0 else consecutive_failures + 1 end
            where id = $1 and workspace_id = $3"#,
    )
    .bind(webhook_id)
    .bind(delivered)
    .bind(workspace_id)
    .execute(&state.pool)
    .await?;

    if !delivered {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "webhook_delivery_failed",
            format!("Webhook endpoint returned HTTP {}", status.as_u16()),
        ));
    }
    Ok(json!({
        "delivery_id": delivery_id,
        "response_status": status.as_u16(),
        "delivered": true,
    }))
}

/// DB-local housekeeping only (expired outbox rows, rate-limit counters, ...).
/// R2 object deletion is intentionally not attempted here.
pub(crate) async fn cleanup_media(state: &AppState) -> ApiResult<Value> {
    sqlx::query("select public.cleanup_expired_artifacts()")
        .execute(&state.pool)
        .await?;
    Ok(json!({"cleanup": "db_artifacts", "r2_objects_deleted": 0}))
}
